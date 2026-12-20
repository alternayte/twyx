//! The outer terminal's state while the client runs: raw mode, the screen
//! modes twyx turns on, and putting all of it back on every way out.
//!
//! The client leaves through [`restore`] when it ends normally, on a signal
//! that ends it, and from the panic hook. What to put back is kept here,
//! apart from the client loop, so a signal or a panic can restore the
//! terminal even when the loop cannot.

use std::fs::File;
use std::io::Write;
use std::sync::{Mutex, Once};
use std::time::Duration;

use rustix::event::{PollFd, PollFlags};
use rustix::fs::OFlags;
use rustix::io::Errno;
use rustix::termios::{OptionalActions, Termios};

/// The alternate screen, bracketed paste, mouse reporting (button, drag and
/// motion, in SGR form) and focus reports.
const SCREEN_ON: &[u8] =
    b"\x1b[?1049h\x1b[?2004h\x1b[?1000h\x1b[?1002h\x1b[?1003h\x1b[?1015h\x1b[?1006h\x1b[?1004h";

/// Every mode twyx turns on or a pane's drawing leaves behind, off again:
/// synchronized output, attributes, cursor shape and visibility, then the
/// modes of [`SCREEN_ON`] in reverse.
const SCREEN_OFF: &[u8] = b"\x1b[?2026l\x1b[0m\x1b[0 q\x1b[?25h\x1b[?1004l\x1b[?1006l\x1b[?1015l\
\x1b[?1003l\x1b[?1002l\x1b[?1000l\x1b[?2004l\x1b[?1049l";

/// Pushes kitty keyboard flags with disambiguation alone: Escape, Alt and
/// Ctrl chords arrive as `CSI u`, and Ctrl-I is not Tab. Event types are
/// not asked for; that halves the bytes per key and avoids terminals'
/// mistakes with releases.
const PUSH_KEYS: &[u8] = b"\x1b[>1u";

/// Sets the flags of [`PUSH_KEYS`] on the entry already pushed.
const SET_KEYS: &[u8] = b"\x1b[=1;1u";

/// Pops the entry [`PUSH_KEYS`] pushed.
const POP_KEYS: &[u8] = b"\x1b[<u";

/// How long a signal that ends the client gives the client loop to put the
/// terminal back itself.
const EXIT_GRACE: Duration = Duration::from_secs(1);

/// How long putting the terminal back in a hurry, after a panic or when
/// the client loop is stuck, waits for the terminal to take the bytes.
const HURRY: Duration = Duration::from_millis(200);

/// What to put back.
struct Saved {
    tty: File,
    /// The terminal's modes before raw mode.
    original: Termios,
    /// The status flags of stdin, stdout and stderr that had `O_NONBLOCK`,
    /// which the client clears.
    flags: [Option<OFlags>; 3],
    /// Whether twyx's screen modes are on.
    screen: bool,
    /// Whether twyx's kitty keyboard entry is on the terminal's stack.
    keys: bool,
}

static SAVED: Mutex<Option<Saved>> = Mutex::new(None);

/// The controlling terminal, or stdin when it is a terminal and there is no
/// controlling one.
pub fn open() -> std::io::Result<File> {
    match std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/tty")
    {
        Ok(tty) => Ok(tty),
        Err(error) => {
            let stdin = rustix::stdio::stdin();
            if !rustix::termios::isatty(stdin) {
                return Err(error);
            }
            Ok(File::from(stdin.try_clone_to_owned()?))
        }
    }
}

/// Puts the terminal in raw mode and makes stdin, stdout and stderr
/// blocking; remembers how to put both back. A program before twyx can leave
/// the terminal non-blocking, and then every write that finds the terminal
/// busy fails.
pub fn enter(tty: &File) -> std::io::Result<()> {
    let original = rustix::termios::tcgetattr(tty)?;
    let mut raw = original.clone();
    raw.make_raw();
    rustix::termios::tcsetattr(tty, OptionalActions::Now, &raw)?;
    let flags = stdio().map(|fd| {
        let flags = rustix::fs::fcntl_getfl(fd).ok()?;
        if !flags.contains(OFlags::NONBLOCK) {
            return None;
        }
        rustix::fs::fcntl_setfl(fd, flags - OFlags::NONBLOCK).ok()?;
        Some(flags)
    });
    *lock() = Some(Saved {
        tty: tty.try_clone()?,
        original,
        flags,
        screen: false,
        keys: false,
    });
    Ok(())
}

/// Turns on twyx's screen, and the kitty keyboard flags when the terminal
/// has them.
pub fn take_screen(kitty: bool) -> std::io::Result<()> {
    let mut saved = lock();
    let mut bytes = SCREEN_ON.to_vec();
    if kitty {
        bytes.extend_from_slice(PUSH_KEYS);
    }
    write_all(&bytes)?;
    if let Some(saved) = saved.as_mut() {
        saved.screen = true;
        saved.keys = kitty;
    }
    Ok(())
}

/// Puts the terminal back as it was before [`enter`]: the screen modes,
/// when `write`, then the terminal's modes and the stdio flags. Returns
/// whether there was anything to put back; a second call does nothing.
pub fn restore(write: bool) -> bool {
    let Some(saved) = lock().take() else {
        return false;
    };
    put_back(saved, write);
    true
}

/// Puts the terminal back from a panic or a stuck client: never waits on
/// the client loop, which may hold the lock, nor long on the terminal.
/// Returns whether there was anything to put back.
fn restore_in_a_hurry(write: bool) -> bool {
    let saved = match SAVED.try_lock() {
        Ok(mut saved) => saved.take(),
        Err(std::sync::TryLockError::Poisoned(saved)) => saved.into_inner().take(),
        Err(std::sync::TryLockError::WouldBlock) => None,
    };
    let Some(saved) = saved else {
        return false;
    };
    let writable = {
        let fd = rustix::stdio::stdout();
        let mut fds = [PollFd::new(&fd, PollFlags::OUT)];
        let timeout = rustix::event::Timespec::try_from(HURRY).ok();
        matches!(rustix::event::poll(&mut fds, timeout.as_ref()), Ok(1))
            && fds[0].revents().contains(PollFlags::OUT)
    };
    put_back(saved, write && writable);
    true
}

fn put_back(saved: Saved, write: bool) {
    if write {
        let _ = write_all(&screen_off(&saved));
    }
    let _ = rustix::termios::tcsetattr(&saved.tty, OptionalActions::Now, &saved.original);
    for (fd, flags) in stdio().into_iter().zip(saved.flags) {
        if let Some(flags) = flags {
            let _ = rustix::fs::fcntl_setfl(fd, flags);
        }
    }
}

fn screen_off(saved: &Saved) -> Vec<u8> {
    let mut bytes = Vec::new();
    if saved.keys {
        bytes.extend_from_slice(POP_KEYS);
    }
    if saved.screen {
        bytes.extend_from_slice(SCREEN_OFF);
    }
    bytes
}

/// Gives the terminal back for a stop: the screen modes off and the
/// terminal's own modes, as [`restore`] would, but kept for [`resume`].
pub fn suspend() {
    let mut saved = lock();
    let Some(saved) = saved.as_mut() else {
        return;
    };
    let _ = write_all(&screen_off(saved));
    saved.screen = false;
    saved.keys = false;
    let _ = rustix::termios::tcsetattr(&saved.tty, OptionalActions::Now, &saved.original);
}

/// Takes the terminal again after the process continues: raw mode, the
/// screen modes and the keyboard flags. A stop twyx did not see (SIGSTOP)
/// leaves its keyboard entry on the stack, so the flags are set on it
/// rather than pushed again.
pub fn resume(kitty: bool) -> std::io::Result<()> {
    let mut saved = lock();
    let Some(saved) = saved.as_mut() else {
        return Ok(());
    };
    let mut raw = saved.original.clone();
    raw.make_raw();
    rustix::termios::tcsetattr(&saved.tty, OptionalActions::Now, &raw)?;
    let mut bytes = SCREEN_ON.to_vec();
    if kitty {
        bytes.extend_from_slice(if saved.keys { SET_KEYS } else { PUSH_KEYS });
    }
    write_all(&bytes)?;
    saved.screen = true;
    saved.keys = kitty;
    Ok(())
}

/// Puts the terminal back before a panic's message is printed, so the
/// message lands on the normal screen in cooked mode instead of being
/// lost with the alternate screen. A client whose terminal is given back
/// cannot go on, so a panic on any thread but the main one, which unwinds
/// to its own end, ends the process.
pub fn restore_on_panic() {
    static HOOK: Once = Once::new();
    HOOK.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let restored = restore_in_a_hurry(true);
            previous(info);
            if restored && std::thread::current().name() != Some("main") {
                std::process::exit(101);
            }
        }));
    });
}

/// Whether the terminal hung up: its window closed or its connection
/// dropped. A hangup signal alone does not say so; anyone can send one.
pub fn hung_up(tty: &File) -> bool {
    let mut fds = [PollFd::new(tty, PollFlags::IN)];
    let zero = rustix::event::Timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    match rustix::event::poll(&mut fds, Some(&zero)) {
        Ok(_) => fds[0]
            .revents()
            .intersects(PollFlags::HUP | PollFlags::ERR | PollFlags::NVAL),
        Err(_) => true,
    }
}

fn lock() -> std::sync::MutexGuard<'static, Option<Saved>> {
    SAVED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn stdio() -> [std::os::fd::BorrowedFd<'static>; 3] {
    [
        rustix::stdio::stdin(),
        rustix::stdio::stdout(),
        rustix::stdio::stderr(),
    ]
}

/// Writes all of `bytes` to stdout, waiting while the terminal is busy.
fn write_all(bytes: &[u8]) -> std::io::Result<()> {
    Out.write_all(bytes)?;
    Ok(())
}

/// Stdout, unbuffered, waiting out a busy terminal instead of failing: a
/// write that would block waits for the terminal to take more, and an
/// interrupted write is tried again.
#[derive(Debug, Clone, Copy, Default)]
pub struct Out;

impl Write for Out {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let fd = rustix::stdio::stdout();
        loop {
            match rustix::io::write(fd, bytes) {
                Ok(count) => return Ok(count),
                Err(Errno::INTR) => {}
                Err(Errno::AGAIN) => {
                    let mut fds = [PollFd::new(&fd, PollFlags::OUT)];
                    match rustix::event::poll(&mut fds, None) {
                        Ok(_) | Err(Errno::INTR | Errno::AGAIN) => {}
                        Err(error) => return Err(error.into()),
                    }
                }
                Err(error) => return Err(error.into()),
            }
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// A signal for the client loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Signal {
    /// The terminal changed size.
    Resize,
    /// The client is asked to end. With `hangup` the terminal is gone and
    /// nothing is written to it.
    Exit { hangup: bool },
    /// The client is asked to stop (SIGTSTP).
    Suspend,
    /// The process continues after a stop.
    Continue,
}

/// Watches for signals on a thread of its own and hands them to `sink`.
///
/// A signal that ends the client gives the loop [`EXIT_GRACE`] to put the
/// terminal back and end; past that, this thread puts the terminal back
/// itself and ends the process.
pub fn watch_signals(
    tty: File,
    mut sink: impl FnMut(Signal) -> bool + Send + 'static,
) -> std::io::Result<()> {
    use signal_hook::consts::signal::{
        SIGCONT, SIGHUP, SIGINT, SIGQUIT, SIGTERM, SIGTSTP, SIGWINCH,
    };
    let mut signals = signal_hook::iterator::Signals::new([
        SIGWINCH, SIGTERM, SIGHUP, SIGINT, SIGQUIT, SIGTSTP, SIGCONT,
    ])?;
    std::thread::Builder::new()
        .name("twyx-signals".to_owned())
        .spawn(move || {
            for number in signals.forever() {
                let signal = match number {
                    SIGWINCH => Signal::Resize,
                    SIGTSTP => Signal::Suspend,
                    SIGCONT => Signal::Continue,
                    SIGHUP => Signal::Exit {
                        hangup: hung_up(&tty),
                    },
                    _ => Signal::Exit { hangup: false },
                };
                let delivered = sink(signal);
                if let Signal::Exit { hangup } = signal {
                    if delivered {
                        std::thread::sleep(EXIT_GRACE);
                    }
                    restore_in_a_hurry(!hangup);
                    std::process::exit(128 + number);
                }
            }
        })?;
    Ok(())
}

/// Stops this process as SIGTSTP would have, once the terminal is given
/// back; returns when the process continues.
pub fn stop_process() {
    let _ = signal_hook::low_level::raise(signal_hook::consts::signal::SIGSTOP);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_screen_off_undoes_every_mode_the_screen_on_sets() {
        let on = String::from_utf8_lossy(SCREEN_ON);
        let off = String::from_utf8_lossy(SCREEN_OFF);
        for mode in on.split("\x1b[?").filter(|mode| !mode.is_empty()) {
            let number = mode.trim_end_matches('h');
            assert!(
                off.contains(&format!("\x1b[?{number}l")),
                "mode {number} is never turned off"
            );
        }
        // The alternate screen goes last, so the rest applies to it.
        assert!(off.ends_with("\x1b[?1049l"));
    }
}
