//! Who may talk to whom on a twyx socket: both ends run as one user.

use std::os::unix::fs::MetadataExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result, bail};

/// Refuses a peer that runs as another user.
///
/// The OS user is the boundary: every process of this user has full rights on
/// the socket, agents in panes included.
pub fn accept(stream: &UnixStream) -> Result<()> {
    let peer = peer_uid(stream)?;
    let ours = rustix::process::geteuid().as_raw();
    if peer != ours {
        bail!("refusing a peer that runs as uid {peer}, not {ours}");
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn peer_uid(stream: &UnixStream) -> Result<u32> {
    let credentials = rustix::net::sockopt::socket_peercred(stream)
        .with_context(|| "read the peer credentials")?;
    Ok(credentials.uid.as_raw())
}

#[cfg(not(target_os = "linux"))]
fn peer_uid(stream: &UnixStream) -> Result<u32> {
    let (uid, _) = nix::unistd::getpeereid(stream).with_context(|| "read the peer credentials")?;
    Ok(uid.as_raw())
}

/// The process at the other end of a socket, if the OS says.
#[cfg(target_os = "linux")]
pub fn pid(stream: &UnixStream) -> Option<u32> {
    rustix::net::sockopt::socket_peercred(stream)
        .ok()
        .map(|credentials| credentials.pid.as_raw_nonzero().get() as u32)
}

/// The process at the other end of a socket, if the OS says.
#[cfg(not(target_os = "linux"))]
pub fn pid(stream: &UnixStream) -> Option<u32> {
    nix::sys::socket::getsockopt(stream, nix::sys::socket::sockopt::LocalPeerPid)
        .ok()
        .and_then(|pid| u32::try_from(pid).ok())
}

/// Connects to a twyx socket only when its directory is this user's alone
/// and the process listening runs as this user. Another user can create
/// `/tmp/twyx-<uid>` first and listen there.
pub fn dial(socket: &Path) -> Result<UnixStream> {
    let dir = socket.parent().unwrap_or(Path::new("/"));
    let metadata =
        std::fs::symlink_metadata(dir).with_context(|| format!("read {}", dir.display()))?;
    let ours = rustix::process::geteuid().as_raw();
    if !metadata.is_dir() || metadata.uid() != ours || metadata.mode() & 0o077 != 0 {
        bail!(
            "{} must be a directory of uid {ours} with mode 0700; it is not, so twyx will not use the socket in it",
            dir.display()
        );
    }
    let stream =
        UnixStream::connect(socket).with_context(|| format!("connect to {}", socket.display()))?;
    accept(&stream)?;
    Ok(stream)
}

/// How long an acceptor waits after it could not take or serve a
/// connection, so a process out of threads or descriptors does not spin.
const ACCEPT_PAUSE: Duration = Duration::from_millis(100);

/// Accepts connections on `listener` for as long as the process runs, and
/// serves each on a thread of its own named `name`. When no thread can
/// start, as when the process is out of threads or memory, that one
/// connection is dropped and the acceptor pauses, then goes on accepting;
/// it never ends. `who` starts what it logs, as `twyx daemon`.
pub fn serve_each(
    listener: &UnixListener,
    name: &str,
    who: &str,
    serve: impl Fn(UnixStream) + Clone + Send + 'static,
) {
    accept_each(
        listener,
        who,
        ACCEPT_PAUSE,
        |stream| {
            let serve = serve.clone();
            std::thread::Builder::new()
                .name(name.to_owned())
                .spawn(move || serve(stream))
                .map(drop)
        },
        || false,
    );
}

/// The acceptor's loop, with how a connection starts and when to stop
/// given, so a test can fail a start.
fn accept_each(
    listener: &UnixListener,
    who: &str,
    pause: Duration,
    mut start: impl FnMut(UnixStream) -> std::io::Result<()>,
    done: impl Fn() -> bool,
) {
    // Only the first failure of a run of them is logged.
    let mut failing = false;
    for stream in listener.incoming() {
        let failed = match stream {
            Ok(stream) => start(stream)
                .err()
                .map(|error| format!("start a thread for a connection, so it is dropped: {error}")),
            Err(error) => Some(format!("accept a connection: {error}")),
        };
        match failed {
            Some(error) => {
                if !failing {
                    eprintln!("{who}: {error}");
                }
                failing = true;
                std::thread::sleep(pause);
            }
            None => failing = false,
        }
        if done() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used)]

    use super::*;
    use std::io::{Read, Write};

    #[test]
    fn an_acceptor_that_cannot_start_a_thread_drops_that_connection_and_goes_on() {
        let dir = std::env::temp_dir().join(format!("twyx-accept-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("a directory");
        let socket = dir.join("s.sock");
        let listener = UnixListener::bind(&socket).expect("listen");
        let acceptor = std::thread::spawn(move || {
            let mut started = 0;
            let served = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let seen = std::sync::Arc::clone(&served);
            accept_each(
                &listener,
                "test",
                Duration::from_millis(1),
                |mut stream| {
                    started += 1;
                    // The first two connections find no thread to run on.
                    if started <= 2 {
                        return Err(std::io::Error::other("no threads"));
                    }
                    seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    stream.write_all(b"served")
                },
                || served.load(std::sync::atomic::Ordering::SeqCst) == 1,
            );
            started
        });
        let mut answers = Vec::new();
        for _ in 0..3 {
            let mut stream = UnixStream::connect(&socket).expect("connect");
            let mut answer = String::new();
            stream.read_to_string(&mut answer).expect("read");
            answers.push(answer);
        }
        assert_eq!(acceptor.join().expect("the acceptor"), 3);
        assert_eq!(answers, ["", "", "served"]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
