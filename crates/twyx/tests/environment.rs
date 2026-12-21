//! What a pane's process sees of where it runs: twyx as its terminal, and
//! no nested client of its own daemon.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use twyx_core::layout::Axis;
use twyx_protocol::client::Place;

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
