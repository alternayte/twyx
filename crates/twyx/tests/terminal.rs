//! The terminal client in a real terminal: whatever ends it, it gives the
//! outer terminal back as it found it.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::io::{Read, Write};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use portable_pty::{CommandBuilder, PtySize, native_pty_system};
use support::Sandbox;

/// The TUI in a pseudo-terminal that answers its probe as a kitty-protocol
/// terminal would, or not at all.
struct Outer {
    child: Box<dyn portable_pty::Child + Send + Sync>,
    master: Option<Box<dyn portable_pty::MasterPty + Send>>,
    /// Every byte the client wrote.
    seen: Arc<Mutex<Vec<u8>>>,
    /// What the terminal sends the client: keys, the mouse, answers.
    input: Arc<Mutex<Box<dyn Write + Send>>>,
}

impl Outer {
    fn start(sandbox: &Sandbox) -> Self {
        Self::start_answering(sandbox, true)
    }

    fn start_answering(sandbox: &Sandbox, answers: bool) -> Self {
        Self::start_with_flags(sandbox, answers.then_some(0))
    }

    /// Answers the probe with these kitty keyboard flags, or not at all.
    fn start_with_flags(sandbox: &Sandbox, flags: Option<u8>) -> Self {
        let pair = native_pty_system()
            .openpty(PtySize {
                rows: 30,
                cols: 100,
                pixel_width: 0,
                pixel_height: 0,
            })
            .expect("open a pty");
        let mut command = CommandBuilder::new(env!("CARGO_BIN_EXE_twyx"));
        command.cwd(&sandbox.root);
        command.env("XDG_RUNTIME_DIR", sandbox.root.join("run"));
        command.env("XDG_STATE_HOME", sandbox.root.join("state"));
        command.env("XDG_CONFIG_HOME", sandbox.root.join("config"));
        command.env("HOME", &sandbox.root);
        command.env("SHELL", "/bin/sh");
        command.env("TERM", "xterm-256color");
        let child = pair.slave.spawn_command(command).expect("start the client");
        drop(pair.slave);

        let seen = Arc::new(Mutex::new(Vec::new()));
        let mut reader = pair.master.try_clone_reader().expect("read the pty");
        let input: Arc<Mutex<Box<dyn Write + Send>>> = Arc::new(Mutex::new(
            pair.master.take_writer().expect("write the pty"),
        ));
        let writer = Arc::clone(&input);
        let sink = Arc::clone(&seen);
        std::thread::spawn(move || {
            let mut buffer = [0_u8; 4096];
            while let Ok(count) = reader.read(&mut buffer) {
                if count == 0 {
                    break;
                }
                let bytes = &buffer[..count];
                sink.lock().unwrap().extend_from_slice(bytes);
                if let Some(flags) = flags
                    && contains(bytes, b"\x1b[c")
                {
                    // The kitty keyboard flags, then the device attributes.
                    let answer = format!("\x1b[?{flags}u\x1b[?62;22c");
                    let _ = writer.lock().unwrap().write_all(answer.as_bytes());
                }
            }
        });
        Self {
            child,
            master: Some(pair.master),
            seen,
            input,
        }
    }

    /// Sends the client bytes, as the terminal would for keys and the mouse.
    fn send(&self, bytes: &[u8]) {
        self.input
            .lock()
            .unwrap()
            .write_all(bytes)
            .expect("write to the client");
    }

    /// A notch of the wheel at a cell, as an SGR mouse report.
    fn wheel(&self, up: bool, col: u16, row: u16) {
        let button = if up { 64 } else { 65 };
        self.send(format!("\x1b[<{button};{};{}M", col + 1, row + 1).as_bytes());
    }

    fn seen(&self) -> Vec<u8> {
        self.seen.lock().unwrap().clone()
    }

    /// Waits until the client has written `needle`.
    fn wait_for(&self, needle: &[u8]) {
        self.wait_for_after(0, needle);
    }

    /// Waits until the client has written `needle` past the first `skip`
    /// bytes.
    fn wait_for_after(&self, skip: usize, needle: &[u8]) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !contains(&self.seen()[skip..], needle) {
            let seen = self.seen();
            assert!(
                Instant::now() < deadline,
                "the client never wrote {:?}; it last wrote:\n{:?}",
                String::from_utf8_lossy(needle),
                String::from_utf8_lossy(&seen[seen.len().saturating_sub(1500)..])
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn signal(&self, signal: rustix::process::Signal) {
        let pid = self.child.process_id().expect("the client's pid");
        let pid = rustix::process::Pid::from_raw(pid as i32).expect("a pid");
        rustix::process::kill_process(pid, signal).expect("signal the client");
    }

    /// Whether the terminal is in cooked mode, with line editing on.
    fn cooked(&self) -> bool {
        let termios = self
            .master
            .as_ref()
            .and_then(|master| master.get_termios())
            .expect("the pty's modes");
        // The flags' names, so the test needs no platform's numbers.
        format!("{:?}", termios.local_flags).contains("ICANON")
    }

    /// Waits until the terminal is cooked, or is not.
    fn wait_cooked(&self, cooked: bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while self.cooked() != cooked {
            assert!(
                Instant::now() < deadline,
                "the terminal never became {}",
                if cooked { "cooked" } else { "raw" }
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Waits for the client to end.
    fn wait_exit(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if self.child.try_wait().expect("wait").is_some() {
                return;
            }
            assert!(Instant::now() < deadline, "the client never ended");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for Outer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        self.master.take();
    }
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

/// Whether the bytes draw a pane's place in its history, as `[9/312]`.
fn has_badge(bytes: &[u8]) -> bool {
    bytes.iter().enumerate().any(|(at, byte)| {
        if *byte != b'[' || (at > 0 && bytes[at - 1] == 0x1b) {
            return false;
        }
        let rest = &bytes[at + 1..];
        let up = rest.iter().take_while(|b| b.is_ascii_digit()).count();
        let Some(rest) = rest.get(up..).and_then(|rest| rest.strip_prefix(b"/")) else {
            return false;
        };
        let lines = rest.iter().take_while(|b| b.is_ascii_digit()).count();
        up > 0 && lines > 0 && rest.get(lines) == Some(&b']')
    })
}

/// The bytes after the client took the screen.
fn after_start(seen: &[u8]) -> &[u8] {
    let start = seen
        .windows(5)
        .position(|window| window == b"\x1b[>5u")
        .expect("the client pushed its keyboard flags");
    &seen[start..]
}

fn assert_given_back(seen: &[u8]) {
    let after = after_start(seen);
    for restore in [
        &b"\x1b[<u"[..],
        b"\x1b[?1000l",
        b"\x1b[?1006l",
        b"\x1b[?2004l",
        b"\x1b[?1004l",
        b"\x1b[?25h",
    ] {
        assert!(
            contains(after, restore),
            "{:?} never restored",
            String::from_utf8_lossy(restore)
        );
    }
    assert!(
        after.ends_with(b"\x1b[?1049l"),
        "the alternate screen is left last"
    );
}

fn started(name: &str) -> (Sandbox, Outer) {
    let mut sandbox = Sandbox::new(name);
    sandbox.start();
    let outer = Outer::start(&sandbox);
    // Disambiguated keys only, after the alternate screen.
    outer.wait_for(b"\x1b[>5u");
    (sandbox, outer)
}

#[test]
fn kitty_flags_a_killed_client_left_are_cleared_for_the_shell() {
    // A terminal with one flag stack, where a client killed outright left
    // its entry: the next client clears it before it takes the screen,
    // and pops only its own on the way out.
    let mut sandbox = Sandbox::new("terminal-stale");
    sandbox.start();
    let mut outer = Outer::start_with_flags(&sandbox, Some(1));
    outer.wait_for(b"\x1b[>5u");
    let seen = outer.seen();
    let cleared = seen
        .windows(7)
        .position(|window| window == b"\x1b[=0;1u")
        .expect("the stale flags are cleared");
    let screen = seen
        .windows(8)
        .position(|window| window == b"\x1b[?1049h")
        .expect("the screen is taken");
    assert!(cleared < screen, "cleared on the shell's screen");
    outer.signal(rustix::process::Signal::TERM);
    outer.wait_exit();

    // Flags of none are left as they are.
    let mut outer = Outer::start(&sandbox);
    outer.wait_for(b"\x1b[>5u");
    assert!(!contains(&outer.seen(), b"\x1b[=0;1u"));
    outer.signal(rustix::process::Signal::TERM);
    outer.wait_exit();
}

#[test]
fn a_terminated_client_gives_the_terminal_back() {
    let (_sandbox, mut outer) = started("terminal-sigterm");
    outer.signal(rustix::process::Signal::TERM);
    outer.wait_exit();
    outer.wait_for(b"\x1b[?1049l");
    assert_given_back(&outer.seen());
}

#[test]
fn a_hangup_with_the_terminal_still_there_gives_it_back() {
    let (_sandbox, mut outer) = started("terminal-sighup");
    outer.signal(rustix::process::Signal::HUP);
    outer.wait_exit();
    outer.wait_for(b"\x1b[?1049l");
    assert_given_back(&outer.seen());
}

#[test]
fn an_interrupted_client_gives_the_terminal_back() {
    let (_sandbox, mut outer) = started("terminal-sigint");
    outer.signal(rustix::process::Signal::INT);
    outer.wait_exit();
    outer.wait_for(b"\x1b[?1049l");
    assert_given_back(&outer.seen());
}

#[test]
fn a_client_ended_while_it_asks_the_terminal_gives_it_back() {
    // The terminal never answers, so the client waits out its probe with
    // the terminal in raw mode.
    let mut sandbox = Sandbox::new("terminal-probe");
    sandbox.start();
    let mut outer = Outer::start_answering(&sandbox, false);
    outer.wait_for(b"\x1b[c");
    assert!(!outer.cooked(), "the terminal is raw while the client asks");
    outer.signal(rustix::process::Signal::TERM);
    outer.wait_exit();
    assert!(outer.cooked(), "the terminal is cooked again");
    // Whatever of the screen it took, it gave back.
    let seen = outer.seen();
    if let Some(at) = seen.windows(8).position(|window| window == b"\x1b[?1049h") {
        outer.wait_for_after(at, b"\x1b[?1049l");
    }
}

#[test]
fn a_stopped_client_gives_the_terminal_back_and_takes_it_again_when_it_continues() {
    let (_sandbox, mut outer) = started("terminal-sigtstp");
    let before = outer.seen().len();
    outer.signal(rustix::process::Signal::TSTP);
    outer.wait_for_after(before, b"\x1b[?1049l");
    outer.wait_cooked(true);
    assert!(
        contains(&outer.seen()[before..], b"\x1b[<u"),
        "the keyboard flags are popped for the shell"
    );

    let before = outer.seen().len();
    outer.signal(rustix::process::Signal::CONT);
    outer.wait_for_after(before, b"\x1b[?1049h");
    outer.wait_for_after(before, b"\x1b[>5u");
    outer.wait_cooked(false);

    outer.signal(rustix::process::Signal::TERM);
    outer.wait_exit();
    outer.wait_for_after(before, b"\x1b[?1049l");
    assert!(outer.cooked());
}

#[test]
fn the_wheel_scrolls_a_shell_back_without_copy_mode_and_typing_reaches_it() {
    let mut sandbox = Sandbox::new("terminal-wheel");
    // No offer of the agent integrations over the pane.
    let state = sandbox.root.join("state/twyx");
    std::fs::create_dir_all(&state).expect("create the state directory");
    std::fs::write(state.join("integrations-offered"), "").expect("write the marker");
    sandbox.start();
    let mut outer = Outer::start(&sandbox);
    outer.wait_for(b"\x1b[>5u");
    // The shell runs a command once it has started: a login shell's prompt
    // can be anything, so wait for the command's output, not the prompt.
    outer.send(b"echo ready-$((6*7))\r");
    let deadline = Instant::now() + Duration::from_secs(30);
    while !contains(&outer.seen(), b"ready-42") {
        let seen = outer.seen();
        assert!(
            Instant::now() < deadline,
            "the shell never ran a command; the terminal last got:\n{}",
            String::from_utf8_lossy(&seen[seen.len().saturating_sub(2000)..])
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    outer.send(b"seq 1 300\r");
    outer.wait_for(b"300");
    // Down at the live screen does nothing: no copy mode, and no place in
    // the history on the pane's frame.
    let before = outer.seen().len();
    outer.wheel(false, 10, 10);
    std::thread::sleep(Duration::from_millis(300));
    let after_down = &outer.seen()[before..];
    assert!(
        !has_badge(after_down) && !contains(after_down, b"COPY"),
        "{:?}",
        String::from_utf8_lossy(after_down)
    );
    for _ in 0..3 {
        outer.wheel(true, 10, 10);
    }
    // Three notches of three lines, shown on the pane's frame.
    outer.wait_for_after(before, b"[9/");
    assert!(has_badge(&outer.seen()[before..]));
    std::thread::sleep(Duration::from_millis(300));
    outer.send(b"echo typed$((3+4))\r");
    outer.wait_for_after(before, b"typed7");
    assert!(
        !contains(after_start(&outer.seen()), b"COPY"),
        "the wheel opened no copy mode"
    );
    outer.signal(rustix::process::Signal::TERM);
    outer.wait_exit();
}

/// A client on a sandbox whose pane is a shell that has run a command: no
/// offer over the pane, and no copy with this machine's own clipboard tool.
fn shell_ready(name: &str) -> (Sandbox, Outer) {
    let mut sandbox = Sandbox::new(name);
    let state = sandbox.root.join("state/twyx");
    std::fs::create_dir_all(&state).expect("create the state directory");
    std::fs::write(state.join("integrations-offered"), "").expect("write the marker");
    let config = sandbox.root.join("config/twyx");
    std::fs::create_dir_all(&config).expect("create the config directory");
    std::fs::write(config.join("config.toml"), "[clipboard]\nnative = false\n")
        .expect("write the config");
    sandbox.start();
    let outer = Outer::start(&sandbox);
    outer.wait_for(b"\x1b[>5u");
    outer.send(b"echo ready-$((6*7))\r");
    let deadline = Instant::now() + Duration::from_secs(30);
    while !contains(&outer.seen(), b"ready-42") {
        let seen = outer.seen();
        assert!(
            Instant::now() < deadline,
            "the shell never ran a command; the terminal last got:\n{}",
            String::from_utf8_lossy(&seen[seen.len().saturating_sub(2000)..])
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    (sandbox, outer)
}

/// A left button event at a cell of the outer terminal, as an SGR mouse
/// report: a press, a drag or a release.
fn left(outer: &Outer, code: u8, col: u16, row: u16, release: bool) {
    let end = if release { 'm' } else { 'M' };
    outer.send(format!("\x1b[<{code};{};{}{end}", col + 1, row + 1).as_bytes());
}

#[test]
fn a_drag_across_a_wrapped_line_copies_it_as_one_line() {
    let (_sandbox, mut outer) = shell_ready("terminal-select");
    // The pane's cells start at column 1, row 2, and are 98 wide: the
    // address takes the first row and 52 cells of the second.
    let address = format!("https://example.com/{}", "0".repeat(130));
    outer.send(b"printf '\\033[H\\033[2J'; printf 'https://example.com/%0130d\\n' 0\r");
    outer.wait_for(b"0000000000000");
    std::thread::sleep(Duration::from_millis(300));
    let before = outer.seen().len();
    left(&outer, 0, 1, 2, false);
    left(&outer, 32, 20, 2, false);
    left(&outer, 32, 52, 3, false);
    left(&outer, 0, 52, 3, true);
    outer.wait_for_after(before, twyx_tui::clipboard::osc52(&address).as_bytes());
    outer.wait_for_after(before, b"copied 150 characters");

    // A double click on a path takes all of it, line number too.
    outer.send(b"printf '\\033[H\\033[2J'; echo 'see (src/engine/ghostty.rs:742) there'\r");
    outer.wait_for(b"see (src/");
    std::thread::sleep(Duration::from_millis(300));
    let before = outer.seen().len();
    for _ in 0..2 {
        left(&outer, 0, 10, 2, false);
        left(&outer, 0, 10, 2, true);
    }
    outer.wait_for_after(
        before,
        twyx_tui::clipboard::osc52("src/engine/ghostty.rs:742").as_bytes(),
    );
    outer.signal(rustix::process::Signal::TERM);
    outer.wait_exit();
}
