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
    /// The ink and paper the terminal answers OSC 10 and OSC 11 with, as
    /// `rgb:…` specs; it answers neither while `None`.
    colours: Arc<Mutex<Option<(String, String)>>>,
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
        Self::start_with_env(sandbox, flags, &[])
    }

    /// As `start_with_flags`, with these variables set for the client, or
    /// removed where the value is `None`.
    fn start_with_env(sandbox: &Sandbox, flags: Option<u8>, env: &[(&str, Option<&str>)]) -> Self {
        Self::start_coloured(sandbox, flags, env, None)
    }

    /// As `start_with_env`, answering the colour queries with this ink and
    /// paper.
    fn start_coloured(
        sandbox: &Sandbox,
        flags: Option<u8>,
        env: &[(&str, Option<&str>)],
        colours: Option<(&str, &str)>,
    ) -> Self {
        let colours = Arc::new(Mutex::new(
            colours.map(|(ink, paper)| (ink.to_owned(), paper.to_owned())),
        ));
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
        for (name, value) in env {
            match value {
                Some(value) => command.env(name, value),
                None => command.env_remove(name),
            }
        }
        let child = pair.slave.spawn_command(command).expect("start the client");
        drop(pair.slave);

        let seen = Arc::new(Mutex::new(Vec::new()));
        let mut reader = pair.master.try_clone_reader().expect("read the pty");
        let input: Arc<Mutex<Box<dyn Write + Send>>> = Arc::new(Mutex::new(
            pair.master.take_writer().expect("write the pty"),
        ));
        let writer = Arc::clone(&input);
        let sink = Arc::clone(&seen);
        let answers = Arc::clone(&colours);
        std::thread::spawn(move || {
            let mut buffer = [0_u8; 4096];
            while let Ok(count) = reader.read(&mut buffer) {
                if count == 0 {
                    break;
                }
                let bytes = &buffer[..count];
                sink.lock().unwrap().extend_from_slice(bytes);
                // The colours first: a terminal answers in order.
                if let Some((ink, paper)) = answers.lock().unwrap().clone() {
                    for (number, spec) in [(10, ink), (11, paper)] {
                        if contains(bytes, format!("\x1b]{number};?").as_bytes()) {
                            let answer = format!("\x1b]{number};{spec}\x1b\\");
                            let _ = writer.lock().unwrap().write_all(answer.as_bytes());
                        }
                    }
                }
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
            colours,
        }
    }

    /// Answers the colour queries from now on with this ink and paper.
    fn set_colours(&self, ink: &str, paper: &str) {
        *self.colours.lock().unwrap() = Some((ink.to_owned(), paper.to_owned()));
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

/// Whether the bytes draw a pane's place in its history, as `9 / 312`.
fn has_place(bytes: &[u8]) -> bool {
    bytes
        .windows(5)
        .any(|at| at[0].is_ascii_digit() && &at[1..4] == b" / " && at[4].is_ascii_digit())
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
        !has_place(after_down) && !contains(after_down, b"COPY"),
        "{:?}",
        String::from_utf8_lossy(after_down)
    );
    for _ in 0..3 {
        outer.wheel(true, 10, 10);
    }
    // Three notches of three lines, shown on the pane's frame.
    outer.wait_for_after(before, b"9 / ");
    assert!(has_place(&outer.seen()[before..]));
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
    shell_ready_with(name, |_| Vec::new())
}

/// As `shell_ready`, with the variables `env` gives for the sandbox set for
/// the client, or removed where the value is `None`.
fn shell_ready_with(
    name: &str,
    env: impl FnOnce(&Sandbox) -> Vec<(&'static str, Option<String>)>,
) -> (Sandbox, Outer) {
    shell_ready_configured(name, "", env)
}

/// As `shell_ready_with`, with `config` added to the config file.
fn shell_ready_configured(
    name: &str,
    config: &str,
    env: impl FnOnce(&Sandbox) -> Vec<(&'static str, Option<String>)>,
) -> (Sandbox, Outer) {
    shell_ready_on(name, config, env, None)
}

/// As `shell_ready_with`, on a terminal that answers the colour queries
/// with this ink and paper.
fn shell_ready_coloured(
    name: &str,
    env: impl FnOnce(&Sandbox) -> Vec<(&'static str, Option<String>)>,
    colours: Option<(&str, &str)>,
) -> (Sandbox, Outer) {
    shell_ready_on(name, "", env, colours)
}

/// As `shell_ready_with`, with both.
fn shell_ready_on(
    name: &str,
    config: &str,
    env: impl FnOnce(&Sandbox) -> Vec<(&'static str, Option<String>)>,
    colours: Option<(&str, &str)>,
) -> (Sandbox, Outer) {
    let mut sandbox = Sandbox::new(name);
    let env = env(&sandbox);
    let env: Vec<(&str, Option<&str>)> = env
        .iter()
        .map(|(name, value)| (*name, value.as_deref()))
        .collect();
    let state = sandbox.root.join("state/twyx");
    std::fs::create_dir_all(&state).expect("create the state directory");
    std::fs::write(state.join("integrations-offered"), "").expect("write the marker");
    let extra = config;
    let config = sandbox.root.join("config/twyx");
    std::fs::create_dir_all(&config).expect("create the config directory");
    std::fs::write(
        config.join("config.toml"),
        format!("[clipboard]\nnative = false\n\n{extra}"),
    )
    .expect("write the config");
    sandbox.start();
    let outer = Outer::start_coloured(&sandbox, Some(0), &env, colours);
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
fn daemon_stop_succeeds_while_a_client_starts_the_next_daemon() {
    let (sandbox, mut outer) = shell_ready("stop-attached");
    let lock = sandbox.root.join("run/twyx/twyx.lock");
    let old = std::fs::read_to_string(&lock).expect("the lock");
    let stopped = sandbox
        .command(&["daemon", "stop"])
        .output()
        .expect("run daemon stop");
    assert!(
        stopped.status.success(),
        "{}",
        String::from_utf8_lossy(&stopped.stderr)
    );

    // The client is on the new daemon, with the shell it had.
    let deadline = Instant::now() + Duration::from_secs(10);
    let new = loop {
        let now = std::fs::read_to_string(&lock).expect("the lock");
        if now != old && now.trim().parse::<u32>().is_ok() {
            break now;
        }
        assert!(Instant::now() < deadline, "the client started no daemon");
        std::thread::sleep(Duration::from_millis(20));
    };
    std::thread::sleep(Duration::from_millis(500));
    outer.send(b"echo again-$((6*7))\r");
    outer.wait_for(b"again-42");
    outer.signal(rustix::process::Signal::TERM);
    outer.wait_exit();
    let _ = std::process::Command::new("kill").arg(new.trim()).status();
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

#[test]
fn a_ctrl_click_on_a_printed_path_opens_neovim_at_its_line() {
    let (sandbox, mut outer) = shell_ready("terminal-path");
    // The file is in a directory the shell went into, not the workspace's.
    let sub = sandbox.root.join("sub/src");
    std::fs::create_dir_all(&sub).expect("create the directory");
    std::fs::write(sub.join("x.rs"), "one\ntwo\nthree\nfour\n").expect("write the file");
    let sub = std::fs::canonicalize(&sub).expect("the directory's real path");
    outer.send(
        b"cd sub; printf '\\033[H\\033[2J'; printf 'error at (%s), see %s\\n' src/x.rs:3 src/nope.rs:9\r",
    );
    outer.wait_for(b"error at (src/x.rs:3), see src/nope.rs:9");
    std::thread::sleep(Duration::from_millis(500));
    // The pane's cells start at column 1, row 2: `src/nope.rs:9` at column
    // 28, which names no file.
    let before = outer.seen().len();
    ctrl_click(&outer, 30, 2);
    outer.wait_for_after(before, b"no file src/nope.rs");
    // `src/x.rs:3` at column 11.
    ctrl_click(&outer, 14, 2);
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut editing = String::new();
    while editing != "x.rs:3" {
        assert!(
            Instant::now() < deadline,
            "Neovim never edited x.rs at line 3: {editing:?}; the terminal last got:\n{}",
            String::from_utf8_lossy(&outer.seen()[outer.seen().len().saturating_sub(1500)..])
        );
        std::thread::sleep(Duration::from_millis(100));
        // Neovim's default server lives in the runtime directory.
        let socket = std::fs::read_dir(sandbox.root.join("run"))
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path())
            .find(|path| {
                path.file_name()
                    .is_some_and(|name| name.to_string_lossy().starts_with("nvim."))
            });
        let Some(socket) = socket else {
            continue;
        };
        let output = std::process::Command::new("nvim")
            .args([
                "--server",
                &socket.to_string_lossy(),
                "--remote-expr",
                "expand('%:p') .. ':' .. line('.')",
            ])
            .output()
            .expect("ask Neovim");
        let answer = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        // Compared as real paths: on macOS the temporary directory is
        // behind a symbolic link, and Neovim names the file by its target.
        if let Some((path, line)) = answer.rsplit_once(':')
            && let Ok(path) = std::fs::canonicalize(path)
            && path.parent() == Some(sub.as_path())
            && let Some(name) = path.file_name()
        {
            editing = format!("{}:{line}", name.to_string_lossy());
        }
    }
    outer.signal(rustix::process::Signal::TERM);
    outer.wait_exit();
}

/// The client's PATH with a program in place of `open` and `xdg-open`
/// first, which writes each URL it is given to `opened` rather than start
/// a browser.
fn fake_opener(sandbox: &Sandbox) -> String {
    let bin = sandbox.root.join("bin");
    std::fs::create_dir_all(&bin).expect("create the bin directory");
    let opened = sandbox.root.join("opened");
    for name in ["open", "xdg-open"] {
        let program = bin.join(name);
        std::fs::write(
            &program,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$1\" >> '{}'\n",
                opened.display()
            ),
        )
        .expect("write the opener");
        std::fs::set_permissions(
            &program,
            std::os::unix::fs::PermissionsExt::from_mode(0o755),
        )
        .expect("make the opener runnable");
    }
    format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    )
}

/// A click with `ctrl` held at a cell of the outer terminal: in SGR mouse
/// reports, 16 is ctrl, 8 alt and 4 shift.
fn ctrl_click(outer: &Outer, col: u16, row: u16) {
    left(outer, 16, col, row, false);
    left(outer, 16, col, row, true);
}

#[test]
fn a_ctrl_click_on_a_wrapped_url_opens_all_of_it_with_the_systems_opener() {
    let (sandbox, mut outer) = shell_ready_with("terminal-url", |sandbox| {
        vec![
            ("PATH", Some(fake_opener(sandbox))),
            ("SSH_CONNECTION", None),
            ("SSH_TTY", None),
        ]
    });
    // The pane is 98 cells wide: the address goes on past the first row.
    let address = format!("https://example.com/{}", "0".repeat(130));
    outer.send(b"printf '\\033[H\\033[2J'; printf 'see https://example.com/%0130d.\\n' 0\r");
    outer.wait_for(b"0000000000000");
    std::thread::sleep(Duration::from_millis(500));
    let before = outer.seen().len();
    // On its second row; alt opens it as ctrl does.
    left(&outer, 8, 20, 3, false);
    left(&outer, 8, 20, 3, true);
    outer.wait_for_after(before, b"opened https://example.com/000");
    let opened = sandbox.root.join("opened");
    let deadline = Instant::now() + Duration::from_secs(10);
    while !opened.exists() {
        assert!(Instant::now() < deadline, "the opener never ran");
        std::thread::sleep(Duration::from_millis(20));
    }
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(
        std::fs::read_to_string(&opened).expect("read what was opened"),
        format!("{address}\n"),
        "the whole address, without the full stop after it"
    );
    outer.signal(rustix::process::Signal::TERM);
    outer.wait_exit();
}

#[test]
fn over_ssh_a_ctrl_click_on_a_url_copies_it_and_says_so() {
    let (sandbox, mut outer) = shell_ready_with("terminal-url-ssh", |sandbox| {
        vec![
            ("PATH", Some(fake_opener(sandbox))),
            (
                "SSH_CONNECTION",
                Some("10.0.0.1 50000 10.0.0.2 22".to_owned()),
            ),
        ]
    });
    outer.send(b"printf '\\033[H\\033[2J'; printf '%s\\n' 'see https://example.com/ssh.'\r");
    outer.wait_for(b"see https://example.com/ssh.");
    std::thread::sleep(Duration::from_millis(500));
    let before = outer.seen().len();
    ctrl_click(&outer, 10, 2);
    outer.wait_for_after(
        before,
        twyx_tui::clipboard::osc52("https://example.com/ssh").as_bytes(),
    );
    outer.wait_for_after(
        before,
        b"copied https://example.com/ssh: this client runs over SSH",
    );
    std::thread::sleep(Duration::from_millis(300));
    assert!(
        !sandbox.root.join("opened").exists(),
        "no opener runs over SSH"
    );
    outer.signal(rustix::process::Signal::TERM);
    outer.wait_exit();
}

#[test]
fn a_key_without_the_prefix_runs_its_command_and_a_keys_program_floats() {
    use twyx_protocol::client::Launch;
    let (sandbox, mut outer) = shell_ready_configured(
        "terminal-keys",
        concat!(
            "[keys.normal]\n",
            "\"alt-y\" = \"help\"\n",
            "\"alt-g\" = { run = \"printf 'ran %s' 42\", place = \"float\" }\n",
        ),
        |_| Vec::new(),
    );
    // alt-y, as a kitty-protocol terminal sends it: the key sheet, with the
    // keys without the prefix first.
    let before = outer.seen().len();
    outer.send(b"\x1b[121;3u");
    outer.wait_for_after(before, b"without the prefix");
    outer.wait_for_after(before, b"run printf 'ran %s' 42");
    outer.send(b"\x1b[27u");
    std::thread::sleep(Duration::from_millis(300));
    // alt-g runs the program, its words split as a shell splits them, in a
    // floating pane.
    let before = outer.seen().len();
    outer.send(b"\x1b[103;3u");
    outer.wait_for_after(before, b"ran 42");
    let argv: Vec<String> = ["printf", "ran %s", "42"].map(str::to_owned).to_vec();
    let mut client = sandbox.connect(98, 26);
    client.wait_until("a floating pane that runs the program", |client| {
        client
            .workspace
            .iter()
            .flat_map(|shown| &shown.tabs)
            .any(|tab| {
                tab.layout.floating.iter().any(|floating| {
                    floating.leaf.terminal().is_some_and(|pane| {
                        client
                            .panes
                            .get(&pane.raw())
                            .is_some_and(|info| info.launch == Launch::Command(argv.clone()))
                    })
                })
            })
    });
    outer.signal(rustix::process::Signal::TERM);
    outer.wait_exit();
}

/// The bells the client rang in `bytes`: BEL outside the OSC and DCS
/// strings it ends, such as a window title.
fn bells(bytes: &[u8]) -> usize {
    let mut count = 0;
    let mut string = false;
    for (at, byte) in bytes.iter().enumerate() {
        match byte {
            b']' | b'P' if at > 0 && bytes[at - 1] == 0x1b => string = true,
            b'\\' if at > 0 && bytes[at - 1] == 0x1b => string = false,
            0x07 if string => string = false,
            0x07 => count += 1,
            _ => {}
        }
    }
    count
}

/// A program that asks for the paper, as Neovim does for its background,
/// asks again each time it hears of a scheme switch, and shows each
/// answer.
const PAPER_READER: &str = r#"
import os, sys, tty
fd = sys.stdin.fileno()
tty.setraw(fd)
os.write(1, b"\x1b[?2031h\x1b]11;?\x07")
seen = b""
while True:
    seen += os.read(fd, 64)
    while b"\x07" in seen or b"n" in seen:
        cut = min(at for at in (seen.find(b"\x07"), seen.find(b"n")) if at >= 0)
        answer, seen = seen[:cut], seen[cut + 1:]
        if answer.startswith(b"\x1b[?997"):
            os.write(1, b"\x1b]11;?\x07")
        else:
            os.write(1, b"paper " + answer[2:] + b"|\r\n")
"#;

#[test]
fn a_switch_to_dark_reaches_the_programs_in_panes() {
    let (sandbox, mut outer) = shell_ready_coloured(
        "terminal-2031",
        |_| Vec::new(),
        Some(("rgb:2020/2020/2020", "rgb:ffff/ffff/ffff")),
    );
    assert!(
        contains(&outer.seen(), b"\x1b[?2031h"),
        "the client asks to hear of scheme switches"
    );
    let script = sandbox.root.join("paper.py");
    std::fs::write(&script, PAPER_READER).expect("write the program");
    outer.send(format!("python3 '{}'\r", script.display()).as_bytes());
    outer.wait_for(b"paper 11;rgb:ffff/ffff/ffff|");

    // The terminal switches to dark and says so.
    outer.set_colours("rgb:e0e0/e0e0/e0e0", "rgb:1010/2020/3030");
    let before = outer.seen().len();
    outer.send(b"\x1b[?997;1n");
    outer.wait_for_after(before, b"\x1b]11;?");
    outer.wait_for_after(before, b"paper 11;rgb:1010/2020/3030|");

    outer.signal(rustix::process::Signal::TERM);
    outer.wait_exit();
    outer.wait_for_after(before, b"\x1b[?1049l");
    assert!(
        contains(&outer.seen()[before..], b"\x1b[?2031l"),
        "scheme reports are off again"
    );
}

#[test]
fn a_bell_in_a_background_tab_rings_once_and_marks_the_tab() {
    let (sandbox, mut outer) = shell_ready("terminal-bell");
    let ring = sandbox.root.join("ring");
    outer.send(
        format!(
            "while [ ! -e '{}' ]; do sleep 0.05; done; printf '\\a'; sleep 0.3; printf '\\a'\r",
            ring.display()
        )
        .as_bytes(),
    );
    std::thread::sleep(Duration::from_millis(300));
    // A new tab, whose shell shows it is there.
    outer.send(b"\x07tn");
    std::thread::sleep(Duration::from_millis(300));
    outer.send(b"echo second-$((2*3))\r");
    outer.wait_for(b"second-6");
    std::thread::sleep(Duration::from_millis(300));

    let before = outer.seen().len();
    std::fs::write(&ring, "").expect("ring");
    outer.wait_for_after(before, twyx_core::theme::BELL.to_string().as_bytes());
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(
        bells(&outer.seen()[before..]),
        1,
        "two bells a moment apart ring once: {:?}",
        String::from_utf8_lossy(&outer.seen()[before..])
    );
    outer.signal(rustix::process::Signal::TERM);
    outer.wait_exit();
}

#[test]
fn what_is_typed_while_the_client_starts_reaches_the_shell() {
    // A terminal that answers nothing, so the client asks for as long as it
    // waits for answers, and a workspace with no pane yet.
    let mut sandbox = Sandbox::new("terminal-ahead");
    let state = sandbox.root.join("state/twyx");
    std::fs::create_dir_all(&state).expect("create the state directory");
    std::fs::write(state.join("integrations-offered"), "").expect("write the marker");
    sandbox.start();
    let mut outer = Outer::start_answering(&sandbox, false);
    outer.wait_for(b"\x1b[c");
    // Each key on its own, some while the client asks and some after.
    for key in b"echo early-$((6*7))-typed\r" {
        outer.send(&[*key]);
        std::thread::sleep(Duration::from_millis(60));
    }
    outer.wait_for(b"early-42-typed");
    outer.signal(rustix::process::Signal::TERM);
    outer.wait_exit();
}
