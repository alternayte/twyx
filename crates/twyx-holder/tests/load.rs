//! The holder under load and at rest: a pane that floods still gets its
//! frames, keys and kills through, a pane that holds its screen for a
//! redraw shows only finished frames, and an idle pane lets the holder
//! sleep.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::io::BufReader;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use twyx_core::pane::PaneId;
use twyx_core::tuning;
use twyx_holder::engine::{self, Geometry};
use twyx_holder::pty::Spawn;
use twyx_holder::runtime::{self, Config};
use twyx_protocol::grid::{Frame, Row};
use twyx_protocol::holder::{FromHolder, Hello, MAJOR, MINOR, ToHolder};
use twyx_protocol::wire;

static COUNTER: AtomicU64 = AtomicU64::new(0);

const COLS: u16 = 80;
const ROWS: u16 = 24;

/// A holder on its own named thread, and a daemon's end of its socket.
struct Holder {
    dir: PathBuf,
    /// The holder thread's name, by which `sleeps` finds it.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    thread: String,
    writer: UnixStream,
    messages: Receiver<(Instant, FromHolder)>,
    handle: Option<thread::JoinHandle<()>>,
}

impl Holder {
    fn start(script: &str) -> Self {
        Self::launch(script, false)
    }

    /// A holder that writes the pane's history under its directory.
    fn start_with_history(script: &str) -> Self {
        Self::launch(script, true)
    }

    fn launch(script: &str, history: bool) -> Self {
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("twyx-load-{}-{id}", std::process::id()));
        let socket = dir.join("pane.sock");
        let config = Config {
            socket: socket.clone(),
            pane: PaneId::from_raw(1),
            build: "test".to_owned(),
            spawn: Spawn {
                argv: vec!["/bin/sh".to_owned(), "-c".to_owned(), script.to_owned()],
                cwd: std::env::temp_dir(),
                env: Vec::new(),
                cols: COLS,
                rows: ROWS,
                login: false,
            },
            scrollback_lines: 1000,
            scrollback_bytes: None,
            exit_grace: Duration::from_secs(5),
            history: history.then(|| dir.join("history")),
        };
        let geometry = Geometry {
            cols: COLS,
            rows: ROWS,
            scrollback_lines: 1000,
        };
        let thread = format!("holder-load-{id}");
        let handle = thread::Builder::new()
            .name(thread.clone())
            .spawn(move || {
                runtime::run(config, move |answerback| {
                    engine::create(geometry, answerback)
                })
                .expect("the holder runs");
            })
            .expect("start the holder thread");

        let deadline = Instant::now() + Duration::from_secs(5);
        let stream = loop {
            if let Ok(stream) = UnixStream::connect(&socket) {
                break stream;
            }
            assert!(Instant::now() < deadline, "the holder never listened");
            thread::sleep(Duration::from_millis(10));
        };
        let mut writer = stream.try_clone().expect("clone the stream");
        wire::write(
            &mut writer,
            &ToHolder::Hello(Hello {
                major: MAJOR,
                minor: MINOR,
                pane: 1,
                build: "test".to_owned(),
            }),
        )
        .expect("send the hello");

        let (sink, messages) = mpsc::channel();
        thread::spawn(move || {
            let mut reader = BufReader::new(stream);
            while let Ok(Some(message)) = wire::read::<FromHolder>(&mut reader) {
                if sink.send((Instant::now(), message)).is_err() {
                    return;
                }
            }
        });
        let holder = Self {
            dir,
            thread,
            writer,
            messages,
            handle: Some(handle),
        };
        match holder.next(Duration::from_secs(5)) {
            Some((_, FromHolder::Welcome(_))) => {}
            other => panic!("expected a welcome, got {other:?}"),
        }
        holder
    }

    /// The generation of the newest checkpoint in the pane's history.
    fn checkpoints(&self) -> u64 {
        std::fs::read_dir(self.dir.join("history"))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| {
                entry
                    .file_name()
                    .to_str()?
                    .strip_prefix("checkpoint-")?
                    .parse()
                    .ok()
            })
            .max()
            .unwrap_or(0)
    }

    fn send(&mut self, command: &ToHolder) {
        wire::write(&mut self.writer, command).expect("send a command");
    }

    fn next(&self, limit: Duration) -> Option<(Instant, FromHolder)> {
        match self.messages.recv_timeout(limit) {
            Ok(message) => Some(message),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => panic!("the holder closed the socket"),
        }
    }

    /// The holder thread's voluntary context switches so far: how often it
    /// went to sleep. Only Linux counts them per thread outside Mach calls.
    #[cfg(target_os = "linux")]
    fn sleeps(&self) -> u64 {
        for task in std::fs::read_dir("/proc/self/task").expect("read the tasks") {
            let task = task.expect("a task").path();
            let name = std::fs::read_to_string(task.join("comm")).unwrap_or_default();
            // The kernel keeps fifteen bytes of a thread's name.
            if self.thread.starts_with(name.trim_end()) && !name.trim_end().is_empty() {
                let status = std::fs::read_to_string(task.join("status")).expect("read status");
                return status
                    .lines()
                    .find_map(|line| line.strip_prefix("voluntary_ctxt_switches:"))
                    .and_then(|count| count.trim().parse().ok())
                    .expect("a switch count");
            }
        }
        panic!("no thread named {}", self.thread);
    }

    /// Kills the pane and waits for the holder to end.
    fn finish(mut self) {
        self.send(&ToHolder::KillGroup);
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            assert!(Instant::now() < deadline, "the pane never exited");
            if let Some((_, FromHolder::Exited(_))) = self.next(Duration::from_secs(1)) {
                break;
            }
        }
        self.send(&ToHolder::AckExit);
        self.handle
            .take()
            .expect("a running holder")
            .join()
            .expect("the holder exits after the acknowledgement");
    }
}

impl Drop for Holder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn text(rows: &[Row]) -> String {
    rows.iter()
        .map(|row| {
            row.cells
                .iter()
                .map(|cell| cell.text.as_str())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn frame_text(body: &[u8]) -> String {
    let frame: Frame = wire::decode_body(body).expect("decode a frame");
    text(
        &frame
            .changed
            .into_iter()
            .map(|update| Row {
                cells: update.cells,
            })
            .collect::<Vec<_>>(),
    )
}

/// The resident memory of this process, which runs the holder, in KiB.
#[cfg(target_os = "linux")]
fn resident_kib() -> u64 {
    std::fs::read_to_string("/proc/self/status")
        .expect("read status")
        .lines()
        .find_map(|line| line.strip_prefix("VmRSS:"))
        .and_then(|value| value.trim().trim_end_matches("kB").trim().parse().ok())
        .expect("a resident size")
}

/// The resident memory of this process, which runs the holder, in KiB, as
/// `ps` reports it where there is no `/proc`.
#[cfg(not(target_os = "linux"))]
fn resident_kib() -> u64 {
    let output = std::process::Command::new("ps")
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .output()
        .expect("run ps");
    String::from_utf8_lossy(&output.stdout)
        .trim()
        .parse()
        .expect("a resident size")
}

/// Fifty megabytes as fast as the pane can write them, then a marker.
const FLOOD: &str = "yes 'twyx flood 0123456789 abcdefghijklmnopqrstuvwxyz' | head -c 50000000; \
                     printf '\\nflood done\\n'; exec sleep 60";

#[test]
fn a_pane_that_floods_still_gets_frames_and_commands_through_in_bounded_memory() {
    flood(Holder::start(FLOOD)).finish();
}

#[test]
fn a_pane_that_floods_with_history_on_stays_in_bounded_memory() {
    let holder = Holder::start_with_history(FLOOD);
    let holder = flood(holder);
    // Checkpoints follow the log, not every turn of the holder's loop: about
    // one per `HISTORY_LOG_BYTES` of output, and the first. The pty turns
    // each newline into two bytes, so the pane wrote about 51 MB.
    let checkpoints = holder.checkpoints();
    eprintln!("flood of 50 MB with history: {checkpoints} checkpoints");
    let output = 51_000_000 / tuning::HISTORY_LOG_BYTES as u64;
    assert!(
        (1..=output + 2).contains(&checkpoints),
        "{checkpoints} checkpoints"
    );
    holder.finish();
}

/// Floods the pane, checks that frames and commands kept coming in bounded
/// memory, and hands the holder back.
fn flood(mut holder: Holder) -> Holder {
    let started = Instant::now();
    let baseline = resident_kib();
    let mut peak = baseline;
    let mut last_frame: Option<Instant> = None;
    let mut longest_gap = Duration::ZERO;
    let mut frames = 0_u32;
    let mut slowest_pong = Duration::ZERO;
    let mut pings = 0_u32;

    'flood: loop {
        assert!(
            started.elapsed() < Duration::from_secs(120),
            "the flood never ended"
        );
        let sent = Instant::now();
        holder.send(&ToHolder::Ping);
        pings += 1;
        loop {
            let (at, message) = holder
                .next(Duration::from_secs(5))
                .expect("the holder answers within seconds during a flood");
            match message {
                FromHolder::Frame { body, .. } => {
                    frames += 1;
                    if let Some(last) = last_frame {
                        longest_gap = longest_gap.max(at - last);
                    }
                    last_frame = Some(at);
                    if frame_text(&body).contains("flood done") {
                        break 'flood;
                    }
                }
                FromHolder::Pong => {
                    slowest_pong = slowest_pong.max(at - sent);
                    break;
                }
                _ => {}
            }
        }
        peak = peak.max(resident_kib());
        thread::sleep(Duration::from_millis(20));
    }

    let took = started.elapsed();
    eprintln!(
        "flood of 50 MB: {took:?}, {frames} frames, longest gap {longest_gap:?}, \
         {pings} pings, slowest pong {slowest_pong:?}, memory {baseline} KiB to {peak} KiB"
    );
    assert!(
        slowest_pong < Duration::from_millis(500),
        "a command waited {slowest_pong:?} behind output"
    );
    assert!(
        longest_gap < Duration::from_millis(250),
        "no frame for {longest_gap:?} during the flood"
    );
    assert!(
        peak < baseline + 64 * 1024,
        "memory grew from {baseline} KiB to {peak} KiB"
    );
    holder
}

#[test]
fn a_kill_reaches_a_pane_that_floods_at_once() {
    let mut holder = Holder::start("exec yes 'twyx flood'");
    // Let the flood fill every queue on the way.
    let flooding = Instant::now() + Duration::from_secs(1);
    while Instant::now() < flooding {
        holder.next(Duration::from_millis(100));
    }
    let sent = Instant::now();
    holder.send(&ToHolder::KillGroup);
    loop {
        let (at, message) = holder
            .next(Duration::from_secs(5))
            .expect("the pane exits within seconds of the kill");
        if let FromHolder::Exited(_) = message {
            let took = at - sent;
            assert!(took < Duration::from_secs(1), "the kill took {took:?}");
            break;
        }
    }
    holder.send(&ToHolder::AckExit);
    holder
        .handle
        .take()
        .unwrap()
        .join()
        .expect("the holder ends");
}

/// Counts the holder thread's sleeps, which only Linux reports per thread;
/// the code that decides when the holder wakes is the same everywhere.
#[cfg(target_os = "linux")]
#[test]
fn an_idle_pane_lets_its_holder_sleep() {
    let holder = Holder::start("printf ready; exec sleep 60");
    // The pane draws once at the start and then waits.
    thread::sleep(Duration::from_secs(1));
    let before = holder.sleeps();
    thread::sleep(Duration::from_secs(2));
    let woke = holder.sleeps() - before;
    // The foreground poll every half second, and little else; a holder that
    // woke at the frame rate would show about 250.
    assert!(
        woke <= 20,
        "the idle holder woke {woke} times in two seconds"
    );
    holder.finish();
}

#[test]
fn a_pane_that_holds_its_screen_shows_only_finished_frames() {
    let holder = Holder::start(
        "sleep 0.3; printf '\\033[?2026hhalf'; sleep 0.4; printf ' drawn\\033[?2026l'; \
         sleep 0.3; printf '\\r\\n\\033[?2026hstuck'; exec sleep 60",
    );
    let started = Instant::now();
    let mut drawn_at = None;
    let mut stuck_at = None;
    while stuck_at.is_none() {
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "never saw the held frame"
        );
        let Some((at, FromHolder::Frame { body, .. })) = holder.next(Duration::from_secs(5)) else {
            continue;
        };
        let shown = frame_text(&body);
        if shown.contains("half") {
            assert!(
                shown.contains("half drawn"),
                "a frame showed a redraw halfway: {shown:?}"
            );
            assert!(drawn_at.is_none(), "the finished redraw went out twice");
            drawn_at = Some(at);
        }
        if shown.contains("stuck") {
            stuck_at = Some(at);
        }
    }
    // A pane that never ends its hold is shown after the holder's limit: the
    // hold starts 0.3 s after the redraw and lasts a second.
    if let (Some(drawn), Some(stuck)) = (drawn_at, stuck_at) {
        let held = stuck - drawn;
        assert!(
            held >= Duration::from_millis(1100),
            "the held screen went out {held:?} after the redraw before it"
        );
    }
    holder.finish();
}
