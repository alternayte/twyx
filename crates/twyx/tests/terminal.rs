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
/// terminal would.
struct Outer {
    child: Box<dyn portable_pty::Child + Send + Sync>,
    master: Option<Box<dyn portable_pty::MasterPty + Send>>,
    /// Every byte the client wrote.
    seen: Arc<Mutex<Vec<u8>>>,
}

impl Outer {
    fn start(sandbox: &Sandbox) -> Self {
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
        let mut writer = pair.master.take_writer().expect("write the pty");
        let sink = Arc::clone(&seen);
        std::thread::spawn(move || {
            let mut buffer = [0_u8; 4096];
            while let Ok(count) = reader.read(&mut buffer) {
                if count == 0 {
                    break;
                }
                let bytes = &buffer[..count];
                sink.lock().unwrap().extend_from_slice(bytes);
                if contains(bytes, b"\x1b[c") {
                    // Kitty keyboard flags 0, then the device attributes.
                    let _ = writer.write_all(b"\x1b[?0u\x1b[?62;22c");
                }
            }
        });
        Self {
            child,
            master: Some(pair.master),
            seen,
        }
    }

    fn seen(&self) -> Vec<u8> {
        self.seen.lock().unwrap().clone()
    }

    /// Waits until the client has written `needle`.
    fn wait_for(&self, needle: &[u8]) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !contains(&self.seen(), needle) {
            assert!(
                Instant::now() < deadline,
                "the client never wrote {:?}",
                String::from_utf8_lossy(needle)
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn signal(&self, signal: rustix::process::Signal) {
        let pid = self.child.process_id().expect("the client's pid");
        let pid = rustix::process::Pid::from_raw(pid as i32).expect("a pid");
        rustix::process::kill_process(pid, signal).expect("signal the client");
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

/// The bytes after the client took the screen.
fn after_start(seen: &[u8]) -> &[u8] {
    let start = seen
        .windows(5)
        .position(|window| window == b"\x1b[>1u")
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
    outer.wait_for(b"\x1b[>1u");
    (sandbox, outer)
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
