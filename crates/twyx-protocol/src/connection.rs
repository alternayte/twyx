//! One connection to the daemon, as a client.

use std::io::BufReader;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};

use crate::client::{ClientHello, FromDaemon, MAJOR, MINOR, ServerHello, ToDaemon};
use crate::wire;

/// A connected client, with the daemon's greeting.
#[derive(Debug)]
pub struct Connection {
    pub reader: BufReader<UnixStream>,
    pub writer: UnixStream,
    pub hello: ServerHello,
}

/// A connection whose two directions run on their own threads.
#[derive(Debug)]
pub struct Parts {
    pub incoming: Receiver<FromDaemon>,
    pub outgoing: Sender<ToDaemon>,
    pub hello: ServerHello,
    /// Input that never reached the daemon: from the first write that
    /// failed on, every key, paste and focus change sent, for a client to
    /// send again once it has a daemon.
    pub unsent: std::sync::Arc<std::sync::Mutex<Vec<crate::input::InputEvent>>>,
}

/// Connects as a client. An interactive client is a TUI or desktop client;
/// a CLI command is not.
/// Connects to the daemon. An interactive client shows `workspace` when it
/// still exists, and else the one a new client shows.
pub fn connect(
    socket: &Path,
    cols: u16,
    rows: u16,
    interactive: bool,
    workspace: Option<u64>,
) -> Result<Connection> {
    let stream = crate::peer::dial(socket)
        .with_context(|| format!("connect to the daemon on {}", socket.display()))?;
    let hello = ClientHello {
        major: MAJOR,
        minor: MINOR,
        build: crate::BUILD_ID.to_owned(),
        cols,
        rows,
        interactive,
        workspace,
    };
    greet(stream, hello, twyx_core::tuning::DAEMON_WELCOME_TIMEOUT).with_context(|| {
        format!(
            "the daemon on {} did not welcome this client",
            socket.display()
        )
    })
}

/// Greets the daemon at the other end of `stream`, which may take `limit`
/// to answer.
pub(crate) fn greet(stream: UnixStream, hello: ClientHello, limit: Duration) -> Result<Connection> {
    let reader = BufReader::new(stream.try_clone().context("clone the socket")?);
    let mut connection = Connection {
        reader,
        writer: stream,
        hello: ServerHello {
            major: MAJOR,
            minor: MINOR,
            build: String::new(),
            pid: 0,
            client: 0,
            panes: Vec::new(),
            clients: 0,
            legacy: Vec::new(),
            sidebar: None,
        },
    };
    connection.send(&ToDaemon::Hello(hello))?;
    // A daemon that takes the connection but never answers is hung; the
    // client says so rather than wait without end.
    connection
        .writer
        .set_read_timeout(Some(limit))
        .context("set the welcome timeout")?;
    match connection.receive()? {
        FromDaemon::Welcome(hello) => {
            connection
                .writer
                .set_read_timeout(None)
                .context("clear the welcome timeout")?;
            connection.hello = hello;
            Ok(connection)
        }
        // This daemon hangs up as it answers, and macOS sets no option on a
        // socket whose other end is closed.
        FromDaemon::Unsupported { major, minor, pid } => {
            Err(Unsupported { major, minor, pid }.into())
        }
        other => bail!("the daemon greeted with {other:?}"),
    }
}

/// The `twyx` binary, which carries the daemon. A client binary sits next to
/// it, and `TWYX_BINARY` overrides the search.
fn daemon_binary() -> Result<std::path::PathBuf> {
    if let Some(path) = std::env::var_os("TWYX_BINARY") {
        return Ok(path.into());
    }
    binary_beside(&std::env::current_exe().context("find the twyx binary")?)
}

fn binary_beside(current: &Path) -> Result<std::path::PathBuf> {
    if let Some(directory) = current.parent() {
        let sibling = directory.join("twyx");
        if sibling.is_file() {
            return Ok(sibling);
        }
    }
    // Another client binary would start itself, not a daemon.
    if current.file_name() == Some(std::ffi::OsStr::new("twyx")) {
        return Ok(current.to_path_buf());
    }
    bail!(
        "no twyx binary next to {}; build it with cargo build -p twyx, or set TWYX_BINARY",
        current.display()
    )
}

/// Waits for a daemon to answer, starting one first when there is none.
/// A daemon that speaks another major of the client protocol.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unsupported {
    pub major: u16,
    pub minor: u16,
    pub pid: u32,
}

impl std::fmt::Display for Unsupported {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "the daemon (pid {}) speaks client protocol {}.{}",
            self.pid, self.major, self.minor
        )
    }
}

impl std::error::Error for Unsupported {}

/// Connects to this build's daemon. A daemon from another build is stopped
/// and a new one started, so the panes it adopts keep running: at once when
/// no other interactive client is attached, or when it cannot serve this
/// client at all, and otherwise only after `ask` agrees. `ask` gets the
/// number of other clients; when it declines, the client keeps the daemon
/// it found.
pub fn attach(
    paths: &twyx_core::paths::Paths,
    cols: u16,
    rows: u16,
    interactive: bool,
    workspace: Option<u64>,
    ask: impl FnOnce(u32) -> bool,
) -> Result<Connection> {
    ensure_daemon(paths)?;
    let pid = match connect(&paths.socket(), cols, rows, interactive, workspace) {
        Ok(connection) if connection.hello.build == crate::BUILD_ID => return Ok(connection),
        Ok(connection) => {
            let others = connection.hello.clients;
            if others > 0 && !ask(others) {
                return Ok(connection);
            }
            let pid = connection.hello.pid;
            let mut connection = connection;
            let _ = connection.send(&ToDaemon::Shutdown);
            pid
        }
        Err(error) => match error.downcast_ref::<Unsupported>() {
            Some(unsupported) => unsupported.pid,
            None => return Err(error),
        },
    };
    stop(paths, pid)?;
    ensure_daemon(paths)?;
    connect(&paths.socket(), cols, rows, interactive, workspace)
}

/// The workspace of the repository the client starts in, opened without
/// moving another client; `None` outside a repository and inside a twyx
/// pane, where a client shows the workspace it used last.
pub fn open_here(paths: &twyx_core::paths::Paths) -> Result<Option<u64>> {
    let here = match std::env::current_dir() {
        Ok(here) if std::env::var_os("TWYX_PANE_ID").is_none() => here,
        _ => return Ok(None),
    };
    if !twyx_core::paths::in_repository(&here) {
        return Ok(None);
    }
    let shown: serde_json::Value = attach_api(paths)?.call(
        "open",
        &crate::api::Open {
            path: here.to_string_lossy().into_owned(),
            switch: false,
        },
    )?;
    Ok(shown["workspace"].as_u64())
}

/// An API v1 client of this build's daemon. A daemon from another build
/// is replaced when no interactive client is attached, and kept otherwise.
pub fn attach_api(paths: &twyx_core::paths::Paths) -> Result<crate::api::Client> {
    ensure_daemon(paths)?;
    let mut api = match crate::api::Client::connect(&paths.socket()) {
        Ok(api) => api,
        // A daemon from before API v1: replace it as a command client would.
        Err(_) => {
            drop(attach(paths, 80, 24, false, None, |_| false)?);
            crate::api::Client::connect(&paths.socket()).context(
                "the daemon is from another build without API v1; stop it with twyx daemon stop",
            )?
        }
    };
    if api.welcome.build == crate::BUILD_ID || api.welcome.clients > 0 {
        return Ok(api);
    }
    let pid = api.welcome.pid;
    // The daemon closes the connection as it stops.
    let _ = api.call::<serde_json::Value>("daemon.stop", &serde_json::Value::Null);
    stop(paths, pid)?;
    ensure_daemon(paths)?;
    crate::api::Client::connect(&paths.socket())
}

/// Waits for a daemon to go, and ends it if it does not go by itself.
fn stop(paths: &twyx_core::paths::Paths, pid: u32) -> Result<()> {
    if wait_gone(paths, pid, Duration::from_secs(2)).is_ok() {
        return Ok(());
    }
    if let Some(raw) = rustix::process::Pid::from_raw(pid as i32) {
        let _ = rustix::process::kill_process(raw, rustix::process::Signal::TERM);
    }
    // A daemon that was killed leaves its socket; the next one replaces it.
    let _ = wait_gone(paths, pid, Duration::from_secs(2));
    Ok(())
}

/// Waits at most `limit` for the daemon `pid` to be gone: its socket does
/// not answer, it no longer holds its lock, and under systemd its unit is
/// gone, so a daemon started next finds nothing of it. An attached client
/// starts a new daemon as soon as the old one goes; the pid of that one is
/// returned. Holders are not waited for; they outlive the daemon. The error
/// says what is left.
pub fn wait_gone(
    paths: &twyx_core::paths::Paths,
    pid: u32,
    limit: Duration,
) -> Result<Option<u32>> {
    let deadline = Instant::now() + limit;
    loop {
        // Only one daemon holds the lock, so another one there means that
        // `pid` let it go.
        if let Some(next) = lock_owner(&paths.daemon_lock())
            && next != pid
        {
            return Ok(Some(next));
        }
        let left = if crate::peer::dial(&paths.socket()).is_ok() {
            Some("it still answers on its socket")
        } else if !lock_free(&paths.daemon_lock()) {
            Some("it still holds its lock")
        } else if twyx_core::launch::daemon_unit_loaded() {
            Some("its systemd unit twyx-daemon is still loaded")
        } else {
            None
        };
        let Some(left) = left else {
            return Ok(None);
        };
        if Instant::now() >= deadline {
            bail!("{left}");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Whether no daemon holds the lock at `path`. The lock is taken shared
/// and let go at once, so a daemon starting meanwhile is refused for only
/// that moment.
fn lock_free(path: &Path) -> bool {
    let Ok(file) = std::fs::File::open(path) else {
        return true;
    };
    !matches!(
        rustix::fs::flock(&file, rustix::fs::FlockOperation::NonBlockingLockShared),
        Err(rustix::io::Errno::WOULDBLOCK)
    )
}

/// The daemon that holds the lock at `path`, by the pid it wrote there.
fn lock_owner(path: &Path) -> Option<u32> {
    if lock_free(path) {
        return None;
    }
    std::fs::read_to_string(path).ok()?.trim().parse().ok()
}

pub fn ensure_daemon(paths: &twyx_core::paths::Paths) -> Result<()> {
    // A runtime dir someone else made, or left open, is never used.
    if std::fs::symlink_metadata(&paths.runtime).is_ok() {
        paths.check_runtime()?;
    }
    if crate::peer::dial(&paths.socket()).is_ok() {
        return Ok(());
    }
    let binary = daemon_binary()?;
    twyx_core::launch::daemon(&binary)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .context("start the daemon")?;

    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if crate::peer::dial(&paths.socket()).is_ok() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    bail!("the daemon did not answer on {}", paths.socket().display())
}

impl Connection {
    pub fn send(&mut self, message: &ToDaemon) -> Result<()> {
        wire::write(&mut self.writer, message)
    }

    pub fn receive(&mut self) -> Result<FromDaemon> {
        match wire::read::<FromDaemon>(&mut self.reader)? {
            Some(message) => Ok(message),
            None => bail!("the daemon closed the connection"),
        }
    }

    /// Runs each direction on its own thread, so the caller never blocks on
    /// the socket while it waits for a key.
    pub fn split(self) -> Parts {
        let (outgoing, outbound) = channel::<ToDaemon>();
        let (inbound, incoming) = channel::<FromDaemon>();

        let mut writer = self.writer;
        let unsent = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let kept = std::sync::Arc::clone(&unsent);
        std::thread::spawn(move || {
            let mut outbound = outbound.into_iter();
            for message in outbound.by_ref() {
                // A message too large to send is left out, and the
                // connection stays good.
                let Ok(framed) = wire::encode(&message) else {
                    continue;
                };
                if wire::write_encoded(&mut writer, &framed).is_err() {
                    // The reader sees the end too, so the client notices the
                    // lost daemon and reconnects instead of dropping every
                    // key from here on.
                    let _ = writer.shutdown(std::net::Shutdown::Both);
                    keep_input(&kept, message);
                    break;
                }
            }
            // What the client sends until it notices is kept for the next
            // daemon.
            for message in outbound {
                keep_input(&kept, message);
            }
        });

        let mut reader = self.reader;
        std::thread::spawn(move || {
            while let Ok(Some(message)) = wire::read::<FromDaemon>(&mut reader) {
                if inbound.send(message).is_err() {
                    break;
                }
            }
        });

        Parts {
            incoming,
            outgoing,
            hello: self.hello,
            unsent,
        }
    }
}

/// The most input events a lost connection keeps.
const UNSENT_LIMIT: usize = 1024;

/// Keeps `message` when it is input, to send again.
fn keep_input(kept: &std::sync::Mutex<Vec<crate::input::InputEvent>>, message: ToDaemon) {
    if let ToDaemon::Input(event) = message {
        let mut kept = kept
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if kept.len() < UNSENT_LIMIT {
            kept.push(event);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_daemon_of_another_major_that_hangs_up_still_says_who_it_is() {
        let refusal = Unsupported {
            major: MAJOR + 1,
            minor: 0,
            pid: 42,
        };
        // The hang-up races the client, so once is not enough.
        for _ in 0..50 {
            let (client, mut daemon) = UnixStream::pair().unwrap();
            let answer = std::thread::spawn(move || {
                let mut reader = BufReader::new(daemon.try_clone().unwrap());
                wire::read::<ToDaemon>(&mut reader).unwrap();
                let Unsupported { major, minor, pid } = refusal;
                wire::write(&mut daemon, &FromDaemon::Unsupported { major, minor, pid }).unwrap();
            });
            let hello = ClientHello {
                major: MAJOR,
                minor: MINOR,
                build: String::new(),
                cols: 80,
                rows: 24,
                interactive: false,
                workspace: None,
            };
            let error = greet(client, hello, Duration::from_secs(5)).err().unwrap();
            assert_eq!(error.downcast_ref(), Some(&refusal), "{error:#}");
            answer.join().unwrap();
        }
    }

    #[test]
    fn input_a_lost_daemon_never_read_is_kept_to_send_again() {
        use crate::input::{InputEvent, KeyCode, KeyEvent, Modifiers};
        let (client, daemon) = UnixStream::pair().unwrap();
        // The daemon is gone before the client writes.
        drop(daemon);
        let connection = Connection {
            reader: BufReader::new(client.try_clone().unwrap()),
            writer: client,
            hello: ServerHello {
                major: MAJOR,
                minor: MINOR,
                build: String::new(),
                pid: 0,
                client: 1,
                panes: Vec::new(),
                clients: 0,
                legacy: Vec::new(),
                sidebar: None,
            },
        };
        let parts = connection.split();
        let keys: Vec<InputEvent> = "echo"
            .chars()
            .map(|ch| InputEvent::Key(KeyEvent::press(KeyCode::Char(ch), Modifiers::empty())))
            .collect();
        for key in &keys {
            parts.outgoing.send(ToDaemon::Input(key.clone())).unwrap();
        }
        // Not input: nothing to send again.
        parts.outgoing.send(ToDaemon::WatchOverview).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while parts.unsent.lock().unwrap().len() < keys.len() {
            assert!(Instant::now() < deadline, "the keys were not kept");
            std::thread::sleep(Duration::from_millis(5));
        }
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(*parts.unsent.lock().unwrap(), keys);
    }

    #[test]
    fn a_client_without_the_twyx_binary_beside_it_never_starts_itself_as_the_daemon() {
        let directory = std::env::temp_dir().join(format!("twyx-binary-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let desktop = directory.join("twyx-desktop");
        std::fs::write(&desktop, "").unwrap();
        assert!(
            binary_beside(&desktop).is_err(),
            "the desktop binary would open a window for each start"
        );
        let twyx = directory.join("twyx");
        std::fs::write(&twyx, "").unwrap();
        assert_eq!(binary_beside(&desktop).unwrap(), twyx);
        assert_eq!(binary_beside(&twyx).unwrap(), twyx);
        std::fs::remove_dir_all(&directory).unwrap();
    }
}
