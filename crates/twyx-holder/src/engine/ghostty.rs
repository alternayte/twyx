//! The pane's terminal, on `libghostty-vt`.

use std::cell::RefCell;
use std::io::Write;
use std::rc::Rc;

use libghostty_vt::fmt::Format;
use libghostty_vt::render::{CellIterator, CursorVisualStyle, RowIterator};
use libghostty_vt::screen::TrackedGridRef;
use libghostty_vt::screen::{CellContentTag, CellWide, RowSemanticPrompt};
use libghostty_vt::search::{MatchBuffer, Search};
use libghostty_vt::selection::{FormatOptions, Selection};
use libghostty_vt::snapshot::Decoder;
use libghostty_vt::style::RgbColor;
use libghostty_vt::style::{Style, StyleColor, Underline as GhosttyUnderline};
use libghostty_vt::terminal::{
    ColorScheme, CursorStyle, Mode, Point, PointCoordinate, PointSpace, ScrollViewport,
};
use libghostty_vt::{RenderState, Terminal};

use twyx_core::keys::CopyMotion;
use twyx_core::theme::Rgb;
use twyx_protocol::grid::{
    Attrs, Cell, Colour, CopyStatus, Cursor, CursorShape, Modes, MouseEncoding, MouseMode, Row,
    Underline, Viewport,
};
use twyx_protocol::holder::CopyAction;

use twyx_core::tuning;

use super::{EngineSignal, Geometry, Links, View};
use crate::history::Entry;

mod read;
mod select;
mod sight;

use sight::Place;
pub use sight::Sight;

/// What [`Ghostty::forget_program`] resets: a held frame, an open link,
/// kitty key flags, mouse and focus reports, bracketed paste, application
/// keys, reverse video, colour scheme and resize reports, then a soft reset
/// for the scroll region, origin, insert mode, character sets, attributes
/// and the hidden cursor, and the default cursor shape.
const FRESH_START: &[u8] = b"\x1b[?2026l\x1b]8;;\x1b\\\
\x1b[<99u\x1b[=0;1u\
\x1b[?9l\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1005l\x1b[?1006l\x1b[?1015l\x1b[?1016l\
\x1b[?1004l\x1b[?2004l\x1b[?1l\x1b>\x1b[?5l\x1b[?2031l\x1b[?2048l\
\x1b[!p\x1b(B\x0f\x1b[0m\x1b[?25h\x1b[0 q";

/// What a restored pane shows where its history writer fell behind.
const GAP_MARK: &[u8] = b"\r\n\x1b[2m-- output missing here --\x1b[0m\r\n";

pub struct Ghostty {
    term: Terminal<'static, 'static>,
    render: RenderState<'static>,
    size: (u16, u16),
    links: Links,
    signals: Rc<RefCell<Vec<EngineSignal>>>,
    copy: Option<Copy>,
    /// Where the terminal's replies to the pane go.
    reply: Rc<RefCell<Box<dyn Write + Send>>>,
    /// The paper's scheme, once a client gave the pane its colours.
    scheme: Rc<std::cell::Cell<Option<ColorScheme>>>,
    /// The mouse selection, outside copy mode.
    selection: select::MouseSelection,
    /// The last line there was when the viewport left the live screen.
    left: Option<TrackedGridRef>,
    /// A place in the history of the screen that is not active now, such as
    /// the shell's while a full-screen program runs.
    away: Option<Place>,
}

/// Copy mode: a cursor over the screen and scrollback, the selection's
/// other end, and the last search. The engine tracks every point, so they
/// stay on their text while output arrives and scrolls.
struct Copy {
    cursor: TrackedGridRef,
    anchor: Option<TrackedGridRef>,
    /// Whether the selection takes whole lines.
    lines: bool,
    find: Option<Find>,
    /// The top row of the viewport the wheel had scrolled back when copy
    /// mode opened, which leaving copy mode goes back to.
    back: Option<TrackedGridRef>,
    /// A note on the last key, such as why it did nothing.
    note: Option<String>,
}

/// A copy mode search: the engine's search, which way it goes, and the
/// match the copy cursor went to.
struct Find {
    search: Search<'static, 'static>,
    needle: String,
    /// Whether matches must have the needle's case, as one with a capital
    /// letter asks.
    exact: bool,
    /// Up toward older output, as `?` searches, or down.
    up: bool,
    /// The start of the match the cursor went to, until the cursor moves.
    at: Option<TrackedGridRef>,
    /// That match's place among the matches, counted from the oldest and
    /// from one, or zero, and how many there are.
    matches: (u32, u32),
    storage: MatchBuffer,
}

impl std::fmt::Debug for Ghostty {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Ghostty")
            .field("size", &self.size)
            .field(
                "title",
                &String::from_utf8_lossy(self.term.title().unwrap_or_default()),
            )
            .finish_non_exhaustive()
    }
}

impl Ghostty {
    pub fn new(geometry: Geometry, answerback: Box<dyn Write + Send>) -> Option<Self> {
        let term = Terminal::new(geometry.cols.max(2), geometry.rows.max(1)).ok()?;
        Self::wrap(term, geometry, answerback)
    }

    /// An engine with the state of a history checkpoint and the output
    /// logged after it. Replies the replay provokes go nowhere; only output
    /// after the restore answers into the new PTY.
    pub fn restore(
        geometry: Geometry,
        answerback: Box<dyn Write + Send>,
        checkpoint: &[u8],
        log: &[Entry],
    ) -> Option<Self> {
        let term = Decoder::new_buf(checkpoint).ok()?.decode().ok()?;
        let mut engine = Self::wrap(term, geometry, Box::new(std::io::sink()))?;
        for entry in log {
            match entry {
                Entry::Output(bytes) => engine.term.vt_write(bytes),
                Entry::Gap => engine.term.vt_write(GAP_MARK),
            }
        }
        engine.signals.borrow_mut().clear();
        engine.resize(geometry.cols, geometry.rows);
        engine.answer_to(answerback).ok()?;
        Some(engine)
    }

    fn wrap(
        mut term: Terminal<'static, 'static>,
        geometry: Geometry,
        answerback: Box<dyn Write + Send>,
    ) -> Option<Self> {
        // Both limits apply, whichever comes first. Without a byte limit the
        // engine's small default keeps only a few hundred lines.
        term.set_scrollback_max_lines(Some(geometry.scrollback_lines as usize))
            .ok()?;
        term.set_scrollback_max_bytes(Some(crate::session::budget(geometry.scrollback_lines)))
            .ok()?;
        // See `cursor_shape`: the hollow block stands for "never chosen".
        term.set_default_cursor_style(Some(CursorStyle::BlockHollow))
            .ok()?;
        // A checkpoint can fall in the middle of an escape sequence; the
        // engine keeps the unfinished input so the snapshot can carry it.
        term.set_continuation_max_bytes(tuning::MAX_OSC_BYTES)
            .ok()?;
        // Graphemes are clustered as in Ghostty, Kitty and WezTerm, so an
        // emoji with a variation selector, a flag or a joined sequence takes
        // the two columns the program and the outer terminal give it. A full
        // reset keeps it on.
        term.set_default_mode(Mode::GRAPHEME_CLUSTER, true).ok()?;
        let signals: Rc<RefCell<Vec<EngineSignal>>> = Rc::default();
        let sink = Rc::clone(&signals);
        term.on_bell(move |_| sink.borrow_mut().push(EngineSignal::Bell))
            .ok()?;
        let sink = Rc::clone(&signals);
        term.on_title_changed(move |term| {
            let title = String::from_utf8_lossy(term.title().unwrap_or_default()).into_owned();
            sink.borrow_mut().push(EngineSignal::Title(title));
        })
        .ok()?;
        let sink = Rc::clone(&signals);
        term.on_clipboard_write(move |_, write| {
            let text = write
                .contents()
                .find(|content| content.mime.starts_with(b"text/plain"))
                .map(|content| String::from_utf8_lossy(content.data).into_owned());
            // The daemon applies the clipboard policy; the engine only reports.
            if let Some(text) = text {
                sink.borrow_mut().push(EngineSignal::ClipboardWrite(text));
                write.reply(Ok(()), false);
            }
        })
        .ok()?;
        let scheme: Rc<std::cell::Cell<Option<ColorScheme>>> = Rc::default();
        let known = Rc::clone(&scheme);
        term.on_color_scheme(move |_| known.get()).ok()?;
        let render = RenderState::new().ok()?;
        let mut engine = Self {
            term,
            render,
            size: (geometry.cols.max(2), geometry.rows.max(1)),
            links: Links::default(),
            signals,
            copy: None,
            reply: Rc::new(RefCell::new(Box::new(std::io::sink()))),
            scheme,
            selection: select::MouseSelection::default(),
            left: None,
            away: None,
        };
        engine.answer_to(answerback).ok()?;
        Some(engine)
    }

    /// Where the terminal's replies to the pane go.
    fn answer_to(&mut self, answerback: Box<dyn Write + Send>) -> Result<(), libghostty_vt::Error> {
        *self.reply.borrow_mut() = answerback;
        let reply = Rc::clone(&self.reply);
        self.term
            .on_pty_write(move |_, bytes: &[u8]| {
                let _ = reply.borrow_mut().write_all(bytes);
            })
            .map(|_| ())
    }

    /// The paper and ink a program reads with OSC 10 and 11, and the light
    /// or dark scheme it reads with `CSI ? 996 n`. A program that asked for
    /// scheme reports (mode 2031) hears when the scheme changes.
    pub fn set_colours(&mut self, paper: Rgb, ink: Rgb) {
        let rgb = |colour: Rgb| RgbColor {
            r: colour.r,
            g: colour.g,
            b: colour.b,
        };
        let _ = self.term.set_default_bg_color(Some(rgb(paper)));
        let _ = self.term.set_default_fg_color(Some(rgb(ink)));
        let scheme = if paper.lightness() > ink.lightness() {
            ColorScheme::Light
        } else {
            ColorScheme::Dark
        };
        let before = self.scheme.replace(Some(scheme));
        if before.is_some_and(|before| before != scheme)
            && self.term.mode(Mode::COLOR_SCHEME_REPORT).unwrap_or(false)
        {
            let mut report = [0u8; 16];
            if let Ok(len) = scheme.encode_report(&mut report) {
                let _ = self.reply.borrow_mut().write_all(&report[..len]);
            }
        }
    }

    /// The engine's own snapshot of screen and scrollback, for a history
    /// checkpoint.
    pub fn encode_snapshot(&mut self) -> Option<Vec<u8>> {
        let mut snapshot = Vec::new();
        self.term.encode_snapshot(&mut snapshot).ok()?;
        Some(snapshot)
    }

    fn blank_view(&self) -> View {
        let cols = usize::from(self.size.0);
        View {
            cols: self.size.0,
            rows: vec![
                Row {
                    cells: vec![Cell::blank(); cols],
                };
                usize::from(self.size.1)
            ],
            cursor: Cursor {
                col: 0,
                row: 0,
                shape: CursorShape::Block,
                visible: true,
            },
            modes: Modes::default(),
            title: String::new(),
            scrollback: 0,
            viewport: Viewport::default(),
            links: Vec::new(),
            copy: CopyStatus::default(),
            fresh_lines: 0,
        }
    }
}

impl Ghostty {
    /// Parses output bytes and returns the signals they carried.
    pub fn advance(&mut self, bytes: &[u8]) -> Vec<EngineSignal> {
        // In copy mode the view holds still, as it does once the wheel
        // scrolled it back, so output does not carry off the text being
        // selected. A view on the live screen follows the output, so its
        // top row is kept and the view put back on it.
        let held = if self.copy.is_some() && self.term.viewport_active().unwrap_or(false) {
            self.term
                .track_grid_ref(Point::Viewport(PointCoordinate { x: 0, y: 0 }))
                .ok()
        } else {
            None
        };
        self.term.vt_write(bytes);
        if let Some(top) = held
            && let Ok(Some(point)) = top.point(PointSpace::Screen)
        {
            self.term
                .scroll_viewport(ScrollViewport::Row(point.y as usize));
        }
        self.mouse_settle();
        std::mem::take(&mut *self.signals.borrow_mut())
    }

    /// Clears what a program that ended may have left switched on, for the
    /// next program in the pane: the alternate screen, then everything
    /// [`FRESH_START`] resets. The cursor stays where the old output left it.
    pub fn forget_program(&mut self) {
        // Each alternate screen is left the way it was entered, so 1049
        // puts back the cursor it saved.
        for (mode, leave) in [
            (Mode::ALT_SCREEN_SAVE, &b"\x1b[?1049l"[..]),
            (Mode::ALT_SCREEN, b"\x1b[?1047l"),
            (Mode::ALT_SCREEN_LEGACY, b"\x1b[?47l"),
        ] {
            if self.term.mode(mode).unwrap_or(false) {
                self.term.vt_write(leave);
            }
        }
        let x = self.term.cursor_x().unwrap_or(0);
        let y = self.term.cursor_y().unwrap_or(0);
        // The alternate screen keeps its own kitty key flags after the main
        // screen comes back, so the next full-screen program would get the
        // old one's key encoding. Mode 47 visits it without saving the
        // cursor; the cursor is put back below anyway.
        self.term
            .vt_write(b"\x1b[?47h\x1b[2J\x1b[<99u\x1b[=0;1u\x1b[?47l");
        self.term.vt_write(FRESH_START);
        self.term
            .vt_write(format!("\x1b[{};{}H", u32::from(y) + 1, u32::from(x) + 1).as_bytes());
        self.signals.borrow_mut().clear();
    }

    /// Whether the pane holds its screen with synchronized output (mode
    /// 2026) while it draws a frame.
    pub fn holding(&self) -> bool {
        self.term.mode(Mode::SYNC_OUTPUT).unwrap_or(false)
    }

    /// Ends a hold the pane did not end in time.
    pub fn end_hold(&mut self) {
        let _ = self.term.set_mode(Mode::SYNC_OUTPUT, false);
    }

    /// Lines kept above the screen.
    pub fn scrollback(&self) -> usize {
        self.term.scrollback_rows().unwrap_or(0)
    }

    pub fn resize(&mut self, cols: u16, rows: u16) {
        self.size = (cols.max(2), rows.max(1));
        let _ = self.term.resize(self.size.0, self.size.1, 0, 0);
    }

    pub fn view(&mut self) -> View {
        let Ok(snapshot) = self.render.update(&self.term) else {
            return self.blank_view();
        };
        let Ok(mut rows) = RowIterator::new() else {
            return self.blank_view();
        };
        let Ok(mut row_iteration) = rows.update(&snapshot) else {
            return self.blank_view();
        };
        let Ok(mut cells) = CellIterator::new() else {
            return self.blank_view();
        };

        let cols = usize::from(self.size.0);
        let mut grid = Vec::with_capacity(usize::from(self.size.1));
        let mut linked = Vec::new();
        while let Some(row) = row_iteration.next() {
            let mut line = Vec::with_capacity(cols);
            let selected = row.selection().ok().flatten();
            let Ok(mut cell_iteration) = cells.update(row) else {
                break;
            };
            while let Some(cell) = cell_iteration.next() {
                if cell
                    .raw_cell()
                    .and_then(|raw| raw.has_hyperlink())
                    .unwrap_or(false)
                {
                    linked.push((grid.len(), line.len()));
                }
                let style = cell.style().unwrap_or_default();
                let spacer = cell
                    .raw_cell()
                    .and_then(|raw| raw.wide())
                    .is_ok_and(|wide| wide == CellWide::SpacerTail);
                let mut text = cell
                    .graphemes()
                    .map(|graphemes| graphemes.into_iter().collect::<String>())
                    .unwrap_or_default();
                // Only the spacer after a wide cell stays empty; a cell that was
                // never written is a blank.
                if text.is_empty() && !spacer {
                    text.push(' ');
                }
                let mut attrs = attrs(&style);
                let x = line.len() as u16;
                if selected.is_some_and(|range| (range.start_x..=range.end_x).contains(&x)) {
                    attrs ^= Attrs::REVERSE;
                }
                line.push(Cell {
                    text,
                    fg: colour(style.fg_color),
                    bg: match cell.raw_cell().map(content_background) {
                        Ok(Some(erased)) => erased,
                        _ => colour(style.bg_color),
                    },
                    attrs,
                    underline: underline(style.underline),
                    underline_colour: match style.underline_color {
                        StyleColor::None => None,
                        other => Some(colour(other)),
                    },
                    link: None,
                });
            }
            grid.push(Row { cells: line });
        }

        for (row, col) in linked {
            let Some(uri) = hyperlink_at(&self.term, col as u16, row as u32)
                .filter(|uri| twyx_core::text::link_allowed(uri))
            else {
                continue;
            };
            let id = self.links.intern(&uri);
            self.links.mark(id);
            if let Some(cell) = grid
                .get_mut(row)
                .and_then(|line: &mut Row| line.cells.get_mut(col))
            {
                cell.link = Some(id);
            }
        }

        let at = snapshot.cursor_viewport().ok().flatten();
        let mut cursor = Cursor {
            col: at.as_ref().map_or(0, |at| at.x),
            row: at.as_ref().map_or(0, |at| at.y),
            shape: cursor_shape(
                snapshot.cursor_visual_style().ok(),
                snapshot.cursor_blinking().unwrap_or(false),
            ),
            // A cursor outside the viewport, as while scrolled back, is not
            // on the screen at all.
            visible: at.is_some() && snapshot.cursor_visible().unwrap_or(true),
        };
        // In copy mode the cursor is the copy cursor, wherever it is.
        if let Some(copy) = &self.copy {
            let point = copy.cursor.point(PointSpace::Viewport).ok().flatten();
            cursor = Cursor {
                col: point.map_or(0, |point| point.x),
                row: point.map_or(0, |point| point.y as u16),
                shape: CursorShape::Block,
                visible: point.is_some(),
            };
        }
        // The search's other matches on the screen are marked, black on
        // yellow, as tmux marks them.
        for (col, row) in self.visible_matches() {
            if let Some(cell) = grid
                .get_mut(usize::from(row))
                .and_then(|line| line.cells.get_mut(usize::from(col)))
            {
                cell.fg = Colour::Palette(0);
                cell.bg = Colour::Palette(3);
            }
        }
        View {
            cols: self.size.0,
            rows: grid,
            cursor,
            modes: self.modes(),
            title: String::from_utf8_lossy(self.term.title().unwrap_or_default()).into_owned(),
            scrollback: self.term.scrollback_rows().unwrap_or(0) as u32,
            viewport: self.viewport(),
            links: self.links.take_used(),
            copy: self.copy_status(),
            fresh_lines: self.fresh_lines(),
        }
    }

    /// The live screen, wherever the viewport is: what the pane's program
    /// shows, for reading the screen as an agent's rules or a tail do.
    pub fn live_view(&mut self) -> View {
        let Some(offset) = self.scrolled_to() else {
            return self.view();
        };
        self.term.scroll_viewport(ScrollViewport::Bottom);
        let view = self.view();
        // The scrollbar's offset is the row space `Row` scrolls to.
        self.term
            .scroll_viewport(ScrollViewport::Row(offset as usize));
        view
    }

    /// Where the viewport is in the history, and how the wheel scrolls it.
    pub fn viewport(&self) -> Viewport {
        let up = match (self.scrolled_to(), self.term.scrollbar()) {
            (Some(_), Ok(bar)) => bar.total.saturating_sub(bar.offset + bar.len),
            _ => 0,
        };
        Viewport {
            up: u32::try_from(up).unwrap_or(u32::MAX),
            alternate_scroll: self.term.mode(Mode::ALT_SCROLL).unwrap_or(true),
            scrolls: true,
        }
    }

    /// The viewport's first row, counted from the oldest line of history,
    /// while it is scrolled up from the live screen.
    fn scrolled_to(&self) -> Option<u64> {
        if self.term.viewport_active().unwrap_or(true) {
            return None;
        }
        self.term.scrollbar().ok().map(|bar| bar.offset)
    }

    /// Whether the viewport is scrolled up from the live screen.
    pub fn scrolled(&self) -> bool {
        self.scrolled_to().is_some()
    }

    /// Scrolls the viewport through the history by lines, up when negative,
    /// and stays out of copy mode; in copy mode it is copy mode's scroll.
    /// Returns whether the viewport moved: at the bottom, or on the
    /// alternate screen, which keeps no history, scrolling down does
    /// nothing.
    pub fn scroll(&mut self, lines: i32) -> bool {
        if self.copy.is_some() {
            self.copy(CopyAction::Scroll(lines));
            return true;
        }
        if lines == 0 || (lines > 0 && !self.scrolled()) {
            return false;
        }
        let before = self.term.scrollbar().ok().map(|bar| bar.offset);
        self.term
            .scroll_viewport(ScrollViewport::Delta(lines as isize));
        if !self.scrolled() {
            // Down to the live screen: the viewport follows it again.
            self.term.scroll_viewport(ScrollViewport::Bottom);
        }
        self.term.scrollbar().ok().map(|bar| bar.offset) != before
    }

    /// Brings a scrolled viewport back to the live screen, as a key typed
    /// into the pane does. Copy mode keeps its own viewport. Returns
    /// whether it moved.
    pub fn snap(&mut self) -> bool {
        if self.copy.is_some() || !self.scrolled() {
            return false;
        }
        self.term.scroll_viewport(ScrollViewport::Bottom);
        true
    }

    pub fn modes(&self) -> Modes {
        let on = |mode| self.term.mode(mode).unwrap_or(false);
        let mouse = if on(Mode::ANY_MOUSE) {
            MouseMode::Motion
        } else if on(Mode::BUTTON_MOUSE) {
            MouseMode::Drag
        } else if on(Mode::NORMAL_MOUSE) || on(Mode::X10_MOUSE) {
            MouseMode::Click
        } else {
            MouseMode::Off
        };
        let mouse_encoding = if on(Mode::SGR_PIXELS_MOUSE) {
            MouseEncoding::SgrPixels
        } else if on(Mode::SGR_MOUSE) {
            MouseEncoding::Sgr
        } else if on(Mode::URXVT_MOUSE) {
            MouseEncoding::Urxvt
        } else if on(Mode::UTF8_MOUSE) {
            MouseEncoding::Utf8
        } else {
            MouseEncoding::X10
        };
        Modes {
            bracketed_paste: on(Mode::BRACKETED_PASTE),
            app_cursor: on(Mode::DECCKM),
            app_keypad: on(Mode::KEYPAD_KEYS),
            focus_events: on(Mode::FOCUS_EVENT),
            mouse,
            mouse_encoding,
            kitty_keyboard: self
                .term
                .kitty_keyboard_flags()
                .map(|flags| flags.bits())
                .unwrap_or(0),
            alt_screen: on(Mode::ALT_SCREEN)
                || on(Mode::ALT_SCREEN_SAVE)
                || on(Mode::ALT_SCREEN_LEGACY),
            insert: on(Mode::INSERT),
            reverse_video: on(Mode::REVERSE_COLORS),
        }
    }

    pub fn in_copy_mode(&self) -> bool {
        self.copy.is_some()
    }

    /// Leaves copy mode and brings the viewport back to the live screen,
    /// for a pane no client can see any more or one whose program ended.
    pub fn release(&mut self) {
        let _ = self.term.set_selection(None);
        self.copy = None;
        self.term.scroll_viewport(ScrollViewport::Bottom);
    }

    /// Carries out one copy mode action. Returns the copied text on a yank.
    pub fn copy(&mut self, action: CopyAction) -> Option<String> {
        if matches!(action, CopyAction::Exit) {
            self.leave_copy();
            return None;
        }
        if self.copy.is_none() {
            // Copy mode starts at the pane's cursor, or, in a viewport the
            // wheel scrolled back, on its last row, so the text stays put;
            // leaving it goes back to that viewport.
            let top = PointCoordinate { x: 0, y: 0 };
            let (start, back) = if self.scrolled() {
                let last = PointCoordinate {
                    x: 0,
                    y: u32::from(self.size.1.saturating_sub(1)),
                };
                let back = self.term.track_grid_ref(Point::Viewport(top)).ok();
                (Point::Viewport(last), back)
            } else {
                let x = self.term.cursor_x().unwrap_or(0);
                let y = self.term.cursor_y().unwrap_or(0);
                (Point::Active(PointCoordinate { x, y: u32::from(y) }), None)
            };
            let cursor = self.term.track_grid_ref(start).ok()?;
            self.copy = Some(Copy {
                cursor,
                anchor: None,
                lines: false,
                find: None,
                back,
                note: None,
            });
        }
        if let Some(copy) = self.copy.as_mut() {
            copy.note = None;
        }
        match action {
            CopyAction::Enter | CopyAction::Exit => {}
            CopyAction::Move(motion) => {
                // A search's next match is found from where the cursor went.
                if let Some(find) = self.copy.as_mut()?.find.as_mut() {
                    find.at = None;
                    find.matches.0 = 0;
                }
                let (x, y) = self.copy_point()?;
                let to = match motion {
                    CopyMotion::PreviousPrompt => self.prompt((x, y), true),
                    CopyMotion::NextPrompt => self.prompt((x, y), false),
                    motion => Some(self.motion((x, y), motion)),
                };
                if let Some((x, y)) = to {
                    self.place_copy_cursor(x, y);
                }
            }
            CopyAction::Scroll(lines) => {
                let (x, y) = self.copy_point()?;
                let bar = self.term.scrollbar().ok()?;
                self.term
                    .scroll_viewport(ScrollViewport::Delta(lines as isize));
                // The cursor keeps its place on screen as the text moves.
                let moved = i64::from(y) + i64::from(lines);
                let last = bar.total.saturating_sub(1) as i64;
                self.place_copy_cursor(x, moved.clamp(0, last) as u32);
            }
            CopyAction::Select => {
                let copy = self.copy.as_mut()?;
                match (&copy.anchor, copy.lines) {
                    // A line selection becomes a plain one, as in vim.
                    (Some(_), true) => copy.lines = false,
                    (Some(_), false) => copy.anchor = None,
                    (None, _) => self.anchor_at_cursor(false)?,
                }
                self.show_selection();
            }
            CopyAction::SelectLine => {
                let copy = self.copy.as_mut()?;
                match (&copy.anchor, copy.lines) {
                    (Some(_), true) => {
                        copy.anchor = None;
                        copy.lines = false;
                    }
                    (Some(_), false) => copy.lines = true,
                    (None, _) => self.anchor_at_cursor(true)?,
                }
                self.show_selection();
            }
            CopyAction::Yank => {
                let text = self.selected_text();
                self.leave_copy();
                return text;
            }
            CopyAction::Search(needle) => self.search(needle, true),
            CopyAction::SearchDown(needle) => self.search(needle, false),
            CopyAction::Next | CopyAction::Previous => {
                let Some(up) = self.copy.as_ref()?.find.as_ref().map(|find| find.up) else {
                    self.copy.as_mut()?.note = Some("no search yet".to_owned());
                    return None;
                };
                // `n` goes the way the search went, `N` the other way.
                self.jump(up == (action == CopyAction::Next));
            }
        }
        None
    }

    /// Leaves copy mode, and puts the viewport back where it was when copy
    /// mode opened: on the text the wheel had scrolled to, or else on the
    /// live screen.
    fn leave_copy(&mut self) {
        let _ = self.term.set_selection(None);
        let back = self
            .copy
            .take()
            .and_then(|copy| copy.back)
            .and_then(|top| top.point(PointSpace::Screen).ok().flatten());
        match back {
            Some(top) => {
                self.term
                    .scroll_viewport(ScrollViewport::Row(top.y as usize));
                if !self.scrolled() {
                    // Down at the live screen: the viewport follows it.
                    self.term.scroll_viewport(ScrollViewport::Bottom);
                }
            }
            None => self.term.scroll_viewport(ScrollViewport::Bottom),
        }
    }

    /// Starts a selection at the copy cursor, of whole lines or not.
    fn anchor_at_cursor(&mut self, lines: bool) -> Option<()> {
        let (x, y) = self.copy_point()?;
        let anchor = self
            .term
            .track_grid_ref(Point::Screen(PointCoordinate { x, y }))
            .ok()?;
        let copy = self.copy.as_mut()?;
        copy.anchor = Some(anchor);
        copy.lines = lines;
        Some(())
    }

    /// The copy cursor in screen rows: zero is the oldest scrollback line.
    fn copy_point(&self) -> Option<(u16, u32)> {
        let point = self
            .copy
            .as_ref()?
            .cursor
            .point(PointSpace::Screen)
            .ok()??;
        Some((point.x, point.y))
    }

    fn place_copy_cursor(&mut self, x: u16, y: u32) {
        let Some(copy) = self.copy.as_mut() else {
            return;
        };
        let x = x.min(self.size.0.saturating_sub(1));
        let _ = copy
            .cursor
            .set(&mut self.term, Point::Screen(PointCoordinate { x, y }));
        // The viewport follows the cursor.
        if let Ok(bar) = self.term.scrollbar() {
            let y = u64::from(y);
            if y < bar.offset {
                self.term.scroll_viewport(ScrollViewport::Row(y as usize));
            } else if y >= bar.offset + bar.len {
                let top = y + 1 - bar.len;
                self.term.scroll_viewport(ScrollViewport::Row(top as usize));
            }
        }
        self.show_selection();
    }

    /// Makes the engine's selection run from the anchor to the cursor, so the
    /// render state reports it row by row. A line selection runs from the
    /// start of the first line to the end of the last, whichever way the
    /// cursor went, and takes in the whole of a line the pane soft-wrapped.
    fn show_selection(&mut self) {
        let Some(copy) = &self.copy else {
            return;
        };
        let Some(anchor) = &copy.anchor else {
            let _ = self.term.set_selection(None);
            return;
        };
        if copy.lines {
            let (Ok(Some(from)), Ok(Some(to))) = (
                anchor.point(PointSpace::Screen),
                copy.cursor.point(PointSpace::Screen),
            ) else {
                return;
            };
            let row = |y: u32| {
                self.term
                    .grid_ref(Point::Screen(PointCoordinate { x: 0, y }))
                    .and_then(|grid| grid.row())
            };
            let last = self.last_row();
            let mut top = from.y.min(to.y);
            while top > 0
                && row(top)
                    .and_then(|row| row.is_wrap_continuation())
                    .unwrap_or(false)
            {
                top -= 1;
            }
            let mut bottom = from.y.max(to.y);
            while bottom < last
                && row(bottom)
                    .and_then(|row| row.is_wrapped())
                    .unwrap_or(false)
            {
                bottom += 1;
            }
            let right = self.size.0.saturating_sub(1);
            let (Ok(start), Ok(end)) = (
                self.term
                    .grid_ref(Point::Screen(PointCoordinate { x: 0, y: top })),
                self.term.grid_ref(Point::Screen(PointCoordinate {
                    x: right,
                    y: bottom,
                })),
            ) else {
                return;
            };
            let selection = Selection::new(start, end, false);
            let _ = self.term.set_selection(Some(&selection));
            return;
        }
        let (Ok(Some(start)), Ok(Some(end))) = (
            anchor.snapshot(&self.term),
            copy.cursor.snapshot(&self.term),
        ) else {
            return;
        };
        let selection = Selection::new(start, end, false);
        let _ = self.term.set_selection(Some(&selection));
    }

    fn selected_text(&self) -> Option<String> {
        let options = || {
            FormatOptions::new()
                .with_emit_format(Format::Plain)
                .with_unwrap(true)
                .with_trim(true)
        };
        let mut buffer = vec![0_u8; 64 * 1024];
        let written = match self.term.format_selection_buf(options(), &mut buffer) {
            Ok(written) => written?,
            Err(libghostty_vt::Error::OutOfSpace { required }) => {
                buffer.resize(required, 0);
                self.term
                    .format_selection_buf(options(), &mut buffer)
                    .ok()??
            }
            Err(_) => return None,
        };
        buffer.truncate(written);
        Some(String::from_utf8_lossy(&buffer).into_owned())
    }

    /// Starts a search for `needle` from the copy cursor, up toward older
    /// output or down toward newer output.
    fn search(&mut self, needle: String, up: bool) {
        if needle.is_empty() {
            return;
        }
        let Some(copy) = self.copy.as_mut() else {
            return;
        };
        let search = match copy.find.take() {
            Some(find) => find.search,
            None => match Search::new(&mut self.term) {
                Ok(search) => search,
                Err(_) => return,
            },
        };
        let mut find = Find {
            search,
            // A capital letter asks for its case; the engine matches ASCII
            // letters in either case, so such matches are sifted after.
            exact: needle.chars().any(char::is_uppercase),
            needle,
            up,
            at: None,
            matches: (0, 0),
            storage: MatchBuffer::new(),
        };
        let _ = find
            .search
            .set_needle(&mut self.term, find.needle.as_bytes());
        if let Some(copy) = self.copy.as_mut() {
            copy.find = Some(find);
        }
        self.jump(up);
    }

    /// Every match of the search, oldest first, in screen rows: where each
    /// starts and ends.
    fn find_matches(&mut self, find: &mut Find) -> Vec<(PointCoordinate, PointCoordinate)> {
        // The search reads the scrollback a chunk at a time; it has to have
        // read all of it, or only the newest lines match.
        let _ = find.search.run(&mut self.term);
        let Ok(snapshot) = find.search.snapshot(&mut self.term) else {
            return Vec::new();
        };
        let Ok(matches) = snapshot.matches(&mut find.storage) else {
            return Vec::new();
        };
        let term = snapshot.terminal();
        let mut found: Vec<_> = matches
            .filter_map(|each| {
                let start = term
                    .point_from_grid_ref(&each.start(), PointSpace::Screen)
                    .ok()??;
                let end = term
                    .point_from_grid_ref(&each.end(), PointSpace::Screen)
                    .ok()??;
                Some((start, end))
            })
            .filter(|(start, end)| {
                !find.exact || text_between(term, *start, *end, self.size.0) == find.needle
            })
            .collect();
        found.sort_by_key(|(start, _)| (start.y, start.x));
        found
    }

    /// Moves to the search's next match up or down from the match the
    /// cursor is on, or from the cursor, wrapping around at the end, and
    /// selects it.
    fn jump(&mut self, up: bool) {
        let Some(mut find) = self.copy.as_mut().and_then(|copy| copy.find.take()) else {
            return;
        };
        let found = self.find_matches(&mut find);
        let origin = find
            .at
            .as_ref()
            .and_then(|at| at.point(PointSpace::Screen).ok().flatten())
            .map(|at| (at.y, at.x))
            .or_else(|| self.copy_point().map(|(x, y)| (y, x)))
            .unwrap_or_default();
        let key = |(start, _): &(PointCoordinate, PointCoordinate)| (start.y, start.x);
        let ahead = if up {
            found.iter().rposition(|each| key(each) < origin)
        } else {
            found.iter().position(|each| key(each) > origin)
        };
        let (index, wrapped) = match ahead {
            Some(index) => (Some(index), false),
            None if found.is_empty() => (None, false),
            None if up => (Some(found.len() - 1), true),
            None => (Some(0), true),
        };
        let total = found.len() as u32;
        let note = match index {
            None => Some("no match".to_owned()),
            Some(_) if wrapped && total > 1 => Some(if up {
                "search wrapped to the bottom".to_owned()
            } else {
                "search wrapped to the top".to_owned()
            }),
            Some(_) => None,
        };
        find.matches = (index.map_or(0, |index| index as u32 + 1), total);
        let target = index.and_then(|index| found.get(index).copied());
        find.at = target.and_then(|(start, _)| self.term.track_grid_ref(Point::Screen(start)).ok());
        let anchor =
            target.and_then(|(start, _)| self.term.track_grid_ref(Point::Screen(start)).ok());
        let Some(copy) = self.copy.as_mut() else {
            return;
        };
        copy.find = Some(find);
        copy.note = note;
        let Some((_, end)) = target else {
            return;
        };
        copy.anchor = anchor;
        copy.lines = false;
        self.place_copy_cursor(end.x, end.y);
    }

    /// Where the matches of the search fall on the viewport, as cells to
    /// mark, but for the match the cursor is on, which the selection shows.
    fn visible_matches(&mut self) -> Vec<(u16, u16)> {
        let Some(mut find) = self.copy.as_mut().and_then(|copy| copy.find.take()) else {
            return Vec::new();
        };
        let current = find
            .at
            .as_ref()
            .and_then(|at| at.point(PointSpace::Screen).ok().flatten());
        let mut cells = Vec::new();
        let cols = self.size.0;
        let rows = u32::from(self.size.1);
        if let Ok(offset) = self.term.scrollbar().map(|bar| bar.offset as u32)
            && let Ok(snapshot) = find.search.snapshot(&mut self.term)
            && let Ok(matches) = snapshot.viewport_matches(&mut find.storage)
        {
            let term = snapshot.terminal();
            for each in matches {
                let (Ok(Some(start)), Ok(Some(end))) = (
                    term.point_from_grid_ref(&each.start(), PointSpace::Screen),
                    term.point_from_grid_ref(&each.end(), PointSpace::Screen),
                ) else {
                    continue;
                };
                if current == Some(start)
                    || (find.exact && text_between(term, start, end, cols) != find.needle)
                {
                    continue;
                }
                let mut at = (start.x, start.y);
                loop {
                    if at.1 >= offset && at.1 - offset < rows {
                        cells.push((at.0, (at.1 - offset) as u16));
                    }
                    if at == (end.x, end.y) {
                        break;
                    }
                    at = if at.0 + 1 < cols {
                        (at.0 + 1, at.1)
                    } else {
                        (0, at.1 + 1)
                    };
                    if at.1 > end.y {
                        break;
                    }
                }
            }
        }
        if let Some(copy) = self.copy.as_mut() {
            copy.find = Some(find);
        }
        cells
    }

    /// What copy mode tells the user: the search's place and count, and a
    /// note on the last key.
    fn copy_status(&self) -> CopyStatus {
        let Some(copy) = &self.copy else {
            return CopyStatus::default();
        };
        CopyStatus {
            matches: copy.find.as_ref().map(|find| find.matches),
            note: copy.note.clone(),
        }
    }

    /// The row of the shell prompt above or below the copy cursor, by the
    /// prompt marks (OSC 133) the shell sent. Without one there, the cursor
    /// stays and a note says why.
    fn prompt(&mut self, (_, y): (u16, u32), up: bool) -> Option<(u16, u32)> {
        let last = self.last_row();
        let prompt = |y: u32| {
            self.term
                .grid_ref(Point::Screen(PointCoordinate { x: 0, y }))
                .and_then(|grid| grid.row())
                .and_then(|row| row.semantic_prompt())
                .is_ok_and(|kind| kind == RowSemanticPrompt::Prompt)
        };
        let found = if up {
            (0..y).rev().find(|row| prompt(*row))
        } else {
            (y.saturating_add(1)..=last).find(|row| prompt(*row))
        };
        if let Some(row) = found {
            return Some((0, row));
        }
        let note = if (0..=last).any(prompt) {
            if up {
                "no prompt above"
            } else {
                "no prompt below"
            }
        } else {
            "no prompt marks: the shell sends none (OSC 133)"
        };
        if let Some(copy) = self.copy.as_mut() {
            copy.note = Some(note.to_owned());
        }
        None
    }

    /// The last row of the screen and scrollback, in screen rows.
    fn last_row(&self) -> u32 {
        let total = self
            .term
            .scrollbar()
            .map_or(u64::from(self.size.1), |bar| bar.total)
            .max(1);
        (total - 1) as u32
    }

    /// Where a motion takes the copy cursor.
    fn motion(&self, (x, y): (u16, u32), motion: CopyMotion) -> (u16, u32) {
        let bar = self.term.scrollbar().ok();
        let last = self.last_row();
        let page = bar.map_or(u64::from(self.size.1), |bar| bar.len).max(1) as u32;
        let right = self.size.0.saturating_sub(1);
        match motion {
            CopyMotion::Left => (x.saturating_sub(1), y),
            CopyMotion::Right => (x.saturating_add(1).min(right), y),
            CopyMotion::Up => (x, y.saturating_sub(1)),
            CopyMotion::Down => (x, (y + 1).min(last)),
            CopyMotion::PageUp => (x, y.saturating_sub(page)),
            CopyMotion::PageDown => (x, (y + page).min(last)),
            CopyMotion::HalfPageUp => (x, y.saturating_sub(page / 2)),
            CopyMotion::HalfPageDown => (x, (y + page / 2).min(last)),
            CopyMotion::Top => (0, 0),
            CopyMotion::Bottom => (0, last),
            CopyMotion::LineStart => (0, y),
            CopyMotion::LineEnd => {
                let end = (0..=right)
                    .rev()
                    .find(|col| self.class((*col, y), true) != Class::Blank)
                    .unwrap_or(0);
                (end, y)
            }
            CopyMotion::WordForward => self.word_forward((x, y), false),
            CopyMotion::BigWordForward => self.word_forward((x, y), true),
            CopyMotion::WordBack => self.word_back((x, y), false),
            CopyMotion::BigWordBack => self.word_back((x, y), true),
            CopyMotion::WordEnd => self.word_end((x, y), false),
            CopyMotion::BigWordEnd => self.word_end((x, y), true),
            // The holder finds prompts in `prompt`.
            CopyMotion::PreviousPrompt | CopyMotion::NextPrompt => (x, y),
        }
    }

    /// The start of the next word, or of the next WORD when `big`.
    fn word_forward(&self, from: (u16, u32), big: bool) -> (u16, u32) {
        let mut at = from;
        let class = self.class(at, big);
        // Past the rest of this word, then past the blanks after it.
        if class != Class::Blank {
            loop {
                let Some(next) = self.forward(at) else {
                    return at;
                };
                let broke = self.breaks(at, next);
                at = next;
                if broke || self.class(at, big) != class {
                    break;
                }
            }
        }
        while self.class(at, big) == Class::Blank {
            match self.forward(at) {
                Some(next) => at = next,
                None => return at,
            }
        }
        at
    }

    /// The end of this word or the next, or of a WORD when `big`.
    fn word_end(&self, from: (u16, u32), big: bool) -> (u16, u32) {
        let Some(mut at) = self.forward(from) else {
            return from;
        };
        while self.class(at, big) == Class::Blank {
            match self.forward(at) {
                Some(next) => at = next,
                None => return at,
            }
        }
        let class = self.class(at, big);
        while let Some(next) = self.forward(at) {
            if self.breaks(at, next) || self.class(next, big) != class {
                break;
            }
            at = next;
        }
        at
    }

    /// The start of this word or the one before, or of a WORD when `big`.
    fn word_back(&self, from: (u16, u32), big: bool) -> (u16, u32) {
        let Some(mut at) = self.back(from) else {
            return from;
        };
        while self.class(at, big) == Class::Blank {
            match self.back(at) {
                Some(previous) => at = previous,
                None => return at,
            }
        }
        let class = self.class(at, big);
        while let Some(previous) = self.back(at) {
            if self.breaks(previous, at) || self.class(previous, big) != class {
                break;
            }
            at = previous;
        }
        at
    }

    /// The cell after this one, on through the lines below.
    fn forward(&self, (x, y): (u16, u32)) -> Option<(u16, u32)> {
        if x < self.size.0.saturating_sub(1) {
            Some((x + 1, y))
        } else if y < self.last_row() {
            Some((0, y + 1))
        } else {
            None
        }
    }

    /// The cell before this one, on through the lines above.
    fn back(&self, (x, y): (u16, u32)) -> Option<(u16, u32)> {
        match (x, y) {
            (0, 0) => None,
            (0, y) => Some((self.size.0.saturating_sub(1), y - 1)),
            (x, y) => Some((x - 1, y)),
        }
    }

    /// Whether a line ends between two cells next to each other: one the
    /// pane did not soft-wrap, which ends a word as a blank does.
    fn breaks(&self, before: (u16, u32), after: (u16, u32)) -> bool {
        before.1 != after.1
            && self
                .term
                .grid_ref(Point::Screen(PointCoordinate { x: 0, y: before.1 }))
                .and_then(|grid| grid.row())
                .and_then(|row| row.is_wrapped())
                .is_ok_and(|wrapped| !wrapped)
    }

    /// What kind of character a cell holds, for the word motions: a blank,
    /// a word character or other punctuation, or, for a WORD, a blank or
    /// not. The second half of a wide character is the character.
    fn class(&self, (x, y): (u16, u32), big: bool) -> Class {
        let Ok(grid) = self.term.grid_ref(Point::Screen(PointCoordinate { x, y })) else {
            return Class::Blank;
        };
        let mut text = [' '; 8];
        let written = grid.graphemes(&mut text).unwrap_or(0);
        if written == 0 {
            let spacer = grid
                .cell()
                .and_then(|cell| cell.wide())
                .is_ok_and(|wide| wide == CellWide::SpacerTail);
            return match x {
                1.. if spacer => self.class((x - 1, y), big),
                _ => Class::Blank,
            };
        }
        let first = text[0];
        if first.is_whitespace() {
            Class::Blank
        } else if big || first.is_alphanumeric() || first == '_' {
            Class::Word
        } else {
            Class::Punctuation
        }
    }
}

/// The kinds of character the word motions tell apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Class {
    Blank,
    Word,
    Punctuation,
}

/// The text from one cell to another, both included, in screen rows, read
/// across the lines between them without line breaks, as a search matches.
fn text_between(
    term: &Terminal<'_, '_>,
    start: PointCoordinate,
    end: PointCoordinate,
    cols: u16,
) -> String {
    let mut text = String::new();
    let mut at = (start.x, start.y);
    loop {
        let mut buffer = [' '; 8];
        if let Ok(grid) = term.grid_ref(Point::Screen(PointCoordinate { x: at.0, y: at.1 })) {
            let written = grid.graphemes(&mut buffer).unwrap_or(0);
            let spacer = grid
                .cell()
                .and_then(|cell| cell.wide())
                .is_ok_and(|wide| wide == CellWide::SpacerTail);
            // A cell without text reads as a blank, as the search reads it,
            // but the second half of a wide character adds nothing.
            match written {
                0 if spacer => {}
                0 => text.push(' '),
                _ => text.extend(&buffer[..written.min(buffer.len())]),
            }
        }
        if at == (end.x, end.y) || at.1 > end.y || text.len() > 4096 {
            return text;
        }
        at = if at.0 + 1 < cols {
            (at.0 + 1, at.1)
        } else {
            (0, at.1 + 1)
        };
    }
}

/// The background a cell holds in place of text: a line or a screen
/// erased while a background was set keeps it in each cell, with no style.
fn content_background(raw: libghostty_vt::screen::Cell) -> Option<Colour> {
    match raw.content_tag().ok()? {
        CellContentTag::BgColorPalette => Some(Colour::Palette(raw.bg_color_palette().ok()?.0)),
        CellContentTag::BgColorRgb => {
            let rgb = raw.bg_color_rgb().ok()?;
            Some(Colour::Rgb {
                r: rgb.r,
                g: rgb.g,
                b: rgb.b,
            })
        }
        _ => None,
    }
}

fn colour(colour: StyleColor) -> Colour {
    match colour {
        StyleColor::None => Colour::Default,
        StyleColor::Palette(index) => Colour::Palette(index.0),
        StyleColor::Rgb(rgb) => Colour::Rgb {
            r: rgb.r,
            g: rgb.g,
            b: rgb.b,
        },
    }
}

fn attrs(style: &Style) -> Attrs {
    let mut attrs = Attrs::empty();
    attrs.set(Attrs::BOLD, style.bold);
    attrs.set(Attrs::DIM, style.faint);
    attrs.set(Attrs::ITALIC, style.italic);
    attrs.set(Attrs::BLINK, style.blink);
    attrs.set(Attrs::REVERSE, style.inverse);
    attrs.set(Attrs::HIDDEN, style.invisible);
    attrs.set(Attrs::STRIKE, style.strikethrough);
    attrs
}

fn underline(underline: GhosttyUnderline) -> Underline {
    match underline {
        GhosttyUnderline::None => Underline::None,
        GhosttyUnderline::Single => Underline::Single,
        GhosttyUnderline::Double => Underline::Double,
        GhosttyUnderline::Curly => Underline::Curly,
        GhosttyUnderline::Dotted => Underline::Dotted,
        GhosttyUnderline::Dashed => Underline::Dashed,
        _ => Underline::Single,
    }
}

fn hyperlink_at(term: &Terminal<'_, '_>, x: u16, y: u32) -> Option<String> {
    let cell = term
        .grid_ref(Point::Viewport(PointCoordinate { x, y }))
        .ok()?;
    let mut buf = vec![0_u8; 256];
    let len = match cell.hyperlink_uri(&mut buf) {
        Ok(len) => len,
        Err(libghostty_vt::Error::OutOfSpace { required }) if required > buf.len() => {
            buf.resize(required, 0);
            cell.hyperlink_uri(&mut buf).ok()?
        }
        Err(_) => return None,
    };
    buf.truncate(len);
    String::from_utf8(buf).ok()
}

/// The shape a pane chose. The engine's default style is the hollow block,
/// which no DECSCUSR selects, so it marks a pane that never chose one.
fn cursor_shape(style: Option<CursorVisualStyle>, blinking: bool) -> CursorShape {
    match (style, blinking) {
        (Some(CursorVisualStyle::Block), false) => CursorShape::Block,
        (Some(CursorVisualStyle::Block), true) => CursorShape::BlinkingBlock,
        (Some(CursorVisualStyle::Bar), false) => CursorShape::Beam,
        (Some(CursorVisualStyle::Bar), true) => CursorShape::BlinkingBeam,
        (Some(CursorVisualStyle::Underline), false) => CursorShape::Underline,
        (Some(CursorVisualStyle::Underline), true) => CursorShape::BlinkingUnderline,
        _ => CursorShape::Default,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn engine() -> Ghostty {
        Ghostty::new(
            Geometry {
                cols: 20,
                rows: 5,
                scrollback_lines: 100,
            },
            Box::new(std::io::sink()),
        )
        .expect("the engine starts")
    }

    fn text(view: &View, row: usize) -> String {
        view.rows[row]
            .cells
            .iter()
            .map(|cell| cell.text.as_str())
            .collect()
    }

    /// Twenty numbered lines on a five-row screen, so most are scrollback.
    fn scrolled() -> Ghostty {
        let mut engine = engine();
        for n in 1..=20 {
            engine.advance(format!("line {n:02} word\r\n").as_bytes());
        }
        engine
    }

    #[test]
    fn copy_mode_moves_into_scrollback_and_copies_a_selection() {
        let mut engine = scrolled();
        engine.copy(CopyAction::Enter);
        // The cursor starts on the empty last line; up three lands on line 18.
        for _ in 0..3 {
            engine.copy(CopyAction::Move(CopyMotion::Up));
        }
        engine.copy(CopyAction::Select);
        engine.copy(CopyAction::Move(CopyMotion::LineEnd));
        let view = engine.view();
        assert!(
            view.rows
                .iter()
                .any(|row| row.cells[0].attrs.contains(Attrs::REVERSE))
        );
        assert_eq!(
            engine.copy(CopyAction::Yank).as_deref(),
            Some("line 18 word")
        );
        assert!(!engine.in_copy_mode());
    }

    #[test]
    fn copy_mode_search_puts_the_cursor_on_the_match_in_scrollback() {
        let mut engine = scrolled();
        engine.copy(CopyAction::Search("line 03".to_owned()));
        let view = engine.view();
        assert!(
            view.rows
                .iter()
                .any(|row| text_of(row).starts_with("line 03")),
            "the viewport scrolled to the match"
        );
        assert_eq!(engine.copy(CopyAction::Yank).as_deref(), Some("line 03"));
    }

    #[test]
    fn copy_mode_search_finds_matches_deep_in_a_long_scrollback() {
        let mut engine = Ghostty::new(
            Geometry {
                cols: 20,
                rows: 5,
                scrollback_lines: 10_000,
            },
            Box::new(std::io::sink()),
        )
        .expect("the engine starts");
        for n in 1..=5000 {
            engine.advance(format!("n {n}\r\n").as_bytes());
        }
        // The line under the copy cursor.
        let current = |engine: &mut Ghostty| {
            let view = engine.view();
            text_of(&view.rows[usize::from(view.cursor.row)])
                .trim_end()
                .to_owned()
        };
        for needle in ["n 4500", "n 1234", "n 3000"] {
            engine.copy(CopyAction::Search(needle.to_owned()));
            assert_eq!(current(&mut engine), needle);
        }
        // `n` and `N` reach the older and newer matches too.
        engine.copy(CopyAction::Search("n 12".to_owned()));
        let first = current(&mut engine);
        engine.copy(CopyAction::Next);
        let second = current(&mut engine);
        assert!(first.starts_with("n 12") && second.starts_with("n 12"));
        assert_ne!(first, second);
        engine.copy(CopyAction::Previous);
        assert_eq!(current(&mut engine), first);
    }

    #[test]
    fn copy_mode_holds_the_view_still_while_output_runs() {
        let mut engine = scrolled();
        let top = |engine: &mut Ghostty| text_of(&engine.view().rows[0]);
        let before = top(&mut engine);
        engine.copy(CopyAction::Enter);
        engine.copy(CopyAction::Move(CopyMotion::Up));
        engine.copy(CopyAction::SelectLine);
        for n in 21..=40 {
            engine.advance(format!("line {n:02} word\r\n").as_bytes());
        }
        assert_eq!(top(&mut engine), before, "the view moved under copy mode");
        assert!(engine.viewport().up > 0, "the badge counts the new lines");
        assert_eq!(
            engine.copy(CopyAction::Yank).as_deref(),
            Some("line 20 word")
        );
        // Out of copy mode the view follows the output again.
        engine.advance(b"line 41 word\r\n");
        assert!(top(&mut engine).starts_with("line 38"));
    }

    #[test]
    fn words_and_line_ends_move_the_copy_cursor() {
        let mut engine = scrolled();
        engine.copy(CopyAction::Enter);
        engine.copy(CopyAction::Move(CopyMotion::Up));
        engine.copy(CopyAction::Select);
        engine.copy(CopyAction::Move(CopyMotion::WordForward));
        engine.copy(CopyAction::Move(CopyMotion::WordForward));
        engine.copy(CopyAction::Move(CopyMotion::Right));
        // "line 20 word": two words on is the "w" of "word", one right is the
        // "o", and the selection holds the cell under the cursor.
        assert_eq!(engine.copy(CopyAction::Yank).as_deref(), Some("line 20 wo"));
    }

    /// Where the copy cursor is, in screen rows.
    fn at(engine: &Ghostty) -> (u16, u32) {
        engine.copy_point().expect("copy mode is open")
    }

    fn walk(engine: &mut Ghostty, motion: CopyMotion, times: usize) {
        for _ in 0..times {
            engine.copy(CopyAction::Move(motion));
        }
    }

    #[test]
    fn a_line_selection_takes_whole_lines_up_and_down() {
        for (first, then) in [
            (CopyMotion::Up, CopyMotion::Left),
            (CopyMotion::Down, CopyMotion::Right),
        ] {
            let mut engine = scrolled();
            engine.copy(CopyAction::Enter);
            // Up from the empty last line: three lands on line 18, five on
            // line 16.
            let start = if first == CopyMotion::Up { 3 } else { 5 };
            walk(&mut engine, CopyMotion::Up, start);
            walk(&mut engine, CopyMotion::Right, 3);
            engine.copy(CopyAction::SelectLine);
            walk(&mut engine, first, 2);
            walk(&mut engine, then, 2);
            let view = engine.view();
            let marked: Vec<String> = view
                .rows
                .iter()
                .filter(|row| {
                    row.cells
                        .iter()
                        .all(|cell| cell.attrs.contains(Attrs::REVERSE))
                })
                .map(|row| text_of(row).trim_end().to_owned())
                .collect();
            assert_eq!(
                marked,
                ["line 16 word", "line 17 word", "line 18 word"],
                "{first:?}"
            );
            assert_eq!(
                engine.copy(CopyAction::Yank).as_deref(),
                Some("line 16 word\nline 17 word\nline 18 word"),
                "{first:?}"
            );
        }
    }

    #[test]
    fn a_line_selection_takes_a_soft_wrapped_line_whole() {
        let mut engine = engine();
        engine.advance(b"abcdefghijklmnopqrstuvwxyz0123\r\nnext\r\n");
        engine.copy(CopyAction::Enter);
        // Up three from the empty line: the second half of the long line.
        walk(&mut engine, CopyMotion::Up, 2);
        engine.copy(CopyAction::SelectLine);
        assert_eq!(
            engine.copy(CopyAction::Yank).as_deref(),
            Some("abcdefghijklmnopqrstuvwxyz0123")
        );
    }

    #[test]
    fn v_and_shift_v_switch_a_selection_between_lines_and_cells() {
        let mut engine = scrolled();
        engine.copy(CopyAction::Enter);
        walk(&mut engine, CopyMotion::Up, 2);
        engine.copy(CopyAction::SelectLine);
        engine.copy(CopyAction::Select);
        walk(&mut engine, CopyMotion::Right, 3);
        assert_eq!(engine.copy(CopyAction::Yank).as_deref(), Some("line"));

        engine.copy(CopyAction::Enter);
        engine.copy(CopyAction::SelectLine);
        engine.copy(CopyAction::SelectLine);
        assert_eq!(engine.copy(CopyAction::Yank), None, "V twice drops it");
    }

    /// The text of the line the copy cursor is on.
    fn current_line(engine: &mut Ghostty) -> String {
        let view = engine.view();
        text_of(&view.rows[usize::from(view.cursor.row)])
            .trim_end()
            .to_owned()
    }

    #[test]
    fn a_search_goes_up_or_down_and_n_follows_it() {
        let mut engine = scrolled();
        engine.copy(CopyAction::Enter);
        // Up from the bottom, "line 1" is nearest on line 19.
        engine.copy(CopyAction::Search("line 1".to_owned()));
        assert_eq!(current_line(&mut engine), "line 19 word");
        assert_eq!(engine.view().copy.matches, Some((10, 10)));
        engine.copy(CopyAction::Next);
        assert_eq!(current_line(&mut engine), "line 18 word");
        assert_eq!(engine.view().copy.matches, Some((9, 10)));
        engine.copy(CopyAction::Previous);
        assert_eq!(current_line(&mut engine), "line 19 word");

        // Down from line 19, the next "line 0" is past the end: the search
        // wraps to the top and says so.
        engine.copy(CopyAction::SearchDown("line 0".to_owned()));
        assert_eq!(current_line(&mut engine), "line 01 word");
        let status = engine.view().copy;
        assert_eq!(status.matches, Some((1, 9)));
        assert_eq!(status.note.as_deref(), Some("search wrapped to the top"));
        engine.copy(CopyAction::Next);
        assert_eq!(current_line(&mut engine), "line 02 word");
        assert_eq!(engine.view().copy.note, None);
        engine.copy(CopyAction::Previous);
        assert_eq!(current_line(&mut engine), "line 01 word");
        assert_eq!(engine.copy(CopyAction::Yank).as_deref(), Some("line 0"));
    }

    #[test]
    fn a_search_from_a_moved_cursor_starts_there() {
        let mut engine = scrolled();
        engine.copy(CopyAction::Enter);
        engine.copy(CopyAction::Search("word".to_owned()));
        assert_eq!(current_line(&mut engine), "line 20 word");
        walk(&mut engine, CopyMotion::Up, 10);
        assert_eq!(engine.view().copy.matches, Some((0, 20)));
        // The cursor is past line 10's "word", so up finds that one first.
        engine.copy(CopyAction::Next);
        assert_eq!(current_line(&mut engine), "line 10 word");
        engine.copy(CopyAction::Move(CopyMotion::LineStart));
        engine.copy(CopyAction::Next);
        assert_eq!(current_line(&mut engine), "line 09 word");
    }

    #[test]
    fn a_search_with_a_capital_letter_keeps_its_case() {
        let mut engine = engine();
        engine.advance(b"Foo foo FOO fOO\r\n");
        engine.copy(CopyAction::Enter);
        engine.copy(CopyAction::Search("foo".to_owned()));
        assert_eq!(engine.view().copy.matches.map(|(_, total)| total), Some(4));
        engine.copy(CopyAction::Search("Foo".to_owned()));
        assert_eq!(engine.view().copy.matches, Some((1, 1)));
        engine.copy(CopyAction::Next);
        assert_eq!(engine.view().copy.matches, Some((1, 1)));
        assert_eq!(engine.copy(CopyAction::Yank).as_deref(), Some("Foo"));

        engine.copy(CopyAction::Search("fOO".to_owned()));
        assert_eq!(engine.copy(CopyAction::Yank).as_deref(), Some("fOO"));

        // Blanks and wide characters in the needle match as they show.
        engine.advance("Foo  漢字 Bar\r\nfoo  漢字 bar\r\n".as_bytes());
        engine.copy(CopyAction::Search("o  漢字 B".to_owned()));
        assert_eq!(engine.view().copy.matches, Some((1, 1)));
        assert_eq!(engine.copy(CopyAction::Yank).as_deref(), Some("o  漢字 B"));
        // So do cells the pane skipped over, which hold no text.
        engine.advance(b"Gap\x1b[2Cend gap\x1b[2Cend\r\n");
        engine.copy(CopyAction::Search("Gap  e".to_owned()));
        assert_eq!(engine.view().copy.matches, Some((1, 1)));
    }

    #[test]
    fn a_search_that_finds_nothing_says_so_and_leaves_the_cursor() {
        let mut engine = scrolled();
        engine.copy(CopyAction::Enter);
        walk(&mut engine, CopyMotion::Up, 2);
        let before = at(&engine);
        engine.copy(CopyAction::Search("nowhere".to_owned()));
        let status = engine.view().copy;
        assert_eq!(status.matches, Some((0, 0)));
        assert_eq!(status.line(), "no match");
        assert_eq!(at(&engine), before);
        engine.copy(CopyAction::Move(CopyMotion::Up));
        assert_eq!(engine.view().copy.note, None, "a note lasts one key");
        engine.copy(CopyAction::Exit);
        assert_eq!(engine.view().copy, CopyStatus::default());
    }

    #[test]
    fn the_other_matches_on_the_screen_are_marked() {
        let mut engine = scrolled();
        engine.copy(CopyAction::Enter);
        engine.copy(CopyAction::Search("word".to_owned()));
        let view = engine.view();
        let marked = |row: &Row| {
            row.cells
                .iter()
                .filter(|cell| cell.bg == Colour::Palette(3))
                .count()
        };
        let rows: Vec<usize> = view.rows.iter().map(marked).collect();
        // Lines 17 to 19 show their "word" marked; line 20's is the one the
        // cursor is on, which the selection shows.
        assert_eq!(rows, [4, 4, 4, 0, 0]);
        assert!(view.rows[3].cells[8].attrs.contains(Attrs::REVERSE));
    }

    #[test]
    fn word_motions_tell_words_from_punctuation_and_words_from_blanks() {
        let mut engine = engine();
        engine.advance(b"ab.cd ef-gh  ij\r\n");
        engine.copy(CopyAction::Enter);
        engine.copy(CopyAction::Move(CopyMotion::Up));
        let mut stops = |motion: CopyMotion, from: u16, times: usize| {
            engine.copy(CopyAction::Move(CopyMotion::LineStart));
            walk(&mut engine, CopyMotion::Right, usize::from(from));
            (0..times)
                .map(|_| {
                    engine.copy(CopyAction::Move(motion));
                    at(&engine).0
                })
                .collect::<Vec<u16>>()
        };
        assert_eq!(stops(CopyMotion::WordForward, 0, 4), [2, 3, 6, 8]);
        assert_eq!(stops(CopyMotion::WordEnd, 0, 4), [1, 2, 4, 7]);
        assert_eq!(stops(CopyMotion::BigWordForward, 0, 2), [6, 13]);
        assert_eq!(stops(CopyMotion::BigWordEnd, 0, 3), [4, 10, 14]);
        assert_eq!(stops(CopyMotion::BigWordBack, 14, 3), [13, 6, 0]);
        assert_eq!(stops(CopyMotion::WordBack, 10, 3), [9, 8, 6]);
    }

    #[test]
    fn a_word_motion_crosses_to_the_next_line_and_stops_at_a_line_end() {
        let mut engine = engine();
        engine.advance(b"one two\r\nthree\r\n");
        engine.copy(CopyAction::Enter);
        walk(&mut engine, CopyMotion::Up, 2);
        walk(&mut engine, CopyMotion::Right, 4);
        let line = at(&engine).1;
        engine.copy(CopyAction::Move(CopyMotion::WordEnd));
        assert_eq!(at(&engine), (6, line));
        engine.copy(CopyAction::Move(CopyMotion::WordEnd));
        assert_eq!(at(&engine), (4, line + 1), "on to the end of three");
        engine.copy(CopyAction::Move(CopyMotion::BigWordBack));
        assert_eq!(at(&engine), (0, line + 1));
        engine.copy(CopyAction::Move(CopyMotion::BigWordBack));
        assert_eq!(at(&engine), (4, line));
    }

    /// A shell that marks its prompts and commands with OSC 133.
    fn shell() -> Ghostty {
        let mut engine = engine();
        for command in ["one", "two", "three"] {
            engine.advance(
                format!(
                    "\x1b]133;A\x07$ \x1b]133;B\x07echo {command}\r\n\x1b]133;C\x07{command}\r\n\x1b]133;D;0\x07"
                )
                .as_bytes(),
            );
        }
        engine.advance(b"\x1b]133;A\x07$ \x1b]133;B\x07");
        engine
    }

    #[test]
    fn prompt_keys_jump_between_the_prompts_the_shell_marks() {
        let mut engine = shell();
        engine.copy(CopyAction::Enter);
        engine.copy(CopyAction::Move(CopyMotion::PreviousPrompt));
        assert_eq!(current_line(&mut engine), "$ echo three");
        assert_eq!(at(&engine).0, 0);
        engine.copy(CopyAction::Move(CopyMotion::PreviousPrompt));
        assert_eq!(current_line(&mut engine), "$ echo two");
        engine.copy(CopyAction::Move(CopyMotion::Down));
        engine.copy(CopyAction::Move(CopyMotion::NextPrompt));
        assert_eq!(current_line(&mut engine), "$ echo three");
        engine.copy(CopyAction::Move(CopyMotion::NextPrompt));
        assert_eq!(current_line(&mut engine), "$");
        engine.copy(CopyAction::Move(CopyMotion::NextPrompt));
        assert_eq!(current_line(&mut engine), "$");
        assert_eq!(engine.view().copy.note.as_deref(), Some("no prompt below"));
    }

    #[test]
    fn prompt_keys_in_a_shell_without_prompt_marks_stay_and_say_why() {
        let mut engine = scrolled();
        engine.copy(CopyAction::Enter);
        walk(&mut engine, CopyMotion::Up, 3);
        let before = at(&engine);
        engine.copy(CopyAction::Move(CopyMotion::PreviousPrompt));
        assert_eq!(at(&engine), before);
        assert_eq!(
            engine.view().copy.note.as_deref(),
            Some("no prompt marks: the shell sends none (OSC 133)")
        );
    }

    #[test]
    fn leaving_copy_mode_goes_back_to_where_the_wheel_had_scrolled() {
        for leave in [CopyAction::Exit, CopyAction::Yank] {
            let mut engine = scrolled();
            engine.scroll(-6);
            let rows = engine.view().rows;
            engine.copy(CopyAction::Enter);
            walk(&mut engine, CopyMotion::PageUp, 2);
            engine.copy(CopyAction::Select);
            assert_ne!(engine.view().rows, rows);
            engine.copy(leave.clone());
            assert!(!engine.in_copy_mode());
            assert_eq!(engine.viewport().up, 6, "{leave:?}");
            assert_eq!(engine.view().rows, rows, "{leave:?}");
        }
        // Copy mode opened on the live screen leaves to it.
        let mut engine = scrolled();
        engine.copy(CopyAction::Enter);
        walk(&mut engine, CopyMotion::PageUp, 2);
        engine.copy(CopyAction::Exit);
        assert_eq!(engine.viewport().up, 0);
        assert!(!engine.scrolled());
        // A pane no client sees goes back to the live screen all the same.
        let mut engine = scrolled();
        engine.scroll(-6);
        engine.copy(CopyAction::Enter);
        engine.release();
        assert!(!engine.in_copy_mode() && !engine.scrolled());
    }

    #[test]
    fn a_checkpoint_and_its_log_restore_screen_and_scrollback() {
        let mut engine = scrolled();
        let checkpoint = engine.encode_snapshot().expect("a snapshot");
        let later = b"\x1b[1mafter the checkpoint\x1b[0m\r\n";
        engine.advance(later);
        let mut restored = Ghostty::restore(
            Geometry {
                cols: 20,
                rows: 5,
                scrollback_lines: 100,
            },
            Box::new(std::io::sink()),
            &checkpoint,
            &[Entry::Output(later.to_vec())],
        )
        .expect("a restore");
        assert_eq!(restored.view().rows, engine.view().rows);
        // The scrollback came back too: line 01 is still there to copy.
        restored.copy(CopyAction::Search("line 01".to_owned()));
        assert_eq!(restored.copy(CopyAction::Yank).as_deref(), Some("line 01"));
    }

    #[test]
    fn a_gap_in_the_log_shows_where_output_went_missing() {
        let mut engine = engine();
        let checkpoint = engine.encode_snapshot().expect("a snapshot");
        let mut restored = Ghostty::restore(
            Geometry {
                cols: 30,
                rows: 5,
                scrollback_lines: 100,
            },
            Box::new(std::io::sink()),
            &checkpoint,
            &[Entry::Output(b"before".to_vec()), Entry::Gap],
        )
        .expect("a restore");
        let view = restored.view();
        assert!(
            view.rows
                .iter()
                .any(|row| text_of(row).contains("output missing"))
        );
    }

    #[test]
    fn a_pane_of_usual_width_keeps_thousands_of_lines() {
        let cols = 120;
        let mut engine = Ghostty::new(
            Geometry {
                cols,
                rows: 40,
                scrollback_lines: crate::session::lines(tuning::PANE_SCROLLBACK_BYTES, cols),
            },
            Box::new(std::io::sink()),
        )
        .expect("the engine starts");
        let line = "x".repeat(usize::from(cols) - 10);
        for n in 0..5000 {
            engine.advance(format!("{n:06} {line}\r\n").as_bytes());
        }
        assert!(engine.scrollback() >= 4500, "{}", engine.scrollback());
        for n in 5000..15000 {
            engine.advance(format!("\x1b[1m{n:06}\x1b[0m {line}\r\n").as_bytes());
        }
        // The line limit stops it near Zellij's ten thousand, and the
        // snapshot a checkpoint writes stays well inside the disk cap.
        let kept = engine.scrollback();
        assert!((9000..=11000).contains(&kept), "{kept}");
        let snapshot = engine.encode_snapshot().expect("a snapshot");
        assert!(
            snapshot.len() < tuning::HISTORY_DISK_BYTES / 2,
            "{}",
            snapshot.len()
        );
    }

    #[test]
    fn a_restored_pane_keeps_the_same_scrollback_limits() {
        let geometry = Geometry {
            cols: 120,
            rows: 40,
            scrollback_lines: 10_000,
        };
        let mut engine = Ghostty::new(geometry, Box::new(std::io::sink())).expect("starts");
        for n in 0..3000 {
            engine.advance(format!("line {n}\r\n").as_bytes());
        }
        let checkpoint = engine.encode_snapshot().expect("a snapshot");
        let mut restored = Ghostty::restore(geometry, Box::new(std::io::sink()), &checkpoint, &[])
            .expect("restore");
        assert_eq!(restored.scrollback(), engine.scrollback());
        assert_eq!(
            restored.term.scrollback_max_bytes().ok().flatten(),
            Some(tuning::PANE_SCROLLBACK_BYTES)
        );
        for n in 0..3000 {
            restored.advance(format!("more {n}\r\n").as_bytes());
        }
        assert!(restored.scrollback() >= 5500, "{}", restored.scrollback());
    }

    #[test]
    fn synchronized_output_holds_until_the_pane_ends_it_or_the_holder_does() {
        let mut engine = engine();
        assert!(!engine.holding());
        engine.advance(b"\x1b[?2026hhalf");
        assert!(engine.holding());
        engine.advance(b" drawn\x1b[?2026l");
        assert!(!engine.holding());
        engine.advance(b"\x1b[?2026h");
        engine.end_hold();
        assert!(!engine.holding());
    }

    fn text_of(row: &Row) -> String {
        row.cells.iter().map(|cell| cell.text.as_str()).collect()
    }

    #[test]
    fn plain_text_lands_in_the_grid() {
        let mut engine = engine();
        engine.advance(b"hello");
        let view = engine.view();
        assert_eq!(text(&view, 0).trim_end(), "hello");
        assert_eq!(view.cursor.col, 5);
    }

    #[test]
    fn sgr_attributes_and_truecolor_reach_the_cells() {
        let mut engine = engine();
        engine.advance(b"\x1b[1;4;38;2;10;20;30ma\x1b[0m");
        let view = engine.view();
        let cell = &view.rows[0].cells[0];
        assert_eq!(cell.text, "a");
        assert!(cell.attrs.contains(Attrs::BOLD));
        assert_eq!(cell.underline, Underline::Single);
        assert_eq!(
            cell.fg,
            Colour::Rgb {
                r: 10,
                g: 20,
                b: 30
            }
        );
    }

    #[test]
    fn mouse_tracking_and_kitty_flags_are_reported() {
        let mut engine = engine();
        engine.advance(b"\x1b[?1002h\x1b[>1u");
        let modes = engine.modes();
        assert_eq!(modes.mouse, MouseMode::Drag);
        assert!(modes.kitty_keyboard & 1 != 0);
    }

    #[test]
    fn a_wide_grapheme_takes_two_cells() {
        let mut engine = engine();
        engine.advance("字".as_bytes());
        let view = engine.view();
        assert_eq!(view.rows[0].cells[0].text, "字");
        assert_eq!(view.rows[0].cells[1].text, "");
        assert_eq!(view.cursor.col, 2);
    }

    #[test]
    fn clustered_emoji_take_the_two_columns_programs_give_them() {
        for emoji in [
            "\u{2764}\u{fe0f}",
            "\u{1f1eb}\u{1f1f7}",
            "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}",
        ] {
            for restored in [false, true] {
                let mut engine = engine();
                // A checkpoint from a build that did not cluster restores
                // into an engine that does; a full reset keeps it.
                engine.advance(b"\x1b[?2027l");
                if restored {
                    let checkpoint = engine.encode_snapshot().expect("a checkpoint");
                    engine = Ghostty::restore(
                        Geometry {
                            cols: 20,
                            rows: 5,
                            scrollback_lines: 100,
                        },
                        Box::new(std::io::sink()),
                        &checkpoint,
                        &[],
                    )
                    .expect("restores");
                }
                engine.advance(b"\x1bc");
                engine.advance(format!("a{emoji}b").as_bytes());
                let view = engine.view();
                let cells: Vec<&str> = view.rows[0].cells[..4]
                    .iter()
                    .map(|cell| cell.text.as_str())
                    .collect();
                assert_eq!(
                    cells,
                    ["a", emoji, "", "b"],
                    "{emoji:?}, restored {restored}"
                );
                assert_eq!(view.cursor.col, 4);
            }
        }
    }

    #[test]
    fn the_cursor_shows_the_shape_and_blink_the_pane_chose() {
        let mut engine = engine();
        assert_eq!(engine.view().cursor.shape, CursorShape::Default);
        for (asked, shape) in [
            ("5", CursorShape::BlinkingBeam),
            ("6", CursorShape::Beam),
            ("1", CursorShape::BlinkingBlock),
            ("2", CursorShape::Block),
            ("3", CursorShape::BlinkingUnderline),
            ("4", CursorShape::Underline),
            ("0", CursorShape::Default),
        ] {
            engine.advance(format!("\x1b[{asked} q").as_bytes());
            assert_eq!(engine.view().cursor.shape, shape, "CSI {asked} SP q");
        }
    }

    #[test]
    fn a_full_reset_gives_the_cursor_back_its_default_shape() {
        let mut engine = engine();
        engine.advance(b"\x1b[6 q\x1bc");
        assert_eq!(engine.view().cursor.shape, CursorShape::Default);
    }

    #[test]
    fn a_restored_pane_keeps_the_cursor_shape_it_chose_or_its_default() {
        let geometry = Geometry {
            cols: 20,
            rows: 5,
            scrollback_lines: 100,
        };
        let restored = |bytes: &[u8]| {
            let mut engine = engine();
            engine.advance(bytes);
            let checkpoint = engine.encode_snapshot().expect("a checkpoint");
            Ghostty::restore(geometry, Box::new(std::io::sink()), &checkpoint, &[])
                .expect("the engine restores")
                .view()
                .cursor
                .shape
        };
        assert_eq!(restored(b"\x1b[5 q"), CursorShape::BlinkingBeam);
        assert_eq!(restored(b"x"), CursorShape::Default);
    }

    #[test]
    fn a_pane_that_asks_for_the_cursor_style_hears_a_block() {
        #[derive(Clone)]
        struct Sink(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);
        impl Write for Sink {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let out = Sink(std::sync::Arc::default());
        let mut engine = Ghostty::new(
            Geometry {
                cols: 20,
                rows: 5,
                scrollback_lines: 100,
            },
            Box::new(out.clone()),
        )
        .unwrap();
        engine.advance(b"\x1bP$q q\x1b\\");
        let answer = String::from_utf8(out.0.lock().unwrap().clone()).unwrap();
        assert!(answer.ends_with(" q\x1b\\"), "{answer:?}");
        assert!(
            answer.contains("$r1 q") || answer.contains("$r2 q"),
            "{answer:?}"
        );
    }

    #[test]
    fn a_cursor_scrolled_out_of_the_viewport_is_hidden() {
        let mut engine = scrolled();
        assert!(engine.view().cursor.visible);
        engine.term.scroll_viewport(ScrollViewport::Delta(-5));
        assert!(!engine.view().cursor.visible);
    }

    #[test]
    fn the_wheel_scrolls_the_viewport_into_history_without_copy_mode() {
        let mut engine = scrolled();
        assert_eq!(engine.viewport().up, 0);
        assert!(!engine.scroll(3), "down at the bottom does nothing");
        assert!(engine.scroll(-3));
        assert!(!engine.in_copy_mode());
        let view = engine.view();
        assert_eq!(view.viewport.up, 3);
        // The screen showed lines 17 to 20 above an empty line; three lines
        // up, line 14 is on top.
        assert_eq!(text_of(&view.rows[0]).trim_end(), "line 14 word");
        assert!(
            !view.cursor.visible,
            "the live cursor is below the viewport"
        );
        assert!(engine.scroll(2));
        assert_eq!(engine.viewport().up, 1);
        assert!(engine.scroll(3), "down past the bottom stops there");
        assert_eq!(engine.viewport().up, 0);
        assert!(!engine.scrolled());
        assert!(!engine.scroll(3));
    }

    #[test]
    fn output_leaves_a_scrolled_viewport_on_its_text() {
        let mut engine = scrolled();
        engine.scroll(-6);
        let top = text_of(&engine.view().rows[0]);
        for n in 21..=24 {
            engine.advance(format!("line {n:02} word\r\n").as_bytes());
        }
        let view = engine.view();
        assert_eq!(
            text_of(&view.rows[0]),
            top,
            "the viewport stays on its text"
        );
        assert_eq!(view.viewport.up, 10);
    }

    #[test]
    fn a_key_snaps_the_viewport_back_unless_copy_mode_holds_it() {
        let mut engine = scrolled();
        assert!(!engine.snap(), "nothing to snap at the bottom");
        engine.scroll(-4);
        assert!(engine.snap());
        assert_eq!(engine.viewport().up, 0);
        assert!(engine.view().cursor.visible);

        engine.copy(CopyAction::Enter);
        engine.copy(CopyAction::Move(CopyMotion::PageUp));
        let up = engine.viewport().up;
        assert!(up > 0);
        assert!(!engine.snap(), "copy mode keeps its viewport");
        assert_eq!(engine.viewport().up, up);
        engine.copy(CopyAction::Exit);
        assert_eq!(engine.viewport().up, 0);
    }

    #[test]
    fn copy_mode_opened_in_a_scrolled_viewport_starts_where_the_user_reads() {
        let mut engine = scrolled();
        engine.scroll(-6);
        let rows = engine.view().rows;
        engine.copy(CopyAction::Enter);
        let view = engine.view();
        assert_eq!(view.rows, rows, "the viewport stays");
        assert!(view.cursor.visible);
        assert_eq!((view.cursor.col, view.cursor.row), (0, 4));
        engine.copy(CopyAction::Select);
        engine.copy(CopyAction::Move(CopyMotion::LineEnd));
        assert_eq!(
            engine.copy(CopyAction::Yank).as_deref(),
            Some(text_of(&rows[4]).trim_end())
        );
    }

    #[test]
    fn the_live_view_shows_the_screen_and_keeps_the_viewport() {
        let mut engine = scrolled();
        let live = engine.view().rows;
        engine.scroll(-8);
        assert_ne!(engine.view().rows, live);
        assert_eq!(engine.live_view().rows, live);
        assert_eq!(engine.viewport().up, 8);
    }

    #[test]
    fn the_alternate_screen_has_no_history_to_scroll_and_reports_alternate_scroll() {
        let mut engine = scrolled();
        assert!(engine.viewport().alternate_scroll, "on by default");
        engine.advance(b"\x1b[?1049h");
        assert!(!engine.scroll(-3));
        assert_eq!(engine.viewport().up, 0);
        engine.advance(b"\x1b[?1007l");
        assert!(!engine.viewport().alternate_scroll);
        engine.advance(b"\x1b[?1007h");
        assert!(engine.viewport().alternate_scroll);
    }

    #[test]
    fn a_line_erased_with_a_background_keeps_it_in_every_cell() {
        let mut engine = engine();
        engine.advance(b"\x1b[41mab\x1b[K\x1b[0m");
        let view = engine.view();
        let red = Colour::Palette(1);
        assert_eq!(view.rows[0].cells[0].bg, red, "a written cell");
        assert_eq!(view.rows[0].cells[10].bg, red, "an erased cell");
    }

    #[test]
    fn a_pane_reports_the_colours_it_was_given_and_their_change() {
        #[derive(Clone)]
        struct Sink(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);
        impl Write for Sink {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let out = Sink(std::sync::Arc::default());
        let taken = || String::from_utf8(std::mem::take(&mut *out.0.lock().unwrap())).unwrap();
        let mut engine = Ghostty::new(
            Geometry {
                cols: 20,
                rows: 5,
                scrollback_lines: 100,
            },
            Box::new(out.clone()),
        )
        .unwrap();
        let paper = Rgb::hex(0xF4F1EA);
        let ink = Rgb::hex(0x2B2B2B);
        engine.set_colours(paper, ink);
        engine.advance(b"\x1b]11;?\x07\x1b[?996n");
        let answer = taken();
        assert!(answer.contains("]11;rgb:f4f4/f1f1/eaea"), "{answer:?}");
        assert!(answer.ends_with("\x1b[?997;2n"), "light paper: {answer:?}");

        engine.advance(b"\x1b[?2031h");
        engine.set_colours(ink, paper);
        assert_eq!(
            taken(),
            "\x1b[?997;1n",
            "a program that asked hears of the change"
        );
        engine.set_colours(ink, paper);
        assert_eq!(taken(), "", "the same colours report nothing");
    }
}
