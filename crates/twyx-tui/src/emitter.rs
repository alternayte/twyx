//! Writes the composed grid to the outer terminal.
//!
//! Every run of cells starts with an absolute cursor position, so the outer
//! terminal's width tables never decide where the next cell lands.

use std::io::Write;

use anyhow::{Context, Result};
use std::collections::HashMap;

use twyx_protocol::grid::{Attrs, Cell, Colour, Cursor, CursorShape, Underline};

/// What the outer terminal said it can do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Capabilities {
    pub synchronized_output: bool,
    pub kitty_keyboard: bool,
    pub truecolor: bool,
}

/// One whole screen for the outer terminal, as the compositor built it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grid {
    pub cols: u16,
    pub rows: u16,
    pub cells: Vec<Vec<Cell>>,
    /// Link targets by the ids the cells carry.
    pub links: HashMap<u32, String>,
    /// The cursor of the focused pane or of a text field. One that is not
    /// visible is still placed, hidden, for an input method's window.
    pub cursor: Option<Cursor>,
}

impl Grid {
    pub fn blank(cols: u16, rows: u16) -> Self {
        Self {
            cols,
            rows,
            cells: vec![vec![Cell::blank(); usize::from(cols)]; usize::from(rows)],
            links: HashMap::new(),
            cursor: None,
        }
    }

    fn link(&self, cell: &Cell) -> Option<&str> {
        cell.link
            .and_then(|id| self.links.get(&id))
            .map(String::as_str)
    }

    /// Whether a row reads the same on screen in both grids.
    fn same_row(&self, other: &Grid, row: usize) -> bool {
        match (self.cells.get(row), other.cells.get(row)) {
            (Some(a), Some(b)) => {
                a.len() == b.len()
                    && a.iter()
                        .zip(b)
                        .all(|(x, y)| x == y && self.link(x) == other.link(y))
            }
            _ => false,
        }
    }
}

pub struct Emitter<W: Write> {
    out: W,
    capabilities: Capabilities,
    /// The frame being built; it reaches the terminal in one write.
    frame: Vec<u8>,
    current: String,
    /// The grid on screen now; `None` until the first draw and after a
    /// resize, when every row is drawn again.
    shown: Option<Grid>,
    /// The cursor shape last set on the terminal, if any was.
    shape: Option<CursorShape>,
    /// Whether the terminal's own window title is saved on its title stack,
    /// to be put back on leave.
    title_saved: bool,
}

impl<W: Write> std::fmt::Debug for Emitter<W> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Emitter")
            .field("capabilities", &self.capabilities)
            .field("attributes", &self.current)
            .field("shape", &self.shape)
            .finish_non_exhaustive()
    }
}

impl<W: Write> Emitter<W> {
    pub fn new(out: W, capabilities: Capabilities) -> Self {
        Self {
            out,
            capabilities,
            frame: Vec::new(),
            current: String::new(),
            shown: None,
            shape: None,
            title_saved: false,
        }
    }

    /// The terminal changed size: the next draw starts from a clear screen.
    pub fn invalidate(&mut self) {
        self.shown = None;
    }

    /// Forgets what the terminal shows and its cursor shape, after a stop
    /// twyx may not have seen: the next draw sends both whole.
    pub fn forget_terminal(&mut self) {
        self.shown = None;
        self.shape = None;
    }

    pub fn writer(&self) -> &W {
        &self.out
    }

    pub fn caps(&self) -> Capabilities {
        self.capabilities
    }

    /// Draws the rows that differ from the grid on screen.
    ///
    /// The whole frame goes to the terminal in one write, inside a
    /// synchronized update where the terminal has them, with the cursor
    /// hidden until the frame is done; so a terminal never shows half a
    /// frame, a cleared screen or the cursor passing over the rows.
    pub fn draw(&mut self, grid: &Grid) -> Result<()> {
        let shown = self.shown.take();
        let redraw = shown
            .as_ref()
            .is_none_or(|shown| (shown.cols, shown.rows) != (grid.cols, grid.rows));
        let rows: Vec<usize> = (0..usize::from(grid.rows))
            .filter(|row| {
                redraw
                    || !shown
                        .as_ref()
                        .is_some_and(|shown| grid.same_row(shown, *row))
            })
            .collect();
        let cursor_moved = shown
            .as_ref()
            .is_none_or(|shown| shown.cursor != grid.cursor);
        if !redraw && rows.is_empty() && !cursor_moved {
            self.shown = shown;
            return Ok(());
        }

        self.frame.clear();
        if !self.title_saved {
            // The window title twyx sets goes back to the terminal's own on
            // leave. A terminal without a title stack ignores this.
            self.frame.extend_from_slice(b"\x1b[22;0t");
        }
        let sync = self.capabilities.synchronized_output;
        if sync {
            self.frame.extend_from_slice(b"\x1b[?2026h");
        }
        self.frame.extend_from_slice(b"\x1b[?25l");
        if redraw {
            // A stale screen from before a resize or a detach can hold
            // anything. Inside the synchronized update, the terminal shows
            // the new frame and never the empty screen.
            self.frame.extend_from_slice(b"\x1b[0m\x1b[H\x1b[2J");
            self.current.clear();
        }
        for row in rows {
            self.draw_row(grid, row);
        }
        let shape = self.draw_cursor(grid);
        if sync {
            self.frame.extend_from_slice(b"\x1b[?2026l");
        }
        if let Err(error) = self.write_frame() {
            // The terminal got some of the frame, or none. The next draw
            // starts again from a clear screen and sets the cursor shape
            // again; the title is saved again, as a terminal that missed the
            // save would otherwise lose an entry of its own on leave.
            self.shape = None;
            return Err(error);
        }
        // Only a frame that reached the terminal is on screen.
        self.title_saved = true;
        if shape.is_some() {
            self.shape = shape;
        }
        self.shown = Some(grid.clone());
        Ok(())
    }

    fn write_frame(&mut self) -> Result<()> {
        self.out.write_all(&self.frame).context("write the frame")?;
        self.out.flush().context("flush the frame")
    }

    fn draw_row(&mut self, grid: &Grid, row: usize) {
        let Some(cells) = grid.cells.get(row) else {
            return;
        };
        let limit = cells.len();
        let mut col = 0;
        while col < limit {
            let cell = &cells[col];
            // The second half of a wide cell is covered by the first.
            if cell.text.is_empty() {
                col += 1;
                continue;
            }

            let link = grid.link(cell);
            let mut end = col + 1;
            while end < limit
                && !breaks_after_narrow(&cells[end - 1])
                && !cells[end].text.is_empty()
                && grid.link(&cells[end]) == link
                && same_attributes(cell, &cells[end])
            {
                end += 1;
            }

            // Writing into a frame buffer cannot fail.
            let _ = write!(self.frame, "\x1b[{};{}H", row + 1, col + 1);

            if let Some(target) = link {
                let _ = write!(self.frame, "\x1b]8;;{target}\x1b\\");
            }

            let sgr = sgr(cell);
            if sgr != self.current {
                self.frame.extend_from_slice(sgr.as_bytes());
                self.current.clone_from(&sgr);
            }

            for (index, cell) in cells.iter().enumerate().take(end).skip(col) {
                // The pane decided the cell's columns: a wide one has an
                // empty spacer after it.
                let columns = if cells
                    .get(index + 1)
                    .is_some_and(|next| next.text.is_empty())
                {
                    2
                } else {
                    1
                };
                self.draw_cell(cell, columns, limit - index);
            }

            if link.is_some() {
                self.frame.extend_from_slice(b"\x1b]8;;\x1b\\");
            }
            col = end;
        }
    }

    /// Writes one cell where the cursor is: a cell the pane gave `columns`
    /// columns, with `room` columns left in the row.
    fn draw_cell(&mut self, cell: &Cell, columns: usize, room: usize) {
        let drawn = width(&cell.text);
        // A cell the terminal would draw wider than the room left has no
        // room for its second half: the terminal would wrap it to the next
        // row, and from the bottom row scroll the whole screen.
        if columns.max(drawn) > room {
            self.frame.push(b' ');
            return;
        }
        // Concealed text still takes its columns, the spacer's included,
        // which no run draws.
        if cell.attrs.contains(Attrs::HIDDEN) {
            self.frame.extend(std::iter::repeat_n(b' ', columns));
            return;
        }
        // A terminal that draws a wide cell narrower than the pane did would
        // leave the old glyph in the spacer's column: both columns are
        // erased first, without moving the cursor.
        if columns > 1 && (ends_run(cell) || drawn < columns) {
            let _ = write!(self.frame, "\x1b[{columns}X");
        }
        self.frame.extend_from_slice(cell.text.as_bytes());
    }

    /// Places the cursor where the grid has one, and shows it when it is
    /// visible; the frame started with it hidden. A hidden cursor still goes
    /// to its place, so an input method's window and a phone's keyboard
    /// follow the program that hid it. The shape is set only when it
    /// changes, so the terminal keeps the user's blink setting until a pane
    /// asks for another shape. Returns the shape set, which is the
    /// terminal's once the frame is written.
    fn draw_cursor(&mut self, grid: &Grid) -> Option<CursorShape> {
        let cursor = grid
            .cursor
            .filter(|cursor| cursor.row < grid.rows && cursor.col < grid.cols)?;
        if !cursor.visible {
            let _ = write!(self.frame, "\x1b[{};{}H", cursor.row + 1, cursor.col + 1);
            return None;
        }
        let set = (self.shape != Some(cursor.shape)).then_some(cursor.shape);
        if let Some(shape) = set {
            let _ = write!(self.frame, "\x1b[{} q", shape.decscusr());
        }
        let _ = write!(
            self.frame,
            "\x1b[{};{}H\x1b[?25h",
            cursor.row + 1,
            cursor.col + 1
        );
        set
    }

    /// Puts the terminal back the way it was found: plain attributes, the
    /// user's own cursor shown, and the window title from before twyx.
    /// The next draw starts again from a clear screen.
    pub fn leave(&mut self) -> Result<()> {
        self.frame.clear();
        self.frame.extend_from_slice(b"\x1b[0m\x1b[0 q\x1b[?25h");
        if std::mem::take(&mut self.title_saved) {
            self.frame.extend_from_slice(b"\x1b[23;0t");
        }
        self.current.clear();
        self.shown = None;
        self.shape = None;
        self.out
            .write_all(&self.frame)
            .context("restore the terminal")?;
        self.out.flush().context("flush")
    }
}

/// How many columns a grapheme takes, by the width tables the chrome uses.
pub(crate) fn width(text: &str) -> usize {
    ratatui::text::Span::raw(text).width()
}

/// Whether the outer terminal may give a cell another width than the pane
/// did: emoji sequences, flags, and anything with a variation selector or
/// combining marks, whose width tables differ between terminals. The run
/// ends after such a cell, so the next one is placed absolutely and a
/// disagreement never shifts the rest of the row. A cell the pane made
/// narrow that the terminal is likely to draw wide keeps the run going:
/// placing the next cell on its second half would erase it.
fn ends_run(cell: &Cell) -> bool {
    let text = &cell.text;
    !text.is_ascii() && (text.chars().nth(1).is_some() || text.contains('\u{FE0F}'))
}

/// Whether the cell after `cell`, which the pane made narrow, is placed
/// absolutely rather than written where the terminal's cursor stopped.
fn breaks_after_narrow(cell: &Cell) -> bool {
    ends_run(cell) && width(&cell.text) <= 1
}

fn same_attributes(a: &Cell, b: &Cell) -> bool {
    a.fg == b.fg
        && a.bg == b.bg
        && a.attrs == b.attrs
        && a.underline == b.underline
        && a.underline_colour == b.underline_colour
        && a.attrs.contains(Attrs::HIDDEN) == b.attrs.contains(Attrs::HIDDEN)
}

fn sgr(cell: &Cell) -> String {
    let mut sgr = String::from("\x1b[0");
    if cell.attrs.contains(Attrs::BOLD) {
        sgr.push_str(";1");
    }
    if cell.attrs.contains(Attrs::DIM) {
        sgr.push_str(";2");
    }
    if cell.attrs.contains(Attrs::ITALIC) {
        sgr.push_str(";3");
    }
    match cell.underline {
        Underline::None => {}
        Underline::Single => sgr.push_str(";4"),
        Underline::Double => sgr.push_str(";4:2"),
        Underline::Curly => sgr.push_str(";4:3"),
        Underline::Dotted => sgr.push_str(";4:4"),
        Underline::Dashed => sgr.push_str(";4:5"),
    }
    if cell.attrs.contains(Attrs::BLINK) {
        sgr.push_str(";5");
    }
    if cell.attrs.contains(Attrs::REVERSE) {
        sgr.push_str(";7");
    }
    if cell.attrs.contains(Attrs::STRIKE) {
        sgr.push_str(";9");
    }
    push_colour(&mut sgr, 38, cell.fg, true);
    push_colour(&mut sgr, 48, cell.bg, false);
    if let Some(colour) = cell.underline_colour {
        push_colour(&mut sgr, 58, colour, true);
    }
    sgr.push('m');
    sgr
}

fn push_colour(sgr: &mut String, base: u8, colour: Colour, is_foreground: bool) {
    match colour {
        Colour::Default => {
            if is_foreground {
                sgr.push_str(if base == 38 { ";39" } else { ";59" });
            } else {
                sgr.push_str(";49");
            }
        }
        Colour::Palette(index) => {
            sgr.push_str(&format!(";{base};5;{index}"));
        }
        Colour::Rgb { r, g, b } => {
            sgr.push_str(&format!(";{base};2;{r};{g};{b}"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grid(rows: &[&str]) -> Grid {
        let cols = rows
            .iter()
            .map(|row| row.chars().count())
            .max()
            .unwrap_or(0) as u16;
        let mut grid = Grid::blank(cols, rows.len() as u16);
        for (row, text) in rows.iter().enumerate() {
            for (col, ch) in text.chars().enumerate() {
                grid.cells[row][col].text = ch.to_string();
            }
        }
        grid.cursor = Some(Cursor {
            col: 0,
            row: 0,
            shape: CursorShape::Beam,
            visible: true,
        });
        grid
    }

    /// One row of cells, each given as its text: "" for a spacer.
    fn cells(texts: &[&str]) -> Grid {
        let mut grid = Grid::blank(texts.len() as u16, 1);
        for (col, text) in texts.iter().enumerate() {
            grid.cells[0][col].text = (*text).to_owned();
        }
        grid
    }

    fn emit(emitter: &mut Emitter<Vec<u8>>, grid: &Grid) -> String {
        let before = emitter.writer().len();
        emitter.draw(grid).expect("draw");
        String::from_utf8(emitter.writer()[before..].to_vec()).expect("utf8")
    }

    /// A terminal that records each write it gets.
    #[derive(Debug, Default)]
    struct Writes(Vec<Vec<u8>>);

    impl Write for Writes {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.push(bytes.to_vec());
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn synchronized() -> Capabilities {
        Capabilities {
            synchronized_output: true,
            ..Capabilities::default()
        }
    }

    #[test]
    fn a_draw_positions_each_run_absolutely() {
        let mut emitter = Emitter::new(Vec::new(), Capabilities::default());
        let bytes = emit(&mut emitter, &grid(&["ab", "cd"]));
        assert!(bytes.contains("\x1b[H\x1b[2J"), "{bytes:?}");
        assert!(bytes.contains("\x1b[1;1H"), "{bytes:?}");
        assert!(bytes.contains("\x1b[2;1H"), "{bytes:?}");
        assert!(bytes.ends_with("\x1b[6 q\x1b[1;1H\x1b[?25h"), "{bytes:?}");
    }

    #[test]
    fn synchronized_output_wraps_the_draw_when_the_terminal_supports_it() {
        let mut emitter = Emitter::new(Vec::new(), synchronized());
        let bytes = emit(&mut emitter, &grid(&["a"]));
        assert!(bytes.contains("\x1b[?2026h"), "{bytes:?}");
        assert!(bytes.ends_with("\x1b[?2026l"), "{bytes:?}");
    }

    #[test]
    fn a_redraw_clears_the_screen_inside_the_synchronized_update() {
        let mut emitter = Emitter::new(Vec::new(), synchronized());
        let bytes = emit(&mut emitter, &grid(&["a"]));
        // The title is saved first; the clear waits for the update to open.
        let bytes = bytes.strip_prefix("\x1b[22;0t").expect("the title saved");
        assert!(bytes.starts_with("\x1b[?2026h\x1b[?25l"), "{bytes:?}");
        assert!(
            bytes.find("\x1b[2J") > bytes.find("\x1b[?2026h"),
            "{bytes:?}"
        );
        emitter.invalidate();
        let bytes = emit(&mut emitter, &grid(&["a"]));
        assert!(
            bytes.starts_with("\x1b[?2026h\x1b[?25l\x1b[0m\x1b[H\x1b[2J"),
            "{bytes:?}"
        );
    }

    #[test]
    fn each_frame_reaches_the_terminal_in_one_write() {
        let mut emitter = Emitter::new(Writes::default(), synchronized());
        emitter.draw(&grid(&["ab", "cd", "ef"])).expect("draw");
        assert_eq!(emitter.writer().0.len(), 1);
        emitter.draw(&grid(&["ab", "cX", "eY"])).expect("draw");
        assert_eq!(emitter.writer().0.len(), 2);
        // Nothing changed: nothing written.
        emitter.draw(&grid(&["ab", "cX", "eY"])).expect("draw");
        assert_eq!(emitter.writer().0.len(), 2);
    }

    #[test]
    fn the_cursor_is_hidden_while_a_frame_draws_and_shown_after() {
        let mut emitter = Emitter::new(Vec::new(), Capabilities::default());
        emit(&mut emitter, &grid(&["ab", "cd"]));
        let bytes = emit(&mut emitter, &grid(&["ab", "cX"]));
        assert!(bytes.starts_with("\x1b[?25l\x1b[2;1H"), "{bytes:?}");
        assert!(bytes.ends_with("\x1b[1;1H\x1b[?25h"), "{bytes:?}");
        let mut hidden = grid(&["ab", "cY"]);
        hidden.cursor = None;
        let bytes = emit(&mut emitter, &hidden);
        assert!(bytes.starts_with("\x1b[?25l"), "{bytes:?}");
        assert!(!bytes.contains("\x1b[?25h"), "{bytes:?}");
    }

    #[test]
    fn a_hidden_cursor_is_parked_where_the_pane_has_it() {
        let mut emitter = Emitter::new(Vec::new(), Capabilities::default());
        emit(&mut emitter, &grid(&["ab", "cd"]));
        let mut hidden = grid(&["ab", "cd"]);
        hidden.cursor = hidden.cursor.map(|cursor| Cursor {
            col: 1,
            row: 1,
            visible: false,
            ..cursor
        });
        // Only the cursor moved: it goes there, and stays hidden.
        let bytes = emit(&mut emitter, &hidden);
        assert_eq!(bytes, "\x1b[?25l\x1b[2;2H");
        // Shown again, it shows where it is.
        let bytes = emit(&mut emitter, &grid(&["ab", "cd"]));
        assert_eq!(bytes, "\x1b[?25l\x1b[1;1H\x1b[?25h");
        // A hidden cursor sets no shape.
        let mut emitter = Emitter::new(Vec::new(), Capabilities::default());
        let bytes = emit(&mut emitter, &hidden);
        assert!(bytes.ends_with("\x1b[2;2H"), "{bytes:?}");
        assert!(
            !bytes.contains(" q") && !bytes.contains("\x1b[?25h"),
            "{bytes:?}"
        );
    }

    #[test]
    fn the_cursor_shape_is_set_only_when_it_changes() {
        let mut emitter = Emitter::new(Vec::new(), Capabilities::default());
        let mut shown = grid(&["ab"]);
        let bytes = emit(&mut emitter, &shown);
        assert!(bytes.contains("\x1b[6 q"), "{bytes:?}");
        shown.cursor = shown.cursor.map(|cursor| Cursor { col: 1, ..cursor });
        let bytes = emit(&mut emitter, &shown);
        assert!(!bytes.contains(" q"), "{bytes:?}");
        shown.cursor = shown.cursor.map(|cursor| Cursor {
            shape: CursorShape::BlinkingUnderline,
            ..cursor
        });
        assert!(emit(&mut emitter, &shown).contains("\x1b[3 q"));
        shown.cursor = shown.cursor.map(|cursor| Cursor {
            shape: CursorShape::Default,
            ..cursor
        });
        assert!(emit(&mut emitter, &shown).contains("\x1b[0 q"));
    }

    #[test]
    fn leaving_restores_the_cursor_and_the_title_once() {
        let mut emitter = Emitter::new(Vec::new(), Capabilities::default());
        emit(&mut emitter, &grid(&["a"]));
        let before = emitter.writer().len();
        emitter.leave().expect("leave");
        let bytes = String::from_utf8(emitter.writer()[before..].to_vec()).expect("utf8");
        assert_eq!(bytes, "\x1b[0m\x1b[0 q\x1b[?25h\x1b[23;0t");
        // Back again: the title is saved again and the shape set again.
        let bytes = emit(&mut emitter, &grid(&["a"]));
        assert!(bytes.starts_with("\x1b[22;0t"), "{bytes:?}");
        assert!(
            bytes.contains("\x1b[2J") && bytes.contains("\x1b[6 q"),
            "{bytes:?}"
        );
    }

    #[test]
    fn only_rows_that_changed_are_drawn_again() {
        let mut emitter = Emitter::new(Vec::new(), Capabilities::default());
        emit(&mut emitter, &grid(&["ab", "cd"]));
        let bytes = emit(&mut emitter, &grid(&["ab", "cX"]));
        // The first row drawn is the changed one, not the whole screen.
        assert!(bytes.starts_with("\x1b[?25l\x1b[2;1H"), "{bytes:?}");
        assert!(!bytes.contains("\x1b[1;1Hab"), "{bytes:?}");
        assert!(!bytes.contains("\x1b[2J"), "{bytes:?}");
        assert_eq!(emit(&mut emitter, &grid(&["ab", "cX"])), "");
    }

    #[test]
    fn a_run_never_starts_on_the_second_half_of_a_wide_cell() {
        let mut emitter = Emitter::new(Vec::new(), Capabilities::default());
        let mut grid = cells(&["a", "字", "", "b", "名", "", "c"]);
        // Another colour after the wide cell starts another run.
        grid.cells[0][3].fg = Colour::Palette(1);
        let bytes = emit(&mut emitter, &grid);
        for tail in [3, 6] {
            assert!(!bytes.contains(&format!("\x1b[1;{tail}H")), "{bytes:?}");
        }
        assert!(bytes.contains("a字\x1b[1;4H"), "{bytes:?}");
        assert!(bytes.contains("名\x1b[1;7Hc"), "{bytes:?}");
    }

    #[test]
    fn a_wide_cell_in_the_last_column_is_drawn_blank() {
        let mut emitter = Emitter::new(Vec::new(), Capabilities::default());
        let bytes = emit(&mut emitter, &cells(&["a", "字"]));
        assert!(bytes.ends_with("ma "), "{bytes:?}");
        assert!(!bytes.contains('字'), "{bytes:?}");
    }

    #[test]
    fn text_after_an_emoji_sequence_is_placed_absolutely() {
        let mut emitter = Emitter::new(Vec::new(), Capabilities::default());
        let family = "👨\u{200D}👩\u{200D}👧";
        let heart = "❤\u{FE0F}";
        let flag = "🇫🇷";
        let bytes = emit(
            &mut emitter,
            &cells(&[family, "", "x", heart, "", "y", flag, "", "z", "é", "w"]),
        );
        assert!(bytes.contains(&format!("{family}\x1b[1;3Hx")), "{bytes:?}");
        assert!(bytes.contains(&format!("{heart}\x1b[1;6Hy")), "{bytes:?}");
        assert!(bytes.contains(&format!("{flag}\x1b[1;9Hz")), "{bytes:?}");
        // A single accented letter keeps the run going.
        assert!(bytes.contains("\x1b[1;9Hzéw"), "{bytes:?}");
    }

    #[test]
    fn an_emoji_sequence_erases_both_its_columns_before_it_is_drawn() {
        let mut emitter = Emitter::new(Vec::new(), Capabilities::default());
        emit(&mut emitter, &cells(&["a", "b", "c"]));
        let heart = "\u{2764}\u{FE0F}";
        let bytes = emit(&mut emitter, &cells(&[heart, "", "c"]));
        // A terminal that draws the heart one column wide shows a blank
        // where the "b" was, not the "b".
        assert!(
            bytes.contains(&format!("\x1b[1;1H\x1b[2X{heart}")),
            "{bytes:?}"
        );
        // A plain wide letter needs no erase: every terminal draws it wide.
        let bytes = emit(&mut emitter, &cells(&["字", "", "c"]));
        assert!(!bytes.contains("\x1b[2X"), "{bytes:?}");
    }

    #[test]
    fn a_concealed_wide_cell_blanks_both_its_columns() {
        let mut emitter = Emitter::new(Vec::new(), Capabilities::default());
        emit(&mut emitter, &cells(&["a", "b", "c"]));
        let mut concealed = cells(&["字", "", "c"]);
        concealed.cells[0][0].attrs = Attrs::HIDDEN;
        concealed.cells[0][1].attrs = Attrs::HIDDEN;
        let bytes = emit(&mut emitter, &concealed);
        assert!(bytes.contains("\x1b[1;1H  \x1b[1;3H"), "{bytes:?}");
        assert!(!bytes.contains('字'), "{bytes:?}");
    }

    #[test]
    fn an_emoji_the_pane_made_narrow_is_not_cut_by_the_next_cell() {
        let mut emitter = Emitter::new(Vec::new(), Capabilities::default());
        let heart = "\u{2764}\u{FE0F}";
        let bytes = emit(&mut emitter, &cells(&["a", heart, "b", "c"]));
        // Placing "b" in the third column would land on the second half of
        // the heart a clustering terminal draws, and erase it.
        assert!(bytes.contains(&format!("a{heart}bc")), "{bytes:?}");
        assert!(!bytes.contains("\x1b[2X"), "{bytes:?}");
        // In the last column it has no room, as a wide cell would not.
        let bytes = emit(&mut emitter, &cells(&["a", "b", heart]));
        assert!(!bytes.contains(heart), "{bytes:?}");
    }

    #[test]
    fn a_cell_takes_the_columns_the_pane_gave_it() {
        let mut emitter = Emitter::new(Vec::new(), Capabilities::default());
        emit(&mut emitter, &cells(&["a", "b", "c"]));
        // A lone regional indicator is narrow to unicode-width and wide in
        // the pane: concealed, both its columns are blanked.
        let flag = "\u{1F1EB}";
        let mut concealed = cells(&[flag, "", "c"]);
        concealed.cells[0][0].attrs = Attrs::HIDDEN;
        concealed.cells[0][1].attrs = Attrs::HIDDEN;
        let bytes = emit(&mut emitter, &concealed);
        assert!(bytes.contains("\x1b[1;1H  \x1b[1;3H"), "{bytes:?}");
        // Shown, both columns are erased before it is drawn.
        let bytes = emit(&mut emitter, &cells(&[flag, "", "c"]));
        assert!(
            bytes.contains(&format!("\x1b[1;1H\x1b[2X{flag}")),
            "{bytes:?}"
        );
    }

    /// A terminal whose writes fail until it is told otherwise.
    #[derive(Debug, Default)]
    struct Flaky {
        failing: bool,
        bytes: Vec<u8>,
    }

    impl Write for Flaky {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            if self.failing {
                return Err(std::io::Error::other("the terminal went away"));
            }
            self.bytes.extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_frame_that_failed_to_write_sets_the_shape_and_title_again() {
        let mut emitter = Emitter::new(
            Flaky {
                failing: true,
                ..Flaky::default()
            },
            Capabilities::default(),
        );
        assert!(emitter.draw(&grid(&["a"])).is_err());
        emitter.out.failing = false;
        emitter.draw(&grid(&["a"])).expect("draw");
        let bytes = String::from_utf8(std::mem::take(&mut emitter.out.bytes)).expect("utf8");
        assert!(bytes.starts_with("\x1b[22;0t"), "{bytes:?}");
        assert!(
            bytes.contains("\x1b[2J") && bytes.contains("\x1b[6 q"),
            "{bytes:?}"
        );

        // A frame that changed the shape and failed: the next one sets it.
        let mut beam = grid(&["b"]);
        beam.cursor = beam.cursor.map(|cursor| Cursor {
            shape: CursorShape::BlinkingBeam,
            ..cursor
        });
        emitter.out.failing = true;
        assert!(emitter.draw(&beam).is_err());
        emitter.out.failing = false;
        emitter.draw(&beam).expect("draw");
        let bytes = String::from_utf8(std::mem::take(&mut emitter.out.bytes)).expect("utf8");
        assert!(!bytes.contains("\x1b[22;0t"), "{bytes:?}");
        assert!(bytes.contains("\x1b[5 q"), "{bytes:?}");
        emitter.leave().expect("leave");
        let bytes = String::from_utf8(std::mem::take(&mut emitter.out.bytes)).expect("utf8");
        assert!(bytes.ends_with("\x1b[23;0t"), "{bytes:?}");
    }

    #[test]
    fn leaving_before_any_frame_reached_the_terminal_pops_no_title() {
        let mut emitter = Emitter::new(
            Flaky {
                failing: true,
                ..Flaky::default()
            },
            Capabilities::default(),
        );
        assert!(emitter.draw(&grid(&["a"])).is_err());
        emitter.out.failing = false;
        emitter.leave().expect("leave");
        let bytes = String::from_utf8(emitter.out.bytes.clone()).expect("utf8");
        assert!(!bytes.contains("\x1b[23;0t"), "{bytes:?}");
    }

    #[test]
    fn attributes_and_colours_are_written_into_the_run() {
        let mut grid = grid(&["a"]);
        grid.cells[0][0].fg = Colour::Rgb { r: 1, g: 2, b: 3 };
        grid.cells[0][0].attrs = Attrs::BOLD | Attrs::ITALIC;
        grid.cells[0][0].underline = Underline::Curly;
        let mut emitter = Emitter::new(Vec::new(), Capabilities::default());
        let bytes = emit(&mut emitter, &grid);
        assert!(bytes.contains("\x1b[0;1;3;4:3;38;2;1;2;3;49m"), "{bytes:?}");
    }

    #[test]
    fn a_link_wraps_the_cells_that_share_it() {
        let mut grid = grid(&["ab"]);
        grid.cells[0][0].link = Some(1);
        grid.cells[0][1].link = Some(1);
        grid.links.insert(1, "https://example.com".to_owned());
        let mut emitter = Emitter::new(Vec::new(), Capabilities::default());
        let bytes = emit(&mut emitter, &grid);
        let open = bytes
            .find("\x1b]8;;https://example.com\x1b\\")
            .expect("opened");
        let close = bytes
            .find("ab\x1b]8;;\x1b\\")
            .expect("closed after the text");
        assert!(open < close, "{bytes:?}");
    }

    #[test]
    fn a_new_size_clears_the_screen_and_draws_every_row() {
        let mut emitter = Emitter::new(Vec::new(), Capabilities::default());
        emit(&mut emitter, &grid(&["ab", "cd"]));
        let bytes = emit(&mut emitter, &grid(&["abc"]));
        assert!(bytes.contains("\x1b[2J"), "{bytes:?}");
        assert!(bytes.contains("abc"), "{bytes:?}");
    }
}
