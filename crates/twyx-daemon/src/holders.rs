//! Holders: starting one, connecting to one, and relaying its messages.

use std::collections::BTreeSet;
use std::io::{BufReader, BufWriter};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::mpsc::{self, Sender};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};

use twyx_core::pane::PaneId;
use twyx_core::tuning;
use twyx_protocol::holder::{ClientAct, FromHolder, Hello, ToHolder, Welcome};
use twyx_protocol::wire;

use crate::daemon::Event;

#[derive(Clone)]
pub(crate) struct HolderLink {
    out: Sender<ToHolder>,
    /// The holder's protocol minor.
    minor: u16,
    /// The holder's process, as its socket says.
    pid: Option<u32>,
    /// The most bytes of scrollback the pane keeps.
    pub(crate) budget: usize,
    /// The clients that have a view of their own of the pane.
    pub(crate) own: BTreeSet<u64>,
}

impl std::fmt::Debug for HolderLink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("HolderLink")
    }
}

impl HolderLink {
    /// Connects to a holder and takes its welcome, waiting at most
    /// `welcome_timeout` for it. The holder's messages are read only once
    /// the returned [`Reader`] starts, so the daemon can put the link in
    /// place before any of them is handled.
    pub(crate) fn connect(
        socket: &Path,
        pane: PaneId,
        build: String,
        welcome_timeout: Duration,
    ) -> Result<(Self, Welcome, Reader)> {
        let stream = match connect_now(socket) {
            Ok(stream) => stream,
            // The holder's queue of connections is full: it is alive but
            // has not taken one in a long time.
            Err(error)
                if matches!(
                    error.raw_os_error(),
                    Some(code) if code == rustix::io::Errno::AGAIN.raw_os_error()
                        || code == rustix::io::Errno::INPROGRESS.raw_os_error()
                ) =>
            {
                return Err(Busy.into());
            }
            Err(error) => {
                return Err(error).with_context(|| format!("connect to {}", socket.display()));
            }
        };
        // Read now: a holder that turns us away may close the socket.
        let peer = crate::peer::pid(&stream);
        // A holder that is stopped or stuck must not hold up the daemon.
        stream
            .set_read_timeout(Some(welcome_timeout))
            .context("set the holder welcome timeout")?;
        let mut reader = BufReader::new(stream.try_clone().context("clone the holder stream")?);
        let mut writer = BufWriter::new(stream);

        wire::write(
            &mut writer,
            &ToHolder::Hello(Hello {
                major: twyx_protocol::holder::MAJOR,
                minor: twyx_protocol::holder::MINOR,
                pane: pane.raw(),
                build: build.clone(),
            }),
        )
        .context("send the holder hello")?;

        let welcome = match wire::read::<FromHolder>(&mut reader) {
            Ok(Some(FromHolder::Welcome(welcome))) => welcome,
            Ok(Some(FromHolder::Unsupported { major, .. })) => {
                return Err(Legacy { major, pid: peer }.into());
            }
            Err(error) if timed_out(&error) => return Err(Busy.into()),
            Err(error) => return Err(error.context("read the welcome")),
            _ => bail!("holder {} did not welcome us", socket.display()),
        };
        reader
            .get_ref()
            .set_read_timeout(None)
            .context("clear the holder welcome timeout")?;

        let (out, queued) = mpsc::channel::<ToHolder>();
        thread::Builder::new()
            .name(format!("twyx-holder-out-{pane}"))
            .spawn(move || {
                for message in queued {
                    // A message too large to send, such as a huge paste, is
                    // left out; the link stays good for the next key.
                    let framed = match wire::encode(&message) {
                        Ok(framed) => framed,
                        Err(error) => {
                            eprintln!("twyx daemon: a message to pane {pane}: {error:#}");
                            continue;
                        }
                    };
                    // A socket that fails is closed at the holder's end too;
                    // the reader sees that.
                    if wire::write_encoded(&mut writer, &framed).is_err() {
                        break;
                    }
                }
            })
            .context("start the holder writer")?;

        Ok((
            Self {
                out,
                minor: welcome.minor,
                pid: peer,
                // A holder that says its budget does so next.
                budget: tuning::PANE_SCROLLBACK_BYTES,
                own: BTreeSet::new(),
            },
            welcome,
            Reader { reader, pane },
        ))
    }

    /// The holder's process, when the operating system says.
    pub(crate) fn pid(&self) -> Option<u32> {
        self.pid
    }

    /// Whether the holder takes agent rules and reports screen matches.
    pub(crate) fn reads_screens(&self) -> bool {
        self.minor >= 2
    }

    /// Whether the holder pastes for twyx under Invariant 5.
    pub(crate) fn injects(&self) -> bool {
        self.minor >= 3
    }

    /// Whether the holder kills a process group and reports screen tails.
    pub(crate) fn has_groups(&self) -> bool {
        self.minor >= 4
    }

    /// The holder protocol minor the holder speaks.
    pub(crate) fn minor(&self) -> u16 {
        self.minor
    }

    /// Whether the holder has copy mode.
    pub(crate) fn copies(&self) -> bool {
        self.minor >= 1
    }

    /// Whether the holder scrolls its viewport without copy mode.
    pub(crate) fn scrolls(&self) -> bool {
        self.minor >= 7
    }

    /// Whether the holder keeps a mouse selection.
    pub(crate) fn selects(&self) -> bool {
        self.minor >= 8
    }

    /// Whether the holder keeps a view of the pane for each client.
    pub(crate) fn separates(&self) -> bool {
        self.minor >= 9
    }

    /// Sends what one client does to its view of the pane, which an older
    /// holder does to every client's.
    pub(crate) fn send_from(&self, client: u64, act: ClientAct) {
        if self.separates() {
            self.send(ToHolder::From { client, act });
            return;
        }
        match act {
            ClientAct::Input(event) => self.send(ToHolder::Input(event)),
            ClientAct::Copy(action) => self.send(ToHolder::Copy(action)),
            ClientAct::Scroll { lines } => self.send(ToHolder::Scroll { lines }),
            ClientAct::Snapshot => self.send(ToHolder::Snapshot),
            ClientAct::Leave => {}
        }
    }

    /// Whether the holder reports the colours a client gives it.
    pub(crate) fn takes_colours(&self) -> bool {
        self.minor >= 5
    }

    pub(crate) fn send(&self, message: ToHolder) {
        let _ = self.out.send(message);
    }
}

/// Connects to a socket without waiting. A plain connect waits for a
/// listener that is stopped and whose queue of connections is full; this
/// fails at once instead.
fn connect_now(socket: &Path) -> std::io::Result<UnixStream> {
    use rustix::net::{AddressFamily, SocketAddrUnix, SocketType};
    let fd = rustix::net::socket(AddressFamily::UNIX, SocketType::STREAM, None)?;
    rustix::io::fcntl_setfd(&fd, rustix::io::FdFlags::CLOEXEC)?;
    rustix::io::ioctl_fionbio(&fd, true)?;
    rustix::net::connect(&fd, &SocketAddrUnix::new(socket)?)?;
    let stream = UnixStream::from(fd);
    stream.set_nonblocking(false)?;
    Ok(stream)
}

/// The reading half of a holder link, not yet started.
pub(crate) struct Reader {
    reader: BufReader<UnixStream>,
    pane: PaneId,
}

impl std::fmt::Debug for Reader {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Reader({})", self.pane)
    }
}

impl Reader {
    /// Relays the holder's messages to the daemon, then tells it when the
    /// holder is gone. A reader that cannot start reports the holder gone
    /// at once, so the pane does not wait on a link that never speaks.
    pub(crate) fn start(self, events: Sender<Event>) {
        let Self { mut reader, pane } = self;
        let gone = events.clone();
        let started = thread::Builder::new()
            .name(format!("twyx-holder-in-{pane}"))
            .spawn(move || {
                while let Ok(Some(message)) = wire::read::<FromHolder>(&mut reader) {
                    if events.send(Event::Holder { pane, message }).is_err() {
                        return;
                    }
                }
                let _ = events.send(Event::HolderGone { pane });
            });
        if let Err(error) = started {
            eprintln!("twyx daemon: read the holder of pane {pane}: {error}");
            let _ = gone.send(Event::HolderGone { pane });
        }
    }
}

/// A holder of a protocol major this daemon cannot adopt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Legacy {
    pub major: u16,
    pub pid: Option<u32>,
}

impl std::fmt::Display for Legacy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "a holder of protocol {}", self.major)
    }
}

impl std::error::Error for Legacy {}

/// A holder that took the connection but did not welcome the daemon in
/// time: stopped or stuck, but alive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Busy;

impl std::fmt::Display for Busy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the holder did not answer in time")
    }
}

impl std::error::Error for Busy {}

fn timed_out(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| {
        cause.downcast_ref::<std::io::Error>().is_some_and(|io| {
            matches!(
                io.kind(),
                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
            )
        })
    })
}

/// What came of connecting to a holder that outlived a daemon.
pub(crate) enum Adoption {
    /// Welcomed; the daemon starts the reader once the link is in place.
    Linked(HolderLink, Box<Welcome>, Reader),
    /// Alive but not answering; try again later.
    Busy,
    /// From a build too old to adopt.
    Legacy(Legacy),
    /// Nothing listens; the socket is stale.
    Gone,
}

/// Connects to a holder that outlived a daemon.
pub(crate) fn adopt(socket: &Path, pane: PaneId, build: String) -> Adoption {
    match HolderLink::connect(socket, pane, build, tuning::HOLDER_WELCOME_TIMEOUT) {
        Ok((link, welcome, reader)) => Adoption::Linked(link, Box::new(welcome), reader),
        Err(error) => {
            if let Some(legacy) = error.downcast_ref::<Legacy>() {
                Adoption::Legacy(*legacy)
            } else if error.downcast_ref::<Busy>().is_some() {
                Adoption::Busy
            } else {
                Adoption::Gone
            }
        }
    }
}

/// What a new holder runs, and where.
#[derive(Debug)]
pub(crate) struct Start<'a> {
    pub binary: &'a Path,
    pub socket: PathBuf,
    pub pane: PaneId,
    pub argv: &'a [String],
    pub cwd: &'a str,
    /// Variables for the command, over the daemon's own.
    pub env: &'a [(String, String)],
    pub cols: u16,
    pub rows: u16,
    /// The lines of history the pane keeps, as `[terminal]
    /// scrollback-lines` says; fewer for a pane too wide for its budget.
    pub scrollback: u32,
    /// The most scrollback in bytes, when the lines would take more than
    /// what all panes together may keep.
    pub scrollback_bytes: Option<usize>,
    /// Where the holder writes the pane's history, if it keeps one.
    pub history: Option<PathBuf>,
    /// A history to show above the new output.
    pub after: Option<PathBuf>,
    /// The paper and ink the command reads from the start.
    pub colours: Option<twyx_protocol::holder::PaneColours>,
    /// Start the command, a shell alone, as a login shell.
    pub login: bool,
    /// Where the holder writes its errors.
    pub log: PathBuf,
}

/// Starts a holder and connects to it once it listens.
pub(crate) fn start(
    start: Start<'_>,
    build: &str,
    events: &Sender<Event>,
) -> Result<(HolderLink, Welcome)> {
    if start.argv.is_empty() {
        bail!("a pane needs a command");
    }
    let scrollback_lines = twyx_holder::session::lines_for(start.scrollback, start.cols);
    let mut command = twyx_core::launch::holder(start.binary, &start.pane.to_string());
    if let Some(history) = &start.history {
        command.arg("--history").arg(history);
    }
    if let Some(after) = &start.after {
        command.arg("--after").arg(after);
    }
    if let Some(colours) = start.colours {
        let hex = |[r, g, b]: [u8; 3]| format!("{r:02x}{g:02x}{b:02x}");
        command
            .arg("--colours")
            .arg(format!("{}:{}", hex(colours.paper), hex(colours.ink)));
    }
    if start.login {
        command.arg("--login");
    }
    // Values go in the holder's environment, not its argv, which any user
    // can read with ps.
    for (name, value) in start.env {
        command.arg(format!("--env={name}")).env(name, value);
    }
    command
        .arg("--pane")
        .arg(start.pane.to_string())
        .arg("--socket")
        .arg(&start.socket)
        .arg("--cols")
        .arg(start.cols.to_string())
        .arg("--rows")
        .arg(start.rows.to_string())
        .arg("--scrollback-lines")
        .arg(scrollback_lines.to_string())
        .args(
            start
                .scrollback_bytes
                .map(|bytes| format!("--scrollback-bytes={bytes}")),
        )
        .arg("--cwd")
        .arg(start.cwd)
        .arg("--")
        .args(start.argv)
        .stdin(Stdio::null())
        .stdout(Stdio::null());
    match crate::logs::open(&start.log) {
        Ok(log) => command.stderr(log),
        Err(error) => {
            eprintln!("twyx daemon: {error:#}");
            command.stderr(Stdio::null())
        }
    };
    let mut child = command
        .spawn()
        .with_context(|| format!("start the holder for pane {}", start.pane))?;
    let connected = connect_new(&start.socket, start.pane, build, &mut child);
    match &connected {
        Ok(_) => {}
        // A holder that never answered is not left running with no pane.
        Err(_) => {
            let _ = child.kill();
        }
    }
    wait_for_exit(child, start.pane);
    let (link, welcome, reader) = connected?;
    reader.start(events.clone());
    Ok((link, welcome))
}

/// Connects to a holder just started, once it listens. The holder may
/// replay a long history before it answers, so it has longer to welcome
/// the daemon than a holder being adopted.
fn connect_new(
    socket: &Path,
    pane: PaneId,
    build: &str,
    child: &mut std::process::Child,
) -> Result<(HolderLink, Welcome, Reader)> {
    let deadline = Instant::now() + tuning::HOLDER_LISTEN_TIMEOUT;
    loop {
        match HolderLink::connect(socket, pane, build.to_owned(), tuning::HOLDER_START_TIMEOUT) {
            Ok(connected) => return Ok(connected),
            // A holder that took the connection but did not answer in all
            // that time is stuck; asking again will not help.
            Err(error) if error.downcast_ref::<Busy>().is_some() => return Err(error),
            Err(error) => {
                if let Ok(Some(status)) = child.try_wait() {
                    return Err(error.context(format!("the holder ended: {status}")));
                }
                if Instant::now() >= deadline {
                    return Err(error);
                }
                thread::sleep(Duration::from_millis(20));
            }
        }
    }
}

/// Reaps a holder this daemon started, and logs how it ended when it did
/// not end well. A holder adopted from an earlier daemon is not this
/// daemon's child; its end shows only as a closed socket.
fn wait_for_exit(mut child: std::process::Child, pane: PaneId) {
    let spawned = thread::Builder::new()
        .name(format!("twyx-holder-wait-{pane}"))
        .stack_size(64 * 1024)
        .spawn(move || match child.wait() {
            Ok(status) if status.success() => {}
            Ok(status) => eprintln!("twyx daemon: the holder of pane {pane} ended: {status}"),
            Err(error) => eprintln!("twyx daemon: wait for the holder of pane {pane}: {error}"),
        });
    if let Err(error) = spawned {
        eprintln!("twyx daemon: watch the holder of pane {pane}: {error}");
    }
}

pub(crate) fn screen_size(snapshot: &[u8]) -> (u16, u16) {
    match wire::decode_body::<twyx_protocol::grid::Snapshot>(snapshot) {
        Ok(snapshot) => (snapshot.screen.cols, snapshot.screen.rows),
        Err(_) => (80, 24),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connecting_to_a_stale_socket_is_refused_and_to_a_live_one_works() {
        let dir = std::env::temp_dir().join(format!("twyx-connect-now-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("a directory");
        let socket = dir.join("live.sock");
        let listener = std::os::unix::net::UnixListener::bind(&socket).expect("bind");
        assert!(connect_now(&socket).is_ok());
        drop(listener);
        // A process another test starts holds the listener too, from its
        // fork until its exec.
        let deadline = Instant::now() + Duration::from_secs(5);
        let refused = loop {
            match connect_now(&socket) {
                Err(refused) => break refused,
                Ok(_) => assert!(Instant::now() < deadline, "a stale socket connects"),
            }
            thread::sleep(Duration::from_millis(10));
        };
        assert_eq!(refused.kind(), std::io::ErrorKind::ConnectionRefused);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_listener_that_takes_no_connections_turns_one_away_at_once() {
        use rustix::net::{AddressFamily, SocketAddrUnix, SocketType};
        let dir = std::env::temp_dir().join(format!("twyx-connect-full-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("a directory");
        let socket = dir.join("full.sock");
        let listener =
            rustix::net::socket(AddressFamily::UNIX, SocketType::STREAM, None).expect("a socket");
        rustix::net::bind(
            &listener,
            &SocketAddrUnix::new(&socket).expect("an address"),
        )
        .expect("bind");
        rustix::net::listen(&listener, 0).expect("listen");
        let mut kept = Vec::new();
        let full = (0..16).find_map(|_| match connect_now(&socket) {
            Ok(stream) => {
                kept.push(stream);
                None
            }
            Err(error) => Some(error),
        });
        let full = full.expect("the queue never filled");
        assert_eq!(full.kind(), std::io::ErrorKind::WouldBlock);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
