//! The mouse selection in a real holder: the engine's own selection, so a
//! soft-wrapped line copies as one line and a drag past the top reaches
//! into the history, and it stays on its text until the user types.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::thread;
use std::time::Duration;

use support::Pane;
use twyx_protocol::grid::Attrs;
use twyx_protocol::holder::{ClientAct, SelectAction, SelectUnit, ToHolder};
use twyx_protocol::input::{InputEvent, KeyCode, KeyEvent, Modifiers};

const URL: &str = "https://example.com/a/long/path/to/a/file.txt?q=1";

/// A pane that prints `before`, then runs `cat`.
fn pane(before: &str, cols: u16, rows: u16) -> Pane {
    let dir = std::env::temp_dir();
    let argv = vec![
        "sh".to_owned(),
        "-c".to_owned(),
        format!("{before}; exec cat"),
    ];
    Pane::start(argv, &dir, cols, rows)
}

fn select(pane: &mut Pane, action: SelectAction) {
    pane.command(ToHolder::Select { client: 7, action });
}

/// What the client that selects does otherwise.
fn act(pane: &mut Pane, act: ClientAct) {
    pane.command(ToHolder::From { client: 7, act });
}

/// Asks for the selection's text and waits for it.
fn copied(pane: &mut Pane) -> String {
    let before = pane.seen.lock().unwrap().selected.len();
    select(pane, SelectAction::Copy);
    pane.wait_for("the selection's text", || {
        pane.seen.lock().unwrap().selected.len() > before
    });
    let (client, text) = pane.seen.lock().unwrap().selected[before].clone();
    assert_eq!(client, 7, "the text is for the client that asked");
    text
}

fn reversed_rows(pane: &Pane) -> Vec<usize> {
    pane.rows()
        .iter()
        .enumerate()
        .filter(|(_, row)| {
            row.cells
                .iter()
                .any(|cell| cell.attrs.contains(Attrs::REVERSE))
        })
        .map(|(index, _)| index)
        .collect()
}

#[test]
fn a_selection_across_a_soft_wrapped_line_copies_it_as_one_line() {
    let mut pane = pane(&format!("printf '%s\\n' '{URL}'"), 20, 6);
    pane.wait_for("the wrapped address", || {
        pane.text().iter().any(|line| line.ends_with("q=1"))
    });
    assert!(
        pane.seen.lock().unwrap().selects,
        "the frames say it selects"
    );
    // Fifty characters on three rows of twenty.
    select(
        &mut pane,
        SelectAction::Start {
            col: 0,
            row: 0,
            unit: SelectUnit::Cell,
        },
    );
    select(
        &mut pane,
        SelectAction::Extend {
            col: 19,
            row: 2,
            scroll: 0,
        },
    );
    assert_eq!(copied(&mut pane), URL);
    pane.wait_for("the selection shown on its three rows", || {
        reversed_rows(&pane) == [0, 1, 2]
    });

    // A double click in the middle row takes the whole address too.
    select(
        &mut pane,
        SelectAction::Start {
            col: 5,
            row: 1,
            unit: SelectUnit::Word,
        },
    );
    assert_eq!(copied(&mut pane), URL);

    // Typing ends it, and copies nothing more.
    act(
        &mut pane,
        ClientAct::Input(InputEvent::Key(KeyEvent {
            text: Some("x".to_owned()),
            ..KeyEvent::press(KeyCode::Char('x'), Modifiers::empty())
        })),
    );
    pane.wait_for("the highlight gone", || reversed_rows(&pane).is_empty());
    select(&mut pane, SelectAction::Copy);
    thread::sleep(Duration::from_millis(300));
    assert_eq!(pane.seen.lock().unwrap().selected.len(), 2);
}

#[test]
fn the_line_at_a_cell_is_the_whole_soft_wrapped_line() {
    let mut pane = pane(&format!("printf 'see %s.\\n' '{URL}'"), 20, 6);
    pane.wait_for("the wrapped address", || {
        pane.text().iter().any(|line| line.ends_with("q=1."))
    });
    // Fifty-five characters on three rows of twenty; a click on the
    // third row, column 4, is the forty-fifth.
    pane.command(ToHolder::LineAt {
        client: 9,
        col: 4,
        row: 2,
    });
    pane.wait_for("the line", || !pane.seen.lock().unwrap().lines.is_empty());
    let (client, text, at) = pane.seen.lock().unwrap().lines[0].clone();
    assert_eq!(client, 9, "the line is for the client that asked");
    assert_eq!(text, format!("see {URL}."));
    assert_eq!(at, 44);
    assert_eq!(
        twyx_core::links::find(&text, at as usize),
        Some(twyx_core::links::Target::Url(URL.to_owned()))
    );
}

#[test]
fn a_drag_past_the_top_reaches_into_the_history() {
    let mut pane = pane("seq 1 200", 40, 10);
    pane.wait_for("the numbers", || {
        pane.text().iter().any(|line| line == "200")
    });
    // The screen shows 192 to 200 over the empty line `cat` waits on.
    select(
        &mut pane,
        SelectAction::Start {
            col: 2,
            row: 8,
            unit: SelectUnit::Cell,
        },
    );
    for _ in 0..10 {
        select(
            &mut pane,
            SelectAction::Extend {
                col: 0,
                row: 0,
                scroll: -3,
            },
        );
    }
    pane.wait_for("the viewport 30 lines up", || pane.viewport().up == 30);
    let lines: Vec<String> = (162..=200).map(|n| n.to_string()).collect();
    assert_eq!(copied(&mut pane), lines.join("\n"));
    assert_eq!(reversed_rows(&pane).len(), 10, "every row it shows");

    // Input that is not the user's own, such as `twyx pane send`, leaves
    // it; the program's output moves the live screen, not the selection.
    pane.command(ToHolder::Scripted(InputEvent::Paste("more\r".to_owned())));
    act(&mut pane, ClientAct::Scroll { lines: 100 });
    pane.wait_for("the program's echo", || {
        pane.text().iter().any(|line| line == "more")
    });
    assert_eq!(copied(&mut pane), lines.join("\n"));
}
