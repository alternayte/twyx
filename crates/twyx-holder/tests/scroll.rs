//! The wheel's scrollback in a real holder: the viewport moves into history
//! without copy mode, stays on its text while output comes, and comes back
//! to the live screen when the user types, not for anything else.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::thread;
use std::time::Duration;

use support::Pane;
use twyx_protocol::holder::{ClientAct, CopyAction, ToHolder};
use twyx_protocol::input::{InputEvent, KeyCode, KeyEvent, KeyKind, Modifiers};

const COLS: u16 = 40;
const ROWS: u16 = 10;

/// A pane with two hundred numbered lines of history, then `cat`, which
/// shows what is typed into it.
fn numbered() -> Pane {
    let dir = std::env::temp_dir();
    let argv = ["sh", "-c", "seq 1 200; exec cat"]
        .map(str::to_owned)
        .to_vec();
    let pane = Pane::start(argv, &dir, COLS, ROWS);
    pane.wait_for("the numbers", || {
        pane.text().iter().any(|line| line == "200")
    });
    pane
}

fn scroll(pane: &mut Pane, lines: i32, up: u32) {
    pane.command(ToHolder::Scroll { lines });
    pane.wait_for(&format!("the viewport {up} lines up"), || {
        pane.viewport().up == up
    });
}

/// Waits a while and says whether the viewport is still `up` lines up.
fn stays(pane: &Pane, up: u32) -> bool {
    thread::sleep(Duration::from_millis(300));
    pane.viewport().up == up
}

#[test]
fn typing_brings_a_scrolled_viewport_back_and_reaches_the_program() {
    let mut pane = numbered();
    scroll(&mut pane, -50, 50);
    assert!(
        !pane.text().iter().any(|line| line == "200"),
        "the viewport shows history:\n{}",
        pane.text().join("\n")
    );
    let cursor = pane.screen().expect("a screen").cursor;
    assert!(!cursor.visible, "the live cursor is below the viewport");

    // Focus reports and key releases leave the viewport where it is.
    pane.send(InputEvent::Focus(true));
    pane.send(InputEvent::Key(KeyEvent {
        kind: KeyKind::Release,
        ..KeyEvent::press(KeyCode::Char('q'), Modifiers::empty())
    }));
    assert!(stays(&pane, 50), "only typing moves the viewport");

    // Nor does input a script sends, such as `twyx pane send`.
    pane.command(ToHolder::Scripted(InputEvent::Key(KeyEvent {
        text: Some("s".to_owned()),
        ..KeyEvent::press(KeyCode::Char('s'), Modifiers::empty())
    })));
    assert!(stays(&pane, 50), "only typing moves the viewport");

    pane.type_text("typed");
    pane.wait_for("the viewport back at the bottom", || {
        pane.viewport().up == 0
    });
    pane.wait_for("the scripted key and the typed ones in the program", || {
        pane.text().iter().any(|line| line == "styped")
    });

    scroll(&mut pane, -5, 5);
    pane.send(InputEvent::Paste("pasted".to_owned()));
    pane.wait_for("a paste bringing it back", || pane.viewport().up == 0);
    pane.wait_for("the paste in the program", || {
        pane.text().iter().any(|line| line.ends_with("pasted"))
    });
}

#[test]
fn the_wheel_down_returns_to_the_live_screen_and_stops_there() {
    let mut pane = numbered();
    scroll(&mut pane, -6, 6);
    scroll(&mut pane, 3, 3);
    scroll(&mut pane, 30, 0);
    assert!(pane.text().iter().any(|line| line == "200"));
    assert!(pane.screen().expect("a screen").cursor.visible);
    pane.command(ToHolder::Scroll { lines: 3 });
    assert!(stays(&pane, 0));
}

#[test]
fn a_daemon_that_goes_away_leaves_no_pane_scrolled_or_in_copy_mode() {
    let mut pane = numbered();
    scroll(&mut pane, -20, 20);
    pane.reattach();
    pane.wait_for("the next daemon sees the live screen", || {
        pane.viewport().up == 0 && pane.text().iter().any(|line| line == "200")
    });

    pane.command(ToHolder::Copy(CopyAction::Enter));
    for _ in 0..30 {
        pane.command(ToHolder::Copy(CopyAction::Move(
            twyx_core::keys::CopyMotion::Up,
        )));
    }
    pane.wait_for("copy mode scrolled up", || pane.viewport().up > 0);
    pane.reattach();
    pane.wait_for("copy mode closed", || pane.viewport().up == 0);
    // Out of copy mode, a key reaches the program again.
    pane.type_text("after");
    pane.wait_for("the keys in the program", || {
        pane.text().iter().any(|line| line == "after")
    });
}

/// A key as a script sends it: it reaches the program and moves no viewport.
fn scripted(pane: &mut Pane, code: KeyCode) {
    let text = match code {
        KeyCode::Char(ch) => Some(ch.to_string()),
        _ => None,
    };
    pane.command(ToHolder::Scripted(InputEvent::Key(KeyEvent {
        text,
        ..KeyEvent::press(code, Modifiers::empty())
    })));
}

#[test]
fn output_while_scrolled_leaves_the_viewport_on_its_text() {
    let mut pane = numbered();
    scroll(&mut pane, -20, 20);
    let shown = pane.text();
    // `cat` and the terminal's echo each write the line: six new lines.
    // Each line is typed once the last is written, or the echo of the next
    // line's first key can land before `cat` writes the last one.
    for round in 1..=3 {
        for ch in "more".chars() {
            scripted(&mut pane, KeyCode::Char(ch));
        }
        scripted(&mut pane, KeyCode::Enter);
        pane.wait_for("the line and its copy under the viewport", || {
            pane.viewport().up >= 20 + 2 * round
        });
    }
    assert!(stays(&pane, pane.viewport().up), "the output has settled");
    assert_eq!(pane.text(), shown, "the viewport stays on the same text");
    // At the bottom, the live screen has the new lines.
    let up = pane.viewport().up;
    scroll(&mut pane, i32::try_from(up).expect("a small scroll"), 0);
    assert!(
        pane.text().iter().filter(|line| *line == "more").count() >= 6,
        "{}",
        pane.text().join("\n")
    );
}

#[test]
fn a_pane_that_ends_while_scrolled_shows_its_live_screen_last() {
    let dir = std::env::temp_dir();
    let argv = ["sh", "-c", "seq 1 200; read line; echo ended"]
        .map(str::to_owned)
        .to_vec();
    let mut pane = Pane::start(argv, &dir, COLS, ROWS);
    pane.wait_for("the numbers", || {
        pane.text().iter().any(|line| line == "200")
    });
    scroll(&mut pane, -20, 20);
    // No hand types after the end to bring the viewport back.
    scripted(&mut pane, KeyCode::Enter);
    pane.wait_for("the final screen at the live screen", || {
        pane.viewport().up == 0 && pane.text().iter().any(|line| line == "ended")
    });
}

#[test]
fn leaving_copy_mode_goes_back_to_where_the_wheel_had_scrolled() {
    use twyx_core::keys::CopyMotion;
    let mut pane = numbered();
    scroll(&mut pane, -30, 30);
    let shown = pane.text();
    pane.command(ToHolder::Copy(CopyAction::Enter));
    pane.command(ToHolder::Copy(CopyAction::SearchDown("17".to_owned())));
    pane.wait_for("the search's count", || {
        pane.copy_status()
            .matches
            .is_some_and(|(_, total)| total > 10)
    });
    pane.command(ToHolder::Copy(CopyAction::Move(CopyMotion::Top)));
    pane.wait_for("copy mode at the top", || pane.viewport().up > 100);
    pane.command(ToHolder::Copy(CopyAction::Exit));
    pane.wait_for("the wheel's view again", || {
        pane.viewport().up == 30 && pane.text() == shown
    });
    assert_eq!(pane.copy_status(), Default::default());
    // Still scrolled, out of copy mode: typing brings it to the bottom.
    pane.type_text("x");
    pane.wait_for("the live screen", || pane.viewport().up == 0);
}

#[test]
fn a_clients_first_scroll_shows_at_once() {
    let mut pane = numbered();
    thread::sleep(Duration::from_millis(300));
    pane.command(ToHolder::From {
        client: 1,
        act: ClientAct::Scroll { lines: -30 },
    });
    pane.wait_for_within("the viewport up", Duration::from_millis(300), || {
        pane.viewport().up == 30
    });
}
