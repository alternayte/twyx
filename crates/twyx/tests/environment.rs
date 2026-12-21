//! What a pane's process sees of where it runs: twyx as its terminal, and
//! no nested client of its own daemon.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::os::unix::fs::PermissionsExt;
use std::process::Stdio;

use twyx_core::layout::Axis;
use twyx_protocol::client::{Launch, Place};

use support::{Sandbox, new_pane_at, sh};

#[test]
fn a_pane_has_twyx_as_its_terminal_not_the_one_that_started_the_daemon() {
    let mut sandbox = Sandbox::new("env");
    // The daemon as the first TUI in kitty, inside Claude Code, would start
    // it without systemd.
    sandbox.start_with(&[
        ("TERM_PROGRAM", "iTerm.app"),
        ("TERM_PROGRAM_VERSION", "3.5.0"),
        ("KITTY_WINDOW_ID", "7"),
        ("GHOSTTY_RESOURCES_DIR", "/nowhere"),
        ("CLAUDECODE", "1"),
        ("SSH_AUTH_SOCK", "/tmp/agent.sock"),
    ]);
    let mut client = sandbox.connect(120, 10);
    let pane = new_pane_at(
        &mut client,
        &sandbox.cwd(),
        sh("echo \"terminal=$TERM_PROGRAM/$TERM_PROGRAM_VERSION \
            kitty=${KITTY_WINDOW_ID-none} ghostty=${GHOSTTY_RESOURCES_DIR-none} \
            claude=${CLAUDECODE-none} agent=$SSH_AUTH_SOCK\"; exec sleep 60"),
        Place::Split(Axis::Row),
    );
    client.wait_for_text(pane, "agent=");
    let expected = format!(
        "terminal=twyx/{} kitty=none ghostty=none claude=none agent=/tmp/agent.sock",
        env!("CARGO_PKG_VERSION")
    );
    assert!(
        client.text(pane).contains(&expected),
        "the pane saw {:?}",
        client.text(pane)
    );
}

#[test]
fn twyx_in_a_pane_of_its_own_daemon_refuses_to_attach_and_its_commands_work() {
    let mut sandbox = Sandbox::new("nested");
    sandbox.start();
    let mut client = sandbox.connect(120, 12);
    let twyx = env!("CARGO_BIN_EXE_twyx");
    let pane = new_pane_at(
        &mut client,
        &sandbox.cwd(),
        sh(&format!(
            "'{twyx}' </dev/null; echo \"bare=$?\"; \
             '{twyx}' ls >/dev/null; echo \"ls=$?\"; exec sleep 60"
        )),
        Place::Split(Axis::Row),
    );
    client.wait_for_text(pane, "ls=");
    let text = client.text(pane);
    assert!(
        text.contains("twyx: this terminal is already a twyx pane"),
        "no refusal: {text:?}"
    );
    assert!(text.contains("bare=1"), "bare twyx did not fail: {text:?}");
    assert!(text.contains("ls=0"), "twyx ls failed in a pane: {text:?}");
}

#[test]
fn a_shell_pane_runs_the_configured_shell_with_the_configured_scrollback() {
    let mut sandbox = Sandbox::new("cshell");
    let bin = sandbox.root.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let shell = |name: &str, script: &str| {
        let path = bin.join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{script}\nexec sleep 60\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path.to_string_lossy().into_owned()
    };
    let first = shell(
        "firstshell",
        "i=1; while [ $i -le 3000 ]; do echo line $i; i=$((i+1)); done\n\
         echo \"first shell, SHELL=$SHELL\"",
    );
    let second = shell("secondshell", "echo \"second shell\"");
    let config = sandbox.root.join("config/twyx/config.toml");
    std::fs::create_dir_all(config.parent().unwrap()).unwrap();
    std::fs::write(
        &config,
        format!("[terminal]\nshell = \"{first}\"\nscrollback-lines = 100\n"),
    )
    .unwrap();
    sandbox.start();
    let mut client = sandbox.connect(80, 12);
    let pane = new_pane_at(
        &mut client,
        &sandbox.cwd(),
        Launch::Shell,
        Place::Split(Axis::Row),
    );
    client.wait_for_wrapped(pane, &format!("first shell, SHELL={first}"));

    // The pane keeps about a hundred lines, not three thousand.
    let output = sandbox
        .command(&["pane", "read", &pane.to_string(), "--scrollback"])
        .stdout(Stdio::piped())
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let text = String::from_utf8(output.stdout).unwrap();
    let kept = text.lines().count();
    assert!(text.contains("line 3000\n"), "{text:?}");
    assert!(!text.contains("\nline 1\n") && !text.starts_with("line 1\n"));
    assert!(kept < 1_000, "kept {kept} lines");

    // A new shell pane takes the config as it is now.
    std::fs::write(&config, format!("[terminal]\nshell = \"{second}\"\n")).unwrap();
    let other = new_pane_at(
        &mut client,
        &sandbox.cwd(),
        Launch::Shell,
        Place::Split(Axis::Row),
    );
    client.wait_for_text(other, "second shell");
}
