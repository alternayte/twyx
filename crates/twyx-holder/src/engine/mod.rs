//! The terminal engine: libghostty-vt, and the types the holder reads from it.

use std::collections::HashMap;

use twyx_protocol::grid::{CopyStatus, Cursor, Modes, Row, Viewport};

pub mod ghostty;

pub use ghostty::{Ghostty as Engine, Sight};

/// What an engine reports from the pane's output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EngineSignal {
    Title(String),
    Bell,
    /// A request to put text in the user's clipboard.
    ClipboardWrite(String),
}

/// The visible screen, as the engine currently holds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct View {
    pub cols: u16,
    pub rows: Vec<Row>,
    pub cursor: Cursor,
    pub modes: Modes,
    pub title: String,
    /// Lines of history kept above the live screen.
    pub scrollback: u32,
    /// Where the viewport is in that history.
    pub viewport: Viewport,
    /// The link targets the rows above refer to.
    pub links: Vec<(u32, String)>,
    /// What copy mode says, such as a search's match count.
    pub copy: CopyStatus,
    /// Lines that came since the viewport left the live screen and are
    /// still below it.
    pub fresh_lines: u32,
}

#[derive(Debug, Clone, Copy)]
pub struct Geometry {
    pub cols: u16,
    pub rows: u16,
    pub scrollback_lines: u32,
}

/// Starts an engine; `answerback` carries the replies the terminal sends back
/// to the pane.
pub fn create(
    geometry: Geometry,
    answerback: Box<dyn std::io::Write + Send>,
) -> anyhow::Result<Engine> {
    match Engine::new(geometry, answerback) {
        Some(engine) => Ok(engine),
        None => anyhow::bail!("libghostty-vt refused the terminal options"),
    }
}

/// An engine that starts with a pane's history above a divider, for a pane
/// that runs again. A history that cannot be read gives a plain engine.
pub fn create_after(
    geometry: Geometry,
    answerback: Box<dyn std::io::Write + Send>,
    history: &std::path::Path,
) -> anyhow::Result<Engine> {
    let Ok(Some((checkpoint, log))) = crate::history::read(history) else {
        return create(geometry, answerback);
    };
    let Some(mut engine) = Engine::restore(geometry, answerback, &checkpoint, &log) else {
        return create(geometry, Box::new(std::io::sink()));
    };
    run_again(&mut engine);
    Ok(engine)
}

/// Readies a restored engine for a new program: the old program's modes
/// ended with it, so the new one starts on the main screen with plain keys,
/// no mouse reports and a visible cursor, below a divider.
fn run_again(engine: &mut Engine) {
    engine.forget_program();
    engine.advance(DIVIDER);
}

/// The line between a pane's old history and its new run.
const DIVIDER: &[u8] = b"\r\n\x1b[2m-- ran again --\x1b[0m\r\n";

/// Interns the link targets the grid refers to, so a cell carries a number.
#[derive(Debug, Default)]
pub(crate) struct Links {
    ids: HashMap<String, u32>,
    targets: Vec<String>,
    used: Vec<bool>,
}

impl Links {
    pub(crate) fn intern(&mut self, uri: &str) -> u32 {
        if let Some(id) = self.ids.get(uri) {
            return *id;
        }
        let id = self.targets.len() as u32;
        self.targets.push(uri.to_owned());
        self.ids.insert(uri.to_owned(), id);
        id
    }

    pub(crate) fn mark(&mut self, id: u32) {
        let index = id as usize;
        if index >= self.used.len() {
            self.used.resize(index + 1, false);
        }
        self.used[index] = true;
    }

    pub(crate) fn take_used(&mut self) -> Vec<(u32, String)> {
        let used = std::mem::take(&mut self.used);
        used.iter()
            .enumerate()
            .filter(|(_, used)| **used)
            .filter_map(|(id, _)| {
                self.targets
                    .get(id)
                    .map(|target| (id as u32, target.clone()))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::Entry;
    use twyx_protocol::grid::CursorShape;

    const GEOMETRY: Geometry = Geometry {
        cols: 30,
        rows: 6,
        scrollback_lines: 100,
    };

    /// An engine restored from a checkpoint taken before `before` and a log
    /// that holds it, then readied for a new program.
    fn ran_again(before: &[u8]) -> Engine {
        let mut old = create(GEOMETRY, Box::new(std::io::sink())).expect("starts");
        old.advance(b"$ nvim\r\n");
        let checkpoint = old.encode_snapshot().expect("a checkpoint");
        let mut engine = Engine::restore(
            GEOMETRY,
            Box::new(std::io::sink()),
            &checkpoint,
            &[Entry::Output(before.to_vec())],
        )
        .expect("restores");
        run_again(&mut engine);
        engine
    }

    #[test]
    fn a_program_that_runs_again_starts_without_the_old_ones_modes() {
        let mut engine = ran_again(
            b"\x1b[?1049h\x1b[>1u\x1b[>31u\x1b[?1000h\x1b[?1003h\x1b[?1006h\x1b[?2004h\
              \x1b[?1h\x1b=\x1b[?1004h\x1b[?5h\x1b[?25l\x1b[2;3r\x1b[6 q\x1b[4h\x1b[?2026h",
        );
        assert_eq!(engine.modes(), Modes::default());
        assert!(!engine.holding());
        let view = engine.view();
        assert!(view.cursor.visible);
        assert_eq!(view.cursor.shape, CursorShape::Default);
        // The main screen came back, with the line before the old program
        // and the divider under it.
        let text: Vec<String> = view
            .rows
            .iter()
            .map(|row| row.cells.iter().map(|cell| cell.text.as_str()).collect())
            .collect();
        assert!(text.iter().any(|row| row.starts_with("$ nvim")), "{text:?}");
        assert!(text.iter().any(|row| row.contains("ran again")), "{text:?}");
    }

    #[test]
    fn the_next_full_screen_program_gets_plain_keys_after_running_again() {
        // Neovim pushed kitty flags on the alternate screen, which keeps its
        // own flag stack after the main screen comes back.
        for before in [
            &b"\x1b[?1049h\x1b[>1u"[..],
            b"\x1b[?1049h\x1b[>1u\x1b[?1049l",
        ] {
            let mut engine = ran_again(before);
            engine.advance(b"\x1b[?1049h");
            assert_eq!(engine.modes().kitty_keyboard, 0, "{before:?}");
        }
    }

    #[test]
    fn a_shell_that_ran_again_keeps_its_old_lines_above_the_divider() {
        let mut engine = ran_again(b"old-run-line\r\n$ ");
        let text: Vec<String> = engine
            .view()
            .rows
            .iter()
            .map(|row| row.cells.iter().map(|cell| cell.text.as_str()).collect())
            .collect();
        let old = text.iter().position(|row| row.starts_with("old-run-line"));
        let divider = text.iter().position(|row| row.contains("ran again"));
        assert!(
            old.is_some() && divider.is_some() && old < divider,
            "{text:?}"
        );
        assert!(text.iter().any(|row| row.starts_with("$ nvim")), "{text:?}");
    }

    #[test]
    fn output_after_running_again_scrolls_into_scrollback() {
        let mut engine = ran_again(b"\x1b[?1049h\x1b[2;3r\x1b[?6h");
        let before = engine.scrollback();
        for n in 0..20 {
            engine.advance(format!("shell {n}\r\n").as_bytes());
        }
        assert!(
            engine.scrollback() >= before + 14,
            "{}",
            engine.scrollback()
        );
        let view = engine.view();
        let last: String = view.rows[4]
            .cells
            .iter()
            .map(|cell| cell.text.as_str())
            .collect();
        assert!(last.starts_with("shell 19"), "{last:?}");
    }
}
