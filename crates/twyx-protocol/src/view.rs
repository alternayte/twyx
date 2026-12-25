//! The frame grid a client draws, and how it follows a pane's frames.

use std::collections::HashMap;

use crate::grid::{Cell, CopyStatus, Cursor, CursorShape, Frame, Modes, Snapshot, Viewport};
use crate::position::Position;

/// What a client knows about the pane's screen.
/// Text being selected in one pane, in the pane's own cells.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Selection {
    pub pane: u64,
    pub anchor: (u16, u16),
    pub head: (u16, u16),
}

impl Selection {
    /// The first and last cell, in reading order.
    pub fn span(&self) -> ((u16, u16), (u16, u16)) {
        let key = |(col, row): (u16, u16)| (row, col);
        if key(self.anchor) <= key(self.head) {
            (self.anchor, self.head)
        } else {
            (self.head, self.anchor)
        }
    }

    pub fn contains(&self, col: u16, row: u16) -> bool {
        let (start, end) = self.span();
        (row, col) >= (start.1, start.0) && (row, col) <= (end.1, end.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct View {
    pub cols: u16,
    pub rows: u16,
    pub cells: Vec<Vec<Cell>>,
    pub cursor: Cursor,
    pub modes: Modes,
    pub title: String,
    /// Lines of history kept above the live screen.
    pub scrollback: u32,
    /// Where the viewport is in that history.
    pub viewport: Viewport,
    /// What copy mode in the pane says, such as a search's match count.
    pub copy: CopyStatus,
    /// Whether the pane's holder keeps the mouse selection: see
    /// [`crate::grid::Frame::selects`].
    pub selects: bool,
    /// Lines that came since the viewport left the live screen and are
    /// still below it.
    pub fresh_lines: u32,
    links: HashMap<u32, String>,
    /// Rows whose cells changed since the last draw.
    dirty: Vec<bool>,
    /// The screen was replaced wholesale.
    fresh: bool,
}

impl View {
    /// The text a selection covers, a line per row, without the blanks at
    /// the end of each line: only what the client can tell from its cells,
    /// so a soft-wrapped line copies as several. For a pane whose holder
    /// keeps no selection ([`View::selects`] is false); one that does
    /// gives the engine's own text.
    pub fn selected_text(&self, selection: &Selection) -> String {
        let ((start_col, start_row), (end_col, end_row)) = selection.span();
        let mut lines = Vec::new();
        for row in start_row..=end_row {
            let Some(cells) = self.cells.get(usize::from(row)) else {
                break;
            };
            let from = if row == start_row { start_col } else { 0 };
            let to = if row == end_row {
                end_col
            } else {
                self.cols.saturating_sub(1)
            };
            let line: String = cells
                .iter()
                .skip(usize::from(from))
                .take(usize::from(to.saturating_sub(from)) + 1)
                .map(|cell| cell.text.as_str())
                .collect();
            lines.push(line.trim_end().to_owned());
        }
        lines.join("\n")
    }

    pub fn new(cols: u16, rows: u16) -> Self {
        Self {
            cols,
            rows,
            cells: blank_rows(cols, rows),
            cursor: Cursor {
                col: 0,
                row: 0,
                shape: CursorShape::Block,
                visible: false,
            },
            modes: Modes::default(),
            title: String::new(),
            scrollback: 0,
            viewport: Viewport::default(),
            copy: CopyStatus::default(),
            selects: false,
            fresh_lines: 0,
            links: HashMap::new(),
            dirty: vec![true; rows as usize],
            fresh: true,
        }
    }

    pub fn apply_snapshot(&mut self, snapshot: Snapshot) {
        self.cols = snapshot.screen.cols;
        self.rows = snapshot.screen.rows;
        self.cells = snapshot.rows.into_iter().map(|row| row.cells).collect();
        self.normalise();
        self.cursor = snapshot.screen.cursor;
        self.modes = snapshot.screen.modes;
        self.title = snapshot.screen.title;
        self.scrollback = snapshot.scrollback;
        self.viewport = snapshot.viewport;
        self.copy = snapshot.copy;
        self.selects = snapshot.selects;
        self.fresh_lines = snapshot.fresh_lines;
        // A snapshot names every link its cells carry, and the frames after
        // it name any link they bring again: the links of the old screen
        // would only pile up.
        self.links = snapshot.links.into_iter().collect();
        self.dirty = vec![true; self.rows as usize];
        self.fresh = true;
    }

    pub fn apply_frame(&mut self, frame: Frame) {
        if frame.screen.cols != self.cols || frame.screen.rows != self.rows {
            self.cols = frame.screen.cols;
            self.rows = frame.screen.rows;
            self.cells = blank_rows(self.cols, self.rows);
            self.dirty = vec![true; self.rows as usize];
            // Whatever the old size covered outside the new one is stale.
            self.fresh = true;
        }
        for (id, uri) in frame.links {
            self.links.insert(id, uri);
        }
        for update in frame.changed {
            let row = update.row as usize;
            if row < self.cells.len() {
                self.cells[row] = update.cells;
                self.dirty[row] = true;
            }
        }
        self.normalise();
        self.cursor = frame.screen.cursor;
        self.modes = frame.screen.modes;
        self.title = frame.screen.title;
        self.scrollback = frame.scrollback;
        self.viewport = frame.viewport;
        self.copy = frame.copy;
        self.selects = frame.selects;
        self.fresh_lines = frame.fresh_lines;
    }

    /// How far back the view is, for the pane's frame; `None` at the live
    /// screen.
    pub fn position(&self) -> Option<Position> {
        (self.viewport.up > 0).then_some(Position {
            back: self.viewport.up,
            kept: self.scrollback,
            new: self.fresh_lines,
            rows: self.rows,
        })
    }

    /// Link target of a cell, if it has one.
    pub fn link(&self, cell: &Cell) -> Option<&str> {
        cell.link
            .and_then(|id| self.links.get(&id))
            .map(String::as_str)
    }

    /// Takes the rows that changed since the last draw.
    pub fn take_dirty(&mut self) -> (bool, Vec<usize>) {
        let fresh = std::mem::replace(&mut self.fresh, false);
        let dirty: Vec<usize> = self
            .dirty
            .iter()
            .enumerate()
            .filter(|(_, dirty)| **dirty)
            .map(|(row, _)| row)
            .collect();
        self.dirty.iter_mut().for_each(|dirty| *dirty = false);
        (fresh, dirty)
    }

    /// The text of a row the client shows, without the blanks at its end,
    /// and the index in chars of the character on a column of it: what a
    /// modifier-click reads when the pane's holder cannot give the whole
    /// line (before holder protocol minor 8), so a soft-wrapped URL is
    /// only its row's part.
    pub fn line_at(&self, col: u16, row: u16) -> Option<(String, usize)> {
        let cells = self.cells.get(usize::from(row))?;
        let mut text = String::new();
        let mut at = None;
        for (index, cell) in cells.iter().enumerate() {
            if index == usize::from(col) {
                // The spacer after a wide character is that character.
                let count = text.chars().count();
                at = Some(if cell.text.is_empty() {
                    count.saturating_sub(1)
                } else {
                    count
                });
            }
            text.push_str(&cell.text);
        }
        Some((text.trim_end().to_owned(), at?))
    }

    /// The cell at a grid position.
    pub fn cell(&self, col: u16, row: u16) -> Option<&Cell> {
        self.cells
            .get(row as usize)
            .and_then(|cells| cells.get(col as usize))
    }

    /// How many rows and columns the view holds.
    pub fn size(&self) -> (u16, u16) {
        (self.cols, self.rows)
    }

    pub fn resize_grid(&mut self, cols: u16, rows: u16) {
        if cols == self.cols && rows == self.rows {
            return;
        }
        self.cols = cols;
        self.rows = rows;
        self.cells = blank_rows(cols, rows);
        self.dirty = vec![true; rows as usize];
        self.fresh = true;
    }

    /// A pane can report a row shorter than the grid while it resizes.
    fn normalise(&mut self) {
        for row in &mut self.cells {
            row.resize(self.cols as usize, Cell::blank());
        }
    }
}

fn blank_rows(cols: u16, rows: u16) -> Vec<Vec<Cell>> {
    vec![vec![Cell::blank(); cols as usize]; rows as usize]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::grid::{Row, RowUpdate, Screen};

    fn screen(cols: u16, rows: u16) -> Screen {
        Screen {
            cols,
            rows,
            cursor: Cursor {
                col: 1,
                row: 1,
                shape: CursorShape::Block,
                visible: true,
            },
            modes: Modes::default(),
            title: "nvim".to_owned(),
        }
    }

    fn row(text: &str) -> Row {
        Row {
            cells: text
                .chars()
                .map(|c| Cell {
                    text: c.to_string(),
                    ..Cell::blank()
                })
                .collect(),
        }
    }

    #[test]
    fn a_snapshot_replaces_the_whole_screen() {
        let mut view = View::new(4, 2);
        view.apply_snapshot(Snapshot {
            seq: 1,
            screen: screen(4, 2),
            rows: vec![row("abcd"), row("efgh")],
            links: vec![(1, "https://example.com".to_owned())],
            scrollback: 3,
            viewport: Viewport::default(),
            copy: Default::default(),
            selects: false,
            fresh_lines: 0,
        });
        assert_eq!(view.cells[1][0].text, "e");
        assert_eq!(view.title, "nvim");
        assert_eq!(view.scrollback, 3);
        let (fresh, dirty) = view.take_dirty();
        assert!(fresh);
        assert_eq!(dirty, vec![0, 1]);
    }

    #[test]
    fn a_snapshot_drops_the_links_of_the_screen_it_replaces() {
        let mut view = View::new(4, 2);
        let linked = |id: u32| Row {
            cells: vec![
                Cell {
                    link: Some(id),
                    ..Cell::blank()
                };
                4
            ],
        };
        view.apply_snapshot(Snapshot {
            seq: 1,
            screen: screen(4, 2),
            rows: vec![linked(1), row("efgh")],
            links: vec![(1, "https://one.example".to_owned())],
            scrollback: 0,
            viewport: Viewport::default(),
            copy: Default::default(),
            selects: false,
            fresh_lines: 0,
        });
        view.apply_frame(Frame {
            seq: 2,
            screen: screen(4, 2),
            changed: vec![RowUpdate {
                row: 1,
                cells: linked(2).cells,
            }],
            links: vec![(2, "https://two.example".to_owned())],
            scrollback: 0,
            viewport: Viewport::default(),
            copy: Default::default(),
            selects: false,
            fresh_lines: 0,
        });
        assert_eq!(view.link(&view.cells[0][0]), Some("https://one.example"));
        assert_eq!(view.link(&view.cells[1][0]), Some("https://two.example"));
        view.apply_snapshot(Snapshot {
            seq: 3,
            screen: screen(4, 2),
            rows: vec![row("abcd"), linked(2)],
            links: vec![(2, "https://two.example".to_owned())],
            scrollback: 0,
            viewport: Viewport::default(),
            copy: Default::default(),
            selects: false,
            fresh_lines: 0,
        });
        assert_eq!(view.links.len(), 1);
        assert_eq!(view.link(&view.cells[1][0]), Some("https://two.example"));
    }

    #[test]
    fn a_frame_changes_only_the_rows_it_carries() {
        let mut view = View::new(4, 2);
        view.apply_snapshot(Snapshot {
            seq: 1,
            screen: screen(4, 2),
            rows: vec![row("abcd"), row("efgh")],
            links: Vec::new(),
            scrollback: 0,
            viewport: Viewport::default(),
            copy: Default::default(),
            selects: false,
            fresh_lines: 0,
        });
        view.take_dirty();
        view.apply_frame(Frame {
            seq: 2,
            screen: screen(4, 2),
            changed: vec![RowUpdate {
                row: 1,
                cells: row("eXgh").cells,
            }],
            links: Vec::new(),
            scrollback: 0,
            viewport: Viewport::default(),
            copy: Default::default(),
            selects: false,
            fresh_lines: 0,
        });
        let (fresh, dirty) = view.take_dirty();
        assert!(!fresh);
        assert_eq!(dirty, vec![1]);
        assert_eq!(view.cells[1][1].text, "X");
    }

    #[test]
    fn a_wider_frame_pads_the_rows_before_the_grid_grows() {
        let mut view = View::new(4, 2);
        view.apply_snapshot(Snapshot {
            seq: 1,
            screen: screen(4, 2),
            rows: vec![row("abc"), row("def")],
            links: Vec::new(),
            scrollback: 0,
            viewport: Viewport::default(),
            copy: Default::default(),
            selects: false,
            fresh_lines: 0,
        });
        assert_eq!(view.cells[0].len(), 4);
        assert_eq!(view.cells[0][3].text, " ");
    }

    #[test]
    fn a_row_reads_as_text_with_the_index_of_a_column() {
        let mut view = View::new(8, 2);
        let mut wide = row("a日 b   ");
        // A wide character takes two cells: the second is its spacer.
        wide.cells.insert(
            2,
            Cell {
                text: String::new(),
                ..Cell::blank()
            },
        );
        wide.cells.truncate(8);
        view.cells = vec![wide.cells, row("        ").cells];
        assert_eq!(view.line_at(0, 0), Some(("a日 b".to_owned(), 0)));
        assert_eq!(view.line_at(1, 0), Some(("a日 b".to_owned(), 1)));
        assert_eq!(view.line_at(2, 0), Some(("a日 b".to_owned(), 1)));
        assert_eq!(view.line_at(4, 0), Some(("a日 b".to_owned(), 3)));
        assert_eq!(view.line_at(7, 0), Some(("a日 b".to_owned(), 6)));
        assert_eq!(view.line_at(8, 0), None);
        assert_eq!(view.line_at(0, 2), None);
    }
}
