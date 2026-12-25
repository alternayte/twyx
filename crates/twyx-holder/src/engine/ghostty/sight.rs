//! What one client sees of a pane.
//!
//! The engine has one viewport, one selection and one copy mode. Each client
//! that scrolls back, selects or opens copy mode has its own [`Sight`], and
//! the holder puts it in the engine while it does what the client asks or
//! draws what the client sees, then puts the live screen back. Its points
//! are tracked, so they stay on their text while output arrives and while
//! the sight is not in the engine.

use libghostty_vt::screen::{Screen, TrackedGridRef};
use libghostty_vt::terminal::{Point, PointCoordinate, PointSpace, ScrollViewport};

use super::{Copy, Ghostty, select};

/// A place in one screen's history.
pub(super) struct Place {
    screen: Screen,
    /// The viewport's first row.
    top: TrackedGridRef,
    /// The last line there was when the viewport left the live screen.
    left: Option<TrackedGridRef>,
}

/// One client's viewport, selection and copy mode. The default is the live
/// screen with nothing selected, as every client starts.
#[derive(Default)]
pub struct Sight {
    place: Option<Place>,
    copy: Option<Copy>,
    selection: select::MouseSelection,
}

impl std::fmt::Debug for Sight {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Sight")
            .field("follows", &self.follows())
            .field("plain", &self.plain())
            .finish()
    }
}

impl Sight {
    /// Whether it shows the live screen, and so moves with the output.
    pub fn follows(&self) -> bool {
        self.place.is_none() && self.copy.is_none()
    }

    /// Whether it is the live screen as every client sees it.
    pub fn plain(&self) -> bool {
        self.follows() && !self.selection.any()
    }
}

impl Ghostty {
    /// Puts a client's sight in the engine, and the engine's in `sight`.
    pub fn swap(&mut self, sight: &mut Sight) {
        let next = std::mem::take(sight);
        *sight = self.take_sight();
        self.show_sight(next);
    }

    fn take_sight(&mut self) -> Sight {
        // Copy mode holds its view still, also at the live screen.
        let place = if self.scrolled() || self.copy.is_some() {
            self.place_now()
        } else {
            self.left = None;
            self.away.take()
        };
        Sight {
            place,
            copy: self.copy.take(),
            selection: std::mem::take(&mut self.selection),
        }
    }

    fn place_now(&mut self) -> Option<Place> {
        let screen = self.term.active_screen().ok()?;
        let top = self
            .term
            .track_grid_ref(Point::Viewport(PointCoordinate { x: 0, y: 0 }))
            .ok()?;
        let left = match self.left.take() {
            Some(left) => Some(left),
            None => {
                let y = self.last_row();
                self.term
                    .track_grid_ref(Point::Screen(PointCoordinate { x: 0, y }))
                    .ok()
            }
        };
        Some(Place { screen, top, left })
    }

    fn show_sight(&mut self, sight: Sight) {
        self.term.scroll_viewport(ScrollViewport::Bottom);
        self.left = None;
        self.away = None;
        if let Some(place) = sight.place {
            if self.term.active_screen().ok() != Some(place.screen) {
                self.away = Some(place);
            } else if let Ok(Some(top)) = place.top.point(PointSpace::Screen) {
                self.term
                    .scroll_viewport(ScrollViewport::Row(top.y as usize));
                if self.scrolled() {
                    self.left = place.left;
                } else {
                    // Down at the live screen: the viewport follows it.
                    self.term.scroll_viewport(ScrollViewport::Bottom);
                }
            }
        }
        self.copy = sight.copy;
        self.selection = sight.selection;
        let _ = self.term.set_selection(None);
        if self.copy.is_some() {
            self.show_selection();
        } else {
            self.mouse_reshow();
        }
    }

    /// Lines that came since the viewport left the live screen and are
    /// still below it.
    pub(super) fn fresh_lines(&self) -> u32 {
        let up = self.viewport().up;
        let Some(left) = &self.left else {
            return 0;
        };
        match left.point(PointSpace::Screen) {
            Ok(Some(left)) => self.last_row().saturating_sub(left.y).min(up),
            _ => up,
        }
    }

    /// Keeps at most `bytes` of scrollback.
    pub fn limit(&mut self, bytes: usize) {
        let _ = self.term.set_scrollback_max_bytes(Some(bytes));
    }
}

#[cfg(test)]
mod tests {
    use twyx_protocol::grid::Attrs;
    use twyx_protocol::holder::{CopyAction, SelectAction, SelectUnit};

    use super::*;
    use crate::engine::{Geometry, View};

    fn engine() -> Ghostty {
        let mut engine = Ghostty::new(
            Geometry {
                cols: 20,
                rows: 4,
                scrollback_lines: 1000,
            },
            Box::new(std::io::sink()),
        )
        .expect("starts");
        lines(&mut engine, 0, 50);
        engine
    }

    fn lines(engine: &mut Ghostty, from: u32, to: u32) {
        for n in from..to {
            engine.advance(format!("line {n}\r\n").as_bytes());
        }
    }

    fn top(view: &View) -> String {
        let row: String = view.rows[0]
            .cells
            .iter()
            .map(|cell| cell.text.as_str())
            .collect();
        row.trim_end().to_owned()
    }

    fn reversed(view: &View) -> usize {
        view.rows
            .iter()
            .flat_map(|row| &row.cells)
            .filter(|cell| cell.attrs.contains(Attrs::REVERSE))
            .count()
    }

    /// Runs `act` with a sight in the engine.
    fn within<T>(
        engine: &mut Ghostty,
        sight: &mut Sight,
        act: impl FnOnce(&mut Ghostty) -> T,
    ) -> T {
        engine.swap(sight);
        let result = act(engine);
        engine.swap(sight);
        result
    }

    #[test]
    fn two_clients_scroll_and_select_without_moving_each_other() {
        let mut engine = engine();
        let (mut one, mut two) = (Sight::default(), Sight::default());
        within(&mut engine, &mut one, |engine| engine.scroll(-10));
        within(&mut engine, &mut two, |engine| {
            engine.scroll(-20);
            engine.mouse_select(SelectAction::Start {
                col: 0,
                row: 0,
                unit: SelectUnit::Word,
            });
        });
        // The live screen is as it was, with nothing selected.
        assert!(!engine.scrolled());
        let live = engine.view();
        assert_eq!((top(&live).as_str(), reversed(&live)), ("line 47", 0));
        let first = within(&mut engine, &mut one, Ghostty::view);
        assert_eq!((top(&first).as_str(), reversed(&first)), ("line 37", 0));
        let second = within(&mut engine, &mut two, Ghostty::view);
        assert_eq!((top(&second).as_str(), reversed(&second)), ("line 27", 4));
    }

    #[test]
    fn a_sight_holds_its_text_and_counts_the_lines_that_came() {
        let mut engine = engine();
        let mut sight = Sight::default();
        within(&mut engine, &mut sight, |engine| engine.scroll(-10));
        lines(&mut engine, 50, 57);
        let view = within(&mut engine, &mut sight, Ghostty::view);
        assert_eq!(top(&view), "line 37");
        assert_eq!((view.viewport.up, view.fresh_lines), (17, 7));
        // Past the older lines, only what is still below is new.
        within(&mut engine, &mut sight, |engine| engine.scroll(14));
        let view = within(&mut engine, &mut sight, Ghostty::view);
        assert_eq!((view.viewport.up, view.fresh_lines), (3, 3));
        within(&mut engine, &mut sight, |engine| engine.scroll(3));
        assert!(sight.plain());
    }

    #[test]
    fn copy_mode_and_its_search_wait_in_a_sight() {
        let mut engine = engine();
        let (mut one, mut two) = (Sight::default(), Sight::default());
        within(&mut engine, &mut one, |engine| {
            engine.copy(CopyAction::Search("line 12".to_owned()));
        });
        within(&mut engine, &mut two, |engine| {
            engine.copy(CopyAction::Search("line 30".to_owned()));
        });
        assert!(!engine.in_copy_mode());
        lines(&mut engine, 50, 55);
        let yank = |engine: &mut Ghostty| engine.copy(CopyAction::Yank);
        assert_eq!(
            within(&mut engine, &mut one, yank).as_deref(),
            Some("line 12")
        );
        assert_eq!(
            within(&mut engine, &mut two, yank).as_deref(),
            Some("line 30")
        );
        assert!(one.plain() && two.plain());
    }

    #[test]
    fn a_place_in_the_shell_waits_while_a_full_screen_program_runs() {
        let mut engine = engine();
        let mut sight = Sight::default();
        within(&mut engine, &mut sight, |engine| engine.scroll(-10));
        engine.advance(b"\x1b[?1049h\x1b[Hfull screen");
        let view = within(&mut engine, &mut sight, Ghostty::view);
        assert_eq!(top(&view), "full screen");
        engine.advance(b"\x1b[?1049l");
        let view = within(&mut engine, &mut sight, Ghostty::view);
        assert_eq!(top(&view), "line 37");
    }

    #[test]
    fn a_sight_keeps_its_top_line_through_a_resize() {
        let mut engine = engine();
        let mut sight = Sight::default();
        within(&mut engine, &mut sight, |engine| engine.scroll(-10));
        engine.resize(12, 4);
        let view = within(&mut engine, &mut sight, Ghostty::view);
        assert_eq!(top(&view), "line 37");
    }
}
