//! Reading a pane's text for `twyx pane read` and `twyx pane wait`.
//!
//! The text is the engine's own, as the copy path has it: a line the pane
//! soft-wrapped reads as one line, a wide character as itself, and the
//! blanks at the end of each line and the blank lines at the end are left
//! out. With escape sequences, the engine's formatter keeps colours and
//! styles. A read never moves the viewport or the selection.

use libghostty_vt::fmt::{Format, Formatter, FormatterOptions};
use libghostty_vt::selection::Selection;
use libghostty_vt::terminal::{Point, PointCoordinate};
use twyx_core::tuning;

use super::Ghostty;

/// How many rows above the screen a read looks through for the last line
/// with text, when the screen itself is blank.
const BLANK_ROWS: u32 = 1_000;

impl Ghostty {
    /// The live screen when `lines` is `None`, else the last `lines` lines
    /// of the history and the screen, counted up from the last line with
    /// text; and whether the text kept only its end, for being longer than
    /// [`tuning::PANE_READ_BYTES`].
    pub fn read(&self, lines: Option<u32>, ansi: bool) -> (String, bool) {
        let last = self.last_row();
        let screen_top = (last + 1).saturating_sub(u32::from(self.size.1));
        let (top, bottom) = match lines {
            None => (screen_top, last),
            Some(0) => return (String::new(), false),
            Some(count) => {
                let bottom = self
                    .last_text_row(screen_top.saturating_sub(BLANK_ROWS), last)
                    .unwrap_or(last);
                (self.lines_up(bottom, count), bottom)
            }
        };
        keep_end(self.format_rows(top, bottom, ansi), tuning::PANE_READ_BYTES)
    }

    /// The first row of the `count` lines that end on row `bottom`: a row
    /// that continues a soft-wrapped line belongs to the line above.
    fn lines_up(&self, bottom: u32, count: u32) -> u32 {
        let mut row = bottom;
        let mut counted = 1;
        while row > 0 {
            if !self.continues(row) {
                if counted >= count {
                    break;
                }
                counted += 1;
            }
            row -= 1;
        }
        row
    }

    fn continues(&self, row: u32) -> bool {
        self.term
            .grid_ref(Point::Screen(PointCoordinate { x: 0, y: row }))
            .and_then(|grid| grid.row())
            .and_then(|row| row.is_wrap_continuation())
            .unwrap_or(false)
    }

    /// The last row from `bottom` up to `top` with a cell that has text.
    fn last_text_row(&self, top: u32, bottom: u32) -> Option<u32> {
        (top..=bottom).rev().find(|row| {
            (0..self.size.0).any(|x| {
                self.term
                    .grid_ref(Point::Screen(PointCoordinate { x, y: *row }))
                    .and_then(|grid| grid.cell())
                    .and_then(|cell| cell.has_text())
                    .unwrap_or(false)
            })
        })
    }

    /// The text of whole rows `top` to `bottom`, rows of the whole screen
    /// counted from the oldest line of history.
    fn format_rows(&self, top: u32, bottom: u32, ansi: bool) -> String {
        let right = self.size.0.saturating_sub(1);
        let (Ok(start), Ok(end)) = (
            self.term
                .grid_ref(Point::Screen(PointCoordinate { x: 0, y: top })),
            self.term.grid_ref(Point::Screen(PointCoordinate {
                x: right,
                y: bottom,
            })),
        ) else {
            return String::new();
        };
        let selection = Selection::new(start, end, false);
        // The terminal's formatter with none of its extras: no palette,
        // modes or cursor, only the cells and, with escapes, their styles.
        let options = FormatterOptions::new()
            .with_format(if ansi { Format::Vt } else { Format::Plain })
            .with_unwrap(true)
            .with_trim(true)
            .with_selection(&selection);
        let Ok(mut formatter) = Formatter::new(&self.term, options) else {
            return String::new();
        };
        match formatter.format_alloc(None) {
            Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
            Err(_) => String::new(),
        }
    }
}

/// The text, or for a text longer than `limit` bytes its end from the
/// first whole line that fits, and whether it was cut.
fn keep_end(text: String, limit: usize) -> (String, bool) {
    if text.len() <= limit {
        return (text, false);
    }
    let mut cut = text.len() - limit;
    while !text.is_char_boundary(cut) {
        cut += 1;
    }
    let start = text[cut..]
        .find('\n')
        .map_or(cut, |newline| cut + newline + 1);
    (text[start..].to_owned(), true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::Geometry;

    fn engine(cols: u16, rows: u16) -> Ghostty {
        Ghostty::new(
            Geometry {
                cols,
                rows,
                scrollback_lines: 1_000,
            },
            Box::new(std::io::sink()),
        )
        .expect("the engine starts")
    }

    fn lines(text: &str) -> Vec<&str> {
        text.lines().collect()
    }

    #[test]
    fn a_read_gives_the_live_screen_without_trailing_blanks() {
        let mut engine = engine(20, 4);
        for n in 1..=6 {
            engine.advance(format!("line {n}  \r\n").as_bytes());
        }
        engine.advance(b"$ ");
        let (text, truncated) = engine.read(None, false);
        assert!(!truncated);
        assert_eq!(lines(&text), ["line 4", "line 5", "line 6", "$"]);
    }

    #[test]
    fn a_read_of_lines_reaches_into_the_history_from_the_last_line_with_text() {
        let mut engine = engine(20, 6);
        for n in 1..=10 {
            engine.advance(format!("line {n}\r\n").as_bytes());
        }
        // Clearing the screen drops lines 6 to 10 and leaves five blank
        // rows under the last line, which are not lines to count.
        engine.advance(b"\x1b[2J\x1b[Hlast\r\n");
        let (text, _) = engine.read(Some(1), false);
        assert_eq!(lines(&text), ["last"]);
        let (text, _) = engine.read(Some(3), false);
        assert_eq!(lines(&text), ["line 4", "line 5", "last"]);
        let (all, _) = engine.read(Some(u32::MAX), false);
        assert_eq!(lines(&all).first(), Some(&"line 1"));
        assert_eq!(lines(&all).last(), Some(&"last"));
        assert_eq!(engine.read(Some(0), false).0, "");
    }

    #[test]
    fn a_soft_wrapped_line_reads_as_one_line_and_counts_once() {
        let mut engine = engine(10, 5);
        engine.advance(b"first\r\n");
        engine.advance(b"0123456789abcdefghij-wrapped\r\n");
        engine.advance(b"after");
        let (text, _) = engine.read(Some(2), false);
        assert_eq!(lines(&text), ["0123456789abcdefghij-wrapped", "after"]);
        let (screen, _) = engine.read(None, false);
        assert!(
            lines(&screen).contains(&"0123456789abcdefghij-wrapped"),
            "{screen:?}"
        );
    }

    #[test]
    fn an_ansi_read_keeps_colours_and_a_plain_read_drops_them() {
        let mut engine = engine(30, 4);
        engine.advance(b"\x1b[31mred\x1b[0m plain\r\n");
        let (plain, _) = engine.read(None, false);
        assert_eq!(lines(&plain), ["red plain"]);
        let (ansi, _) = engine.read(None, true);
        assert!(ansi.contains("\x1b["), "{ansi:?}");
        // Only the cells' styles: nothing that would change the palette
        // or the modes of the terminal it is printed in.
        assert!(!ansi.contains("\x1b]"), "{ansi:?}");
        assert!(!ansi.contains("\x1b[?"), "{ansi:?}");
        assert!(ansi.contains("red"), "{ansi:?}");
    }

    #[test]
    fn a_read_ignores_where_the_viewport_is_scrolled() {
        let mut engine = engine(20, 3);
        for n in 1..=20 {
            engine.advance(format!("line {n}\r\n").as_bytes());
        }
        engine.advance(b"bottom");
        assert!(engine.scroll(-10));
        let (text, _) = engine.read(None, false);
        assert_eq!(lines(&text), ["line 19", "line 20", "bottom"]);
        assert!(engine.scrolled(), "a read leaves the viewport where it is");
    }

    #[test]
    fn a_long_text_keeps_its_end_from_a_whole_line() {
        let text = "aaaa\nbbbb\ncccc\n".to_owned();
        assert_eq!(keep_end(text.clone(), 100), (text.clone(), false));
        assert_eq!(keep_end(text.clone(), 7), ("cccc\n".to_owned(), true));
        assert_eq!(keep_end("ééé".to_owned(), 3), ("é".to_owned(), true));
    }
}
