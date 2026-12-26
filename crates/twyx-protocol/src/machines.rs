//! The connections to other machines, which both clients keep: one thread
//! each, so a machine that is slow or gone holds up no other. A connection
//! is `ssh <host> twyx daemon connect`, with the user's own SSH config and
//! keys. In the background SSH never asks anything: a machine that needs a
//! password or a new host key says so, and the user signs in in a pane.

use std::collections::BTreeMap;
use std::io::Read;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use twyx_core::machine::Machine;
use twyx_core::tuning;

use crate::client::{ClientHello, FromDaemon, MACHINES_MINOR, MAJOR, MINOR, ToDaemon};
use crate::connection::{Connection, Parts, Unsupported, greet};

/// Why a machine is not there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Trouble {
    /// Out of reach, and tried again by itself.
    Offline(String),
    /// SSH needs the user: a password, a passphrase or a new host key.
    SignIn(String),
    /// No twyx on `PATH`, `~/.local/bin` or `~/.cargo/bin`.
    Missing,
    /// Its twyx is older than this client can talk to.
    TooOld,
    /// Its twyx is newer than this client can talk to.
    TooNew,
}

impl Trouble {
    /// The word on the machine's sidebar row.
    pub fn word(&self) -> &'static str {
        match self {
            Trouble::Offline(_) => "offline",
            Trouble::SignIn(_) => "sign in",
            Trouble::Missing => "no twyx",
            Trouble::TooOld => "twyx too old",
            Trouble::TooNew => "twyx too new",
        }
    }

    pub fn reason(&self) -> String {
        match self {
            Trouble::Offline(why) | Trouble::SignIn(why) => why.clone(),
            Trouble::Missing => "twyx is not installed there".to_owned(),
            Trouble::TooOld => "its twyx is too old for this one".to_owned(),
            Trouble::TooNew => "its twyx is newer; update twyx on this machine".to_owned(),
        }
    }
}

/// What a machine's thread tells the client.
#[derive(Debug)]
pub enum News {
    /// Connected, and at rest until the client attends to it. Its messages
    /// come as `Message`, not from the parts.
    Up(Box<Parts>),
    Message(Box<FromDaemon>),
    Down(Trouble),
}

/// News of one machine. News of a connection the client has dropped has an
/// older serial than the machine's link.
#[derive(Debug)]
pub struct Event {
    pub machine: String,
    pub serial: u64,
    pub news: News,
}

type Tell = Arc<dyn Fn(Event) -> bool + Send + Sync>;

/// The links to every machine in the config.
pub struct Links {
    runtime: PathBuf,
    tell: Tell,
    links: BTreeMap<String, Link>,
    serial: u64,
}

impl std::fmt::Debug for Links {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Links")
            .field("machines", &self.links.keys().collect::<Vec<_>>())
            .finish_non_exhaustive()
    }
}

struct Link {
    machine: Machine,
    serial: u64,
    /// Wakes the thread to try now; it ends when this goes.
    _wake: Sender<()>,
    process: Arc<Process>,
}

impl Drop for Link {
    fn drop(&mut self) {
        self.process.ended.store(true, Ordering::Release);
        self.process.end();
    }
}

/// The `ssh` a link runs now.
#[derive(Debug, Default)]
struct Process {
    ended: AtomicBool,
    child: Mutex<Option<Child>>,
}

impl Process {
    /// Ends the `ssh`, and says how it had ended by itself, when it had.
    fn end(&self) -> Option<i32> {
        let child = self
            .child
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        let mut child = child?;
        let code = child.try_wait().ok().flatten().and_then(|s| s.code());
        let _ = child.kill();
        let _ = child.wait();
        code
    }
}

impl Links {
    /// No links yet. `tell` hands news to the client's loop, and says
    /// whether that still runs.
    pub fn new(
        paths: &twyx_core::paths::Paths,
        tell: impl Fn(Event) -> bool + Send + Sync + 'static,
    ) -> Self {
        Self {
            runtime: paths.runtime.clone(),
            tell: Arc::new(tell),
            links: BTreeMap::new(),
            serial: 0,
        }
    }

    /// Keeps a link for each of `machines`, and for no other.
    pub fn keep(&mut self, machines: &[Machine]) {
        self.links
            .retain(|_, link| machines.contains(&link.machine));
        for machine in machines {
            if self.links.contains_key(&machine.name) {
                continue;
            }
            self.serial += 1;
            let serial = self.serial;
            let process = Arc::new(Process::default());
            let (wake, woken) = channel();
            let thread = {
                let machine = machine.clone();
                let control = control(&self.runtime, &machine.host);
                let process = Arc::clone(&process);
                let tell = Arc::clone(&self.tell);
                move || {
                    let name = machine.name.clone();
                    run(&machine.host, &control, &process, &woken, |news| {
                        tell(Event {
                            machine: name.clone(),
                            serial,
                            news,
                        })
                    });
                }
            };
            let started = std::thread::Builder::new()
                .name(format!("machine {}", machine.name))
                .spawn(thread);
            if let Err(error) = started {
                (self.tell)(Event {
                    machine: machine.name.clone(),
                    serial,
                    news: News::Down(Trouble::Offline(error.to_string())),
                });
            }
            self.links.insert(
                machine.name.clone(),
                Link {
                    machine: machine.clone(),
                    serial,
                    _wake: wake,
                    process,
                },
            );
        }
    }

    /// Whether news is from the link the client has now.
    pub fn current(&self, event: &Event) -> bool {
        self.links
            .get(&event.machine)
            .is_some_and(|link| link.serial == event.serial)
    }
}

/// Connects, hands on what comes, and connects again, until the link goes.
fn run(
    host: &str,
    control: &Path,
    process: &Process,
    woken: &Receiver<()>,
    mut say: impl FnMut(News) -> bool,
) {
    let mut pause = tuning::MACHINE_RETRY;
    loop {
        let signed_in = modified(control);
        let trouble = match dial(host, control, process) {
            Err(trouble) => trouble,
            Ok((mut parts, said)) => {
                pause = tuning::MACHINE_RETRY;
                let (_, unused) = channel();
                let incoming = std::mem::replace(&mut parts.incoming, unused);
                let outgoing = parts.outgoing.clone();
                let _ = outgoing.send(ToDaemon::Rest);
                let _ = outgoing.send(ToDaemon::WatchOverview);
                if !say(News::Up(Box::new(parts))) {
                    process.end();
                    return;
                }
                let Some(why) = hand_on(&incoming, &outgoing, &mut say) else {
                    process.end();
                    return;
                };
                Trouble::Offline(last_line(&said).unwrap_or(why))
            }
        };
        process.end();
        if process.ended.load(Ordering::Acquire) {
            return;
        }
        // A sign-in that failed is not tried again and again: that locks
        // users out of some hosts.
        let again = (!matches!(trouble, Trouble::SignIn(_))).then(|| Instant::now() + pause);
        pause = (pause * 2).min(tuning::MACHINE_RETRY_MAX);
        if !say(News::Down(trouble)) {
            return;
        }
        // The user signed in, in a pane: its connection is there to share.
        while modified(control) == signed_in && again.is_none_or(|again| Instant::now() < again) {
            match woken.recv_timeout(Duration::from_secs(1)) {
                Err(RecvTimeoutError::Timeout) => {}
                Ok(()) => break,
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    }
}

fn modified(path: &Path) -> Option<SystemTime> {
    std::fs::symlink_metadata(path).ok()?.modified().ok()
}

/// Hands on a connection's messages until it ends, and says why it did;
/// `None` when the client is gone. A machine that says nothing is asked
/// whether it is there: a network that went away closes nothing.
fn hand_on(
    incoming: &Receiver<FromDaemon>,
    outgoing: &Sender<ToDaemon>,
    say: &mut impl FnMut(News) -> bool,
) -> Option<String> {
    let mut missed = 0;
    loop {
        match incoming.recv_timeout(tuning::MACHINE_PING) {
            Ok(FromDaemon::Synced { .. }) => missed = 0,
            Ok(message) => {
                missed = 0;
                if !say(News::Message(Box::new(message))) {
                    return None;
                }
            }
            Err(RecvTimeoutError::Timeout) if missed < tuning::MACHINE_MISSED => {
                missed += 1;
                let _ = outgoing.send(ToDaemon::Sync { token: 0 });
            }
            Err(RecvTimeoutError::Timeout) => return Some("it does not answer".to_owned()),
            Err(RecvTimeoutError::Disconnected) => {
                return Some("the connection ended".to_owned());
            }
        }
    }
}

type Said = Arc<Mutex<String>>;

/// Connects to the daemon of `host` in the background.
fn dial(host: &str, control: &Path, process: &Process) -> Result<(Parts, Said), Trouble> {
    let mut ssh = ssh();
    ssh.args(["-T", "-o", "BatchMode=yes"]);
    // The connection the user signed in on, while it is there; else SSH
    // connects as the user's own config says.
    if modified(control).is_some() {
        ssh.args(["-o", "ControlMaster=no", "-o", &control_path(control)]);
    }
    let (ours, said) = start(ssh, host, Stdio::piped(), process)?;
    match welcome(ours) {
        Ok(connection) if connection.hello.minor < MACHINES_MINOR => Err(Trouble::TooOld),
        Ok(connection) => Ok((connection.split(), said)),
        Err(error) => {
            if let Some(unsupported) = error.downcast_ref::<Unsupported>() {
                return Err(version(unsupported));
            }
            Err(trouble(process, &said, &format!("{error:#}")))
        }
    }
}

fn version(unsupported: &Unsupported) -> Trouble {
    if unsupported.major > MAJOR {
        Trouble::TooNew
    } else {
        Trouble::TooOld
    }
}

/// What every connection of twyx sets: no forwards, which would take the
/// ports of the user's own connection, and no other command.
fn options() -> [String; 6] {
    [
        "-o".to_owned(),
        "ClearAllForwardings=yes".to_owned(),
        "-o".to_owned(),
        "RemoteCommand=none".to_owned(),
        "-o".to_owned(),
        format!("ConnectTimeout={}", tuning::MACHINE_CONNECT_SECONDS),
    ]
}

fn ssh() -> Command {
    let mut ssh = Command::new("ssh");
    ssh.args(options());
    ssh
}

/// Starts `ssh` to join one end of a socket to the daemon of `host`.
fn start(
    mut ssh: Command,
    host: &str,
    errors: Stdio,
    process: &Process,
) -> Result<(UnixStream, Said), Trouble> {
    let offline = |error: std::io::Error| Trouble::Offline(format!("start ssh: {error}"));
    let (ours, theirs) = UnixStream::pair().map_err(offline)?;
    let input = OwnedFd::from(theirs.try_clone().map_err(offline)?);
    ssh.args(["--", host, &remote("daemon connect")])
        .stdin(input)
        .stdout(OwnedFd::from(theirs))
        .stderr(errors)
        // A signal for the client is not for its connections.
        .process_group(0);
    let mut child = ssh.spawn().map_err(offline)?;
    // Its copies of the socket's other end go, so the end of `ssh` shows.
    drop(ssh);
    let said = Said::default();
    if let Some(mut errors) = child.stderr.take() {
        let said = Arc::clone(&said);
        std::thread::spawn(move || {
            let mut bytes = [0; 1024];
            while let Ok(read @ 1..) = errors.read(&mut bytes) {
                let mut said = said.lock().unwrap_or_else(PoisonError::into_inner);
                if said.len() < SAID_MAX {
                    said.push_str(&String::from_utf8_lossy(&bytes[..read]));
                }
            }
        });
    }
    *process.child.lock().unwrap_or_else(PoisonError::into_inner) = Some(child);
    // The link may have gone while `ssh` started.
    if process.ended.load(Ordering::Acquire) {
        process.end();
    }
    Ok((ours, said))
}

/// The most of what `ssh` says that is kept.
const SAID_MAX: usize = 8 << 10;

fn welcome(stream: UnixStream) -> anyhow::Result<Connection> {
    greet(
        stream,
        ClientHello {
            major: MAJOR,
            minor: MINOR,
            build: crate::BUILD_ID.to_owned(),
            cols: 80,
            rows: 24,
            interactive: false,
            workspace: None,
        },
        tuning::MACHINE_WELCOME,
    )
}

/// Why `ssh` gave no daemon.
fn trouble(process: &Process, said: &Said, error: &str) -> Trouble {
    // The socket closes a moment before the process ends.
    let deadline = Instant::now() + Duration::from_secs(2);
    let ended = || {
        let mut child = process.child.lock().unwrap_or_else(PoisonError::into_inner);
        child
            .as_mut()
            .is_none_or(|child| !matches!(child.try_wait(), Ok(None)))
    };
    while !ended() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    let code = process.end();
    let text = said.lock().unwrap_or_else(PoisonError::into_inner).clone();
    classify(code, &text, error)
}

fn classify(code: Option<i32>, said: &str, error: &str) -> Trouble {
    let line = plain_last_line(said);
    match code {
        Some(127) => Trouble::Missing,
        Some(2) if said.contains("subcommand") => Trouble::TooOld,
        Some(255)
            if [
                "Permission denied",
                "Host key verification failed",
                "Too many authentication failures",
                "No supported authentication methods",
            ]
            .iter()
            .any(|refusal| said.contains(refusal)) =>
        {
            Trouble::SignIn(line.unwrap_or_else(|| error.to_owned()))
        }
        _ => Trouble::Offline(line.unwrap_or_else(|| error.to_owned())),
    }
}

fn last_line(said: &Said) -> Option<String> {
    plain_last_line(&said.lock().unwrap_or_else(PoisonError::into_inner))
}

fn plain_last_line(said: &str) -> Option<String> {
    said.lines()
        .rev()
        .map(|line| twyx_core::inbox::plain(line, tuning::NOTIFY_TEXT_MAX))
        .find(|line| !line.is_empty())
}

/// A twyx command as an SSH command gives it to the remote user's shell,
/// whichever that is. An SSH command gets no login shell, so the places
/// twyx installs to come after `PATH`.
fn remote(command: &str) -> String {
    format!(
        "exec sh -c 'PATH=\"$PATH:$HOME/.local/bin:$HOME/.cargo/bin\"; export PATH; exec twyx {command}'"
    )
}

/// The socket of the connection that a pane's sign-in leaves for the
/// background to share. Its name is short: a socket's path has a limit.
fn control(runtime: &Path, host: &str) -> PathBuf {
    // FNV-1a.
    let hash = host.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    });
    runtime.join(format!("ssh-{:08x}", hash >> 32))
}

/// `ControlPath` for `ssh`, which expands `%` in it.
fn control_path(control: &Path) -> String {
    format!(
        "ControlPath=\"{}\"",
        control.to_string_lossy().replace('%', "%%")
    )
}

/// The options that leave a connection the user signed in on for the
/// background to share.
fn shared(control: &Path) -> [String; 6] {
    [
        "-o".to_owned(),
        "ControlMaster=auto".to_owned(),
        "-o".to_owned(),
        control_path(control),
        "-o".to_owned(),
        format!("ControlPersist={}", tuning::MACHINE_KEEP_SECONDS),
    ]
}

/// What a pane runs for the user to sign in on `host`.
pub fn sign_in(runtime: &Path, host: &str) -> Vec<String> {
    let mut argv = vec!["ssh".to_owned()];
    argv.extend(options());
    argv.extend(shared(&control(runtime, host)));
    argv.extend(["--".to_owned(), host.to_owned(), "true".to_owned()]);
    argv
}

/// What a host runs to install this client's twyx.
pub fn install_command() -> String {
    format!(
        "curl -fsSL https://raw.githubusercontent.com/alternayte/twyx/main/install.sh | TWYX_VERSION=v{} sh",
        env!("CARGO_PKG_VERSION")
    )
}

/// What a pane runs to install twyx on `host`.
pub fn install(runtime: &Path, host: &str) -> Vec<String> {
    let mut argv = vec!["ssh".to_owned(), "-t".to_owned()];
    argv.extend(options());
    argv.extend(shared(&control(runtime, host)));
    argv.extend(["--".to_owned(), host.to_owned(), install_command()]);
    argv
}

/// Connects to `host` once from the user's terminal, where SSH may ask for
/// a password or about a host key, and leaves that connection to share.
pub fn test(paths: &twyx_core::paths::Paths, host: &str) -> Result<(), Trouble> {
    if let Err(error) = paths.prepare_runtime() {
        return Err(Trouble::Offline(format!("{error:#}")));
    }
    let mut ssh = ssh();
    ssh.arg("-T").args(shared(&control(&paths.runtime, host)));
    let process = Process::default();
    // First by itself, so the time the user takes to sign in counts for
    // nothing; SSH says itself what is wrong.
    let mut signs_in = Command::new("ssh");
    signs_in.args(&sign_in(&paths.runtime, host)[1..]);
    match signs_in.status() {
        Ok(status) if status.success() => {}
        Ok(status) => return Err(Trouble::Offline(format!("ssh {host} ended with {status}"))),
        Err(error) => return Err(Trouble::Offline(format!("start ssh: {error}"))),
    }
    let (ours, said) = start(ssh, host, Stdio::piped(), &process)?;
    let answer = match welcome(ours) {
        Ok(connection) if connection.hello.minor < MACHINES_MINOR => Err(Trouble::TooOld),
        Ok(_) => Ok(()),
        Err(error) => match error.downcast_ref::<Unsupported>() {
            Some(unsupported) => Err(version(unsupported)),
            None => Err(trouble(&process, &said, &format!("{error:#}"))),
        },
    };
    process.end();
    answer
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_ssh_says_tells_a_missing_twyx_from_a_sign_in_and_a_lost_network() {
        assert_eq!(
            classify(Some(127), "sh: twyx: not found\n", ""),
            Trouble::Missing
        );
        assert_eq!(
            classify(Some(2), "error: unrecognized subcommand 'connect'\n", ""),
            Trouble::TooOld
        );
        assert_eq!(
            classify(
                Some(255),
                "banner\nme@h: Permission denied (publickey).\n\n",
                ""
            ),
            Trouble::SignIn("me@h: Permission denied (publickey).".to_owned())
        );
        assert_eq!(
            classify(
                Some(255),
                "ssh: connect to host h port 22: No route to host\n",
                ""
            ),
            Trouble::Offline("ssh: connect to host h port 22: No route to host".to_owned())
        );
        assert_eq!(
            classify(None, "", "no answer"),
            Trouble::Offline("no answer".to_owned())
        );
    }
}
