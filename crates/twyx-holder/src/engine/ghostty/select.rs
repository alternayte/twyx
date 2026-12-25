//! The mouse selection, on the engine's own selection.
//!
//! A client says where the pointer is, in cells of the viewport, and the
//! holder keeps the rest. What the press selected, a cell, a word or a
//! line, is held as two tracked points, so it stays on its text while the
//! viewport scrolls, output arrives, or the screen reflows; a drag moves
//! the other end from there. The selection is installed as the engine's,
//! so frames show it as reverse video, the engine formats its text with
//! soft wraps joined and wide characters whole. Each client has its own, in
//! its [`super::Sight`]. Copy mode has the engine's selection while it is
//! open, so the mouse selection waits outside it.

use libghostty_vt::screen::{CellWide, Screen, TrackedGridRef};
use libghostty_vt::selection::Selection;
use libghostty_vt::terminal::{Point, PointCoordinate, PointSpace};
use twyx_core::select::is_word_char;
use twyx_protocol::holder::{SelectAction, SelectUnit};

use super::Ghostty;

/// A cell of the whole screen: the column, and the row counted from the
/// oldest line of history.
type At = (u16, u32);

/// The most rows of a soft-wrapped line [`Ghostty::line_at`] reads on
/// either side of the cell's own.
const LINE_ROWS: u32 = 64;

/// One pane's mouse selection.
#[derive(Default)]
pub(super) struct MouseSelection {
    picked: Option<Picked>,
    /// A screen that still shows a selection given up while the other
    /// screen was active, as when a full-screen program started: it is
    /// cleared when that screen is active again.
    abandoned: Option<Screen>,
}

impl MouseSelection {
    /// Whether anything is selected.
    pub(super) fn any(&self) -> bool {
        self.picked.is_some()
    }
}

struct Picked {
    unit: SelectUnit,
    /// The first and last cell of what the press selected.
    from: TrackedGridRef,
    to: TrackedGridRef,
    /// The selection's first and last cell, and the text they held when
    /// it was made: output that erases or rewrites them ends it.
    top: TrackedGridRef,
    bottom: TrackedGridRef,
    ends: [String; 2],
    /// The screen the selection is on.
    screen: Screen,
}

/// Reading order.
fn key((x, y): At) -> (u32, u16) {
    (y, x)
}

impl Ghostty {
    /// Carries out one mouse selection action. Returns the selected text
    /// for a `Copy`. Does nothing in copy mode.
    pub fn mouse_select(&mut self, action: SelectAction) -> Option<String> {
        if self.copy.is_some() {
            return None;
        }
        self.mouse_settle();
        match action {
            SelectAction::Start { col, row, unit } => {
                self.mouse_clear();
                let at = self.mouse_point(col, row)?;
                let (from, to) = self.mouse_unit(at, unit);
                let track = |(x, y): At| {
                    self.term
                        .track_grid_ref(Point::Screen(PointCoordinate { x, y }))
                        .ok()
                };
                let picked = Picked {
                    unit,
                    from: track(from)?,
                    to: track(to)?,
                    top: track(from)?,
                    bottom: track(to)?,
                    ends: Default::default(),
                    screen: self.term.active_screen().ok()?,
                };
                self.selection.picked = Some(picked);
                self.mouse_show(from, to);
            }
            SelectAction::Extend { col, row, scroll } => {
                let picked = self.selection.picked.as_ref()?;
                let unit = picked.unit;
                if scroll != 0 {
                    self.scroll(scroll);
                }
                let at = self.mouse_point(col, row)?;
                let picked = self.selection.picked.as_ref()?;
                let from = picked.from.point(PointSpace::Screen).ok()??;
                let to = picked.to.point(PointSpace::Screen).ok()??;
                let (from, to) = ((from.x, from.y), (to.x, to.y));
                // From the press's unit to the unit at the pointer, which
                // ever side of it the pointer is.
                if key(at) < key(from) {
                    self.mouse_show(self.mouse_unit(at, unit).0, to);
                } else {
                    self.mouse_show(from, self.mouse_unit(at, unit).1);
                }
            }
            SelectAction::Copy => {
                self.selection.picked.as_ref()?;
                return self.selected_text();
            }
            SelectAction::Clear => {
                self.mouse_clear();
            }
        }
        None
    }

    /// The line of text at a cell of the viewport, every row a soft wrap
    /// made of it joined, at most [`LINE_ROWS`] rows either side of the
    /// cell's; and the index in chars of the character on the cell. A
    /// blank cell is a space, a wide character is itself, and the blanks
    /// at the end are left off.
    pub fn line_at(&self, col: u16, row: u16) -> Option<(String, u32)> {
        let at = self.mouse_point(col, row)?;
        let mut first = at.1;
        while first > 0 && at.1 - first < LINE_ROWS && self.mouse_wrapped(first - 1) {
            first -= 1;
        }
        let mut last = at.1;
        while last - at.1 < LINE_ROWS && self.mouse_wrapped(last) {
            last += 1;
        }
        let mut text = String::new();
        let mut count = 0u32;
        let mut index = 0;
        let mut buffer = [' '; 8];
        for y in first..=last {
            for x in 0..self.size.0 {
                let Ok(grid) = self.term.grid_ref(Point::Screen(PointCoordinate { x, y })) else {
                    continue;
                };
                let written = grid.graphemes(&mut buffer).unwrap_or(0);
                if (x, y) == at {
                    // The spacer after a wide character is that character;
                    // the one a wide character left at the end of a
                    // wrapped row is the next row's first.
                    let spacer = written == 0
                        && matches!(
                            grid.cell().and_then(|cell| cell.wide()),
                            Ok(CellWide::SpacerTail)
                        );
                    index = if spacer {
                        count.saturating_sub(1)
                    } else {
                        count
                    };
                }
                if written == 0 {
                    match grid.cell().and_then(|cell| cell.wide()) {
                        Ok(CellWide::SpacerTail | CellWide::SpacerHead) => {}
                        _ => {
                            text.push(' ');
                            count += 1;
                        }
                    }
                } else {
                    for ch in &buffer[..written.min(buffer.len())] {
                        text.push(*ch);
                        count += 1;
                    }
                }
            }
        }
        text.truncate(text.trim_end().len());
        Some((text, index))
    }

    /// Drops the mouse selection, as a key typed into the pane or copy
    /// mode opening does. Returns whether there was one.
    pub fn mouse_clear(&mut self) -> bool {
        let Some(picked) = self.selection.picked.take() else {
            return false;
        };
        if self.term.active_screen().ok() == Some(picked.screen) {
            let _ = self.term.set_selection(None);
        } else {
            self.selection.abandoned = Some(picked.screen);
        }
        true
    }

    /// Whether the pane shows a mouse selection.
    pub fn mouse_selected(&self) -> bool {
        self.selection.picked.is_some()
    }

    /// Makes the kept selection the engine's again, or drops it when its
    /// text is gone.
    pub(super) fn mouse_reshow(&mut self) {
        self.mouse_settle();
        let Some(picked) = &self.selection.picked else {
            return;
        };
        if let (Ok(Some(first)), Ok(Some(last))) = (
            picked.top.snapshot(&self.term),
            picked.bottom.snapshot(&self.term),
        ) {
            let selection = Selection::new(first, last, false);
            let _ = self.term.set_selection(Some(&selection));
        }
    }

    /// Drops a selection whose text is gone: the history's limit took it,
    /// the history or the screen was erased, or output wrote over either
    /// end. One on a screen that is no longer active is dropped too, and
    /// cleared when its screen comes back.
    pub(super) fn mouse_settle(&mut self) {
        let active = self.term.active_screen().ok();
        if self.selection.abandoned.is_some() && self.selection.abandoned == active {
            self.selection.abandoned = None;
            let _ = self.term.set_selection(None);
        }
        let Some(picked) = &self.selection.picked else {
            return;
        };
        if Some(picked.screen) != active {
            self.selection.abandoned = Some(picked.screen);
            self.selection.picked = None;
        } else if !self.mouse_kept(picked) {
            self.selection.picked = None;
            let _ = self.term.set_selection(None);
        }
    }

    /// Whether the selection's text is still where it was: its points are
    /// all in the history or on the screen, in order, and its ends hold
    /// what they held. Erasing the history moves the points it held to the
    /// first cell left, so the ends' text tells.
    fn mouse_kept(&self, picked: &Picked) -> bool {
        let at = |tracked: &TrackedGridRef| {
            tracked
                .point(PointSpace::Screen)
                .ok()
                .flatten()
                .map(|point| (point.x, point.y))
        };
        let (Some(_), Some(_), Some(top), Some(bottom)) = (
            at(&picked.from),
            at(&picked.to),
            at(&picked.top),
            at(&picked.bottom),
        ) else {
            return false;
        };
        key(top) <= key(bottom)
            && self.mouse_cell_text(top) == picked.ends[0]
            && self.mouse_cell_text(bottom) == picked.ends[1]
    }

    /// The text of one cell; empty for a blank or a wide character's
    /// spacer.
    fn mouse_cell_text(&self, (x, y): At) -> String {
        let mut text = [' '; 8];
        self.term
            .grid_ref(Point::Screen(PointCoordinate { x, y }))
            .and_then(|grid| grid.graphemes(&mut text))
            .map(|written| text[..written.min(text.len())].iter().collect())
            .unwrap_or_default()
    }

    /// A cell of the viewport, as a cell of the whole screen.
    fn mouse_point(&self, col: u16, row: u16) -> Option<At> {
        let x = col.min(self.size.0.saturating_sub(1));
        let y = u32::from(row.min(self.size.1.saturating_sub(1)));
        let grid = self
            .term
            .grid_ref(Point::Viewport(PointCoordinate { x, y }))
            .ok()?;
        let point = self
            .term
            .point_from_grid_ref(&grid, PointSpace::Screen)
            .ok()??;
        Some((point.x, point.y))
    }

    /// Makes the engine's selection run from `start` to `end`, and keeps
    /// its first cell.
    fn mouse_show(&mut self, start: At, end: At) {
        let (start, end) = if key(end) < key(start) {
            (end, start)
        } else {
            (start, end)
        };
        let point = |(x, y): At| Point::Screen(PointCoordinate { x, y });
        if let (Ok(first), Ok(last)) = (
            self.term.grid_ref(point(start)),
            self.term.grid_ref(point(end)),
        ) {
            let selection = Selection::new(first, last, false);
            let _ = self.term.set_selection(Some(&selection));
        }
        let ends = [self.mouse_cell_text(start), self.mouse_cell_text(end)];
        if let Some(picked) = self.selection.picked.as_mut() {
            let _ = picked.top.set(&mut self.term, point(start));
            let _ = picked.bottom.set(&mut self.term, point(end));
            picked.ends = ends;
        }
    }

    /// The first and last cell of the unit at a cell.
    fn mouse_unit(&self, at: At, unit: SelectUnit) -> (At, At) {
        match unit {
            SelectUnit::Cell => (at, at),
            SelectUnit::Word if self.mouse_word(at) => {
                let mut first = at;
                while let Some(before) = self.mouse_before(first)
                    && self.mouse_word(before)
                {
                    first = before;
                }
                let mut last = at;
                while let Some(after) = self.mouse_after(last)
                    && self.mouse_word(after)
                {
                    last = after;
                }
                (first, last)
            }
            SelectUnit::Word => (at, at),
            SelectUnit::Line => {
                let mut first = at.1;
                while first > 0 && self.mouse_wrapped(first - 1) {
                    first -= 1;
                }
                let mut last = at.1;
                while self.mouse_wrapped(last) {
                    last += 1;
                }
                ((0, first), (self.size.0.saturating_sub(1), last))
            }
        }
    }

    /// Whether the cell holds a word's character. The spacer after a wide
    /// character is what the character is, and the spacer a wide character
    /// left at the end of a wrapped row is what the next row starts with.
    fn mouse_word(&self, (x, y): At) -> bool {
        let Ok(grid) = self.term.grid_ref(Point::Screen(PointCoordinate { x, y })) else {
            return false;
        };
        let mut text = [' '; 8];
        match grid.graphemes(&mut text) {
            Ok(0) => match grid.cell().and_then(|cell| cell.wide()) {
                Ok(CellWide::SpacerTail) if x > 0 => self.mouse_word((x - 1, y)),
                Ok(CellWide::SpacerHead) if self.mouse_wrapped(y) => self.mouse_word((0, y + 1)),
                _ => false,
            },
            Ok(_) => is_word_char(text[0]),
            Err(_) => false,
        }
    }

    /// The cell before, across a soft wrap.
    fn mouse_before(&self, (x, y): At) -> Option<At> {
        if x > 0 {
            Some((x - 1, y))
        } else if y > 0 && self.mouse_wrapped(y - 1) {
            Some((self.size.0.saturating_sub(1), y - 1))
        } else {
            None
        }
    }

    /// The cell after, across a soft wrap.
    fn mouse_after(&self, (x, y): At) -> Option<At> {
        if x + 1 < self.size.0 {
            Some((x + 1, y))
        } else if self.mouse_wrapped(y) {
            Some((0, y + 1))
        } else {
            None
        }
    }

    /// Whether a row goes on in the next, as a line too long for it.
    fn mouse_wrapped(&self, y: u32) -> bool {
        self.term
            .grid_ref(Point::Screen(PointCoordinate { x: 0, y }))
            .and_then(|grid| grid.row())
            .and_then(|row| row.is_wrapped())
            .unwrap_or(false)
    }
}

#[cfg(test)]
mod tests {
    use twyx_protocol::grid::Attrs;
    use twyx_protocol::holder::CopyAction;

    use super::*;
    use crate::engine::Geometry;

    fn engine(cols: u16, rows: u16) -> Ghostty {
        Ghostty::new(
            Geometry {
                cols,
                rows,
                scrollback_lines: 100,
            },
            Box::new(std::io::sink()),
        )
        .expect("the engine starts")
    }

    fn start(engine: &mut Ghostty, col: u16, row: u16, unit: SelectUnit) {
        engine.mouse_select(SelectAction::Start { col, row, unit });
    }

    fn extend(engine: &mut Ghostty, col: u16, row: u16, scroll: i32) {
        engine.mouse_select(SelectAction::Extend { col, row, scroll });
    }

    fn copy(engine: &mut Ghostty) -> Option<String> {
        engine.mouse_select(SelectAction::Copy)
    }

    /// The rows of the view that show the selection.
    fn reversed(engine: &mut Ghostty) -> Vec<usize> {
        let view = engine.view();
        (0..view.rows.len())
            .filter(|row| {
                view.rows[*row]
                    .cells
                    .iter()
                    .any(|cell| cell.attrs.contains(Attrs::REVERSE))
            })
            .collect()
    }

    const URL: &str = "https://example.com/a/b/c.txt?q=1&r=2#top";

    #[test]
    fn a_soft_wrapped_line_copies_as_one_line() {
        let mut engine = engine(12, 6);
        engine.advance(format!("$ curl {URL}\r\n").as_bytes());
        // Four rows of twelve: from the first cell to the end of the text.
        start(&mut engine, 0, 0, SelectUnit::Cell);
        extend(&mut engine, 11, 3, 0);
        assert_eq!(copy(&mut engine), Some(format!("$ curl {URL}")));
        assert_eq!(reversed(&mut engine), [0, 1, 2, 3]);
    }

    #[test]
    fn a_double_click_selects_a_whole_url_across_its_wraps() {
        let mut engine = engine(12, 6);
        engine.advance(format!("$ curl {URL} done\r\n").as_bytes());
        start(&mut engine, 4, 2, SelectUnit::Word);
        assert_eq!(copy(&mut engine).as_deref(), Some(URL));
        // On the command, it is the command alone.
        start(&mut engine, 3, 0, SelectUnit::Word);
        assert_eq!(copy(&mut engine).as_deref(), Some("curl"));
        // A drag from a word extends by words.
        extend(&mut engine, 1, 4, 0);
        assert_eq!(copy(&mut engine), Some(format!("curl {URL} done")));
        // A blank selects only itself.
        start(&mut engine, 1, 0, SelectUnit::Word);
        assert_eq!(copy(&mut engine).as_deref(), Some(""));
    }

    #[test]
    fn a_double_click_selects_a_path_and_its_line_number() {
        let mut engine = engine(40, 4);
        engine.advance(b"error at (src/engine/ghostty.rs:742), see\r\n");
        start(&mut engine, 15, 0, SelectUnit::Word);
        assert_eq!(
            copy(&mut engine).as_deref(),
            Some("src/engine/ghostty.rs:742")
        );
    }

    #[test]
    fn the_line_at_a_cell_joins_its_soft_wraps() {
        let mut engine = engine(12, 10);
        engine.advance(format!("first\r\n$ curl {URL} done\r\nlast\r\n").as_bytes());
        // Fifty-three characters on rows 1 to 5, from any of them.
        let line = format!("$ curl {URL} done");
        assert_eq!(engine.line_at(3, 1), Some((line.clone(), 3)));
        assert_eq!(engine.line_at(4, 3), Some((line.clone(), 28)));
        assert_eq!(engine.line_at(1, 5), Some((line.clone(), 49)));
        // Past its end, and on a line of its own.
        assert_eq!(engine.line_at(11, 5), Some((line, 59)));
        assert_eq!(engine.line_at(2, 6), Some(("last".to_owned(), 2)));
        let at = engine
            .line_at(4, 3)
            .map(|(text, at)| twyx_core::links::find(&text, at as usize));
        assert_eq!(
            at,
            Some(Some(twyx_core::links::Target::Url(URL.to_owned())))
        );
    }

    #[test]
    fn the_line_at_a_wide_character_counts_it_once() {
        let mut engine = engine(10, 4);
        engine.advance("日本 src/a.rs:3\r\n".as_bytes());
        assert_eq!(
            engine.line_at(0, 0),
            Some(("日本 src/a.rs:3".to_owned(), 0))
        );
        // The second cell of 本 is 本.
        assert_eq!(
            engine.line_at(3, 0),
            Some(("日本 src/a.rs:3".to_owned(), 1))
        );
        assert_eq!(
            engine.line_at(5, 0),
            Some(("日本 src/a.rs:3".to_owned(), 3))
        );
    }

    #[test]
    fn a_triple_click_selects_the_whole_wrapped_line() {
        let mut engine = engine(12, 6);
        engine.advance(format!("first\r\n$ curl {URL}\r\nlast\r\n").as_bytes());
        start(&mut engine, 2, 3, SelectUnit::Line);
        assert_eq!(copy(&mut engine), Some(format!("$ curl {URL}")));
        // A drag down extends by lines.
        extend(&mut engine, 0, 5, 0);
        assert_eq!(copy(&mut engine), Some(format!("$ curl {URL}\nlast")));
    }

    #[test]
    fn wide_characters_copy_whole() {
        let mut engine = engine(10, 4);
        engine.advance("日本語のテキスト\r\n".as_bytes());
        start(&mut engine, 0, 0, SelectUnit::Cell);
        extend(&mut engine, 5, 1, 0);
        assert_eq!(copy(&mut engine).as_deref(), Some("日本語のテキスト"));
        start(&mut engine, 3, 0, SelectUnit::Word);
        assert_eq!(copy(&mut engine).as_deref(), Some("日本語のテキスト"));
    }

    #[test]
    fn a_drag_past_the_top_scrolls_into_history_and_stays_on_its_text() {
        let mut engine = engine(20, 5);
        for n in 1..=30 {
            engine.advance(format!("line {n:02}\r\n").as_bytes());
        }
        // The screen shows lines 27 to 30 over the empty last line.
        start(&mut engine, 6, 3, SelectUnit::Cell);
        extend(&mut engine, 0, 0, -10);
        assert_eq!(engine.viewport().up, 10);
        let lines: Vec<String> = (17..=30).map(|n| format!("line {n:02}")).collect();
        assert_eq!(copy(&mut engine), Some(lines.join("\n")));
        // Output does not move it off its text, nor the view.
        engine.advance(b"line 31\r\nline 32\r\n");
        assert_eq!(copy(&mut engine), Some(lines.join("\n")));
    }

    #[test]
    fn output_carries_a_selection_on_the_live_screen_with_its_text() {
        let mut engine = engine(20, 5);
        engine.advance(b"one\r\ntwo\r\nthree\r\n");
        start(&mut engine, 0, 1, SelectUnit::Line);
        assert_eq!(reversed(&mut engine), [1]);
        engine.advance(b"four\r\nfive\r\nsix\r\n");
        assert_eq!(copy(&mut engine).as_deref(), Some("two"));
        // "two" went into the history, one line up from the screen's top.
        assert_eq!(reversed(&mut engine), Vec::<usize>::new());
        engine.scroll(-2);
        assert_eq!(reversed(&mut engine), [1]);
    }

    #[test]
    fn erased_history_ends_the_selection() {
        let mut engine = engine(20, 5);
        for n in 1..=30 {
            engine.advance(format!("line {n:02}\r\n").as_bytes());
        }
        start(&mut engine, 0, 0, SelectUnit::Line);
        extend(&mut engine, 0, 0, -10);
        assert!(engine.mouse_selected());
        // `clear`, as most shells send it.
        engine.advance(b"\x1b[H\x1b[2J\x1b[3J");
        assert!(!engine.mouse_selected());
        assert_eq!(copy(&mut engine), None);
        assert_eq!(reversed(&mut engine), Vec::<usize>::new());
    }

    #[test]
    fn output_written_over_the_selection_ends_it() {
        let mut engine = engine(20, 5);
        engine.advance(b"one two\r\nthree\r\n");
        start(&mut engine, 0, 0, SelectUnit::Word);
        // Output elsewhere leaves it.
        engine.advance(b"four\r\n");
        assert_eq!(copy(&mut engine).as_deref(), Some("one"));
        // A program that redraws the line takes it.
        engine.advance(b"\x1b[1;1Hnew");
        assert!(!engine.mouse_selected());
        assert_eq!(reversed(&mut engine), Vec::<usize>::new());
    }

    #[test]
    fn copy_mode_takes_the_selection_and_drops_the_mouse_one() {
        let mut engine = engine(20, 5);
        engine.advance(b"one\r\ntwo\r\n");
        start(&mut engine, 0, 0, SelectUnit::Line);
        engine.mouse_clear();
        engine.copy(CopyAction::Enter);
        start(&mut engine, 0, 1, SelectUnit::Line);
        assert!(!engine.mouse_selected(), "copy mode has the selection");
        engine.copy(CopyAction::Exit);
        start(&mut engine, 0, 1, SelectUnit::Line);
        assert_eq!(copy(&mut engine).as_deref(), Some("two"));
    }

    #[test]
    fn a_selection_left_behind_by_a_full_screen_program_is_gone_when_it_ends() {
        let mut engine = engine(20, 5);
        engine.advance(b"one\r\ntwo\r\n");
        start(&mut engine, 0, 0, SelectUnit::Line);
        engine.advance(b"\x1b[?1049h\x1b[Hfull screen");
        assert!(!engine.mouse_selected());
        assert_eq!(copy(&mut engine), None);
        assert_eq!(reversed(&mut engine), Vec::<usize>::new());
        engine.advance(b"\x1b[?1049l");
        assert_eq!(reversed(&mut engine), Vec::<usize>::new());
    }
}
