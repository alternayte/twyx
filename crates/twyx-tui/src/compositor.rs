//! Builds one screen from the client's tab: the panes where the layout puts
//! them, their frames, the tab bar, the status bar and the hint bar.
//!
//! The layout is placed at the leaseholder's tab area. A client with another
//! size shows it from the top left corner, cropped or padded.

use std::collections::{BTreeSet, HashMap};

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier};
use ratatui::widgets::Widget;
use twyx_core::inbox::most_urgent;
use twyx_core::keys::{Command, Keymap, Mode};
use twyx_core::layout::{Cells, Content, Fractions, Leaf, LeafId, Placed, frame_title};
use twyx_core::pane::PaneId;
use twyx_core::theme::{AgentState, RULES, SPACE, Tone};
use twyx_core::tuning::ONE_PANE_COLS;
use twyx_protocol::client::{
    InboxItem, Launch, Overview, PaneInfo, PaneState, TabInfo, WorkspaceInfo, leaf_name,
};
use twyx_protocol::grid::{Attrs, Cell, Colour, Cursor, CursorShape, Underline};
use twyx_protocol::palette::Listed;
use twyx_protocol::position::{Label, Position};
use twyx_protocol::sidebar::Row;
use twyx_protocol::view::View;

use crate::chrome::Pen;
use crate::chrome::bars::{HintBar, Slot, StatusBar, Tab, TabBar, put as put_text, slots};
use crate::chrome::frames::{Frame, Frames};
use crate::chrome::sidebar::Sidebar;
use crate::document::{DocumentView, Documents, Tops};
use crate::emitter::{Grid, width};
use crate::mouse::Selection;
use crate::overlay::Overlay;
use crate::review::{ReviewView, Reviews};

/// A buffer cell no widget wrote: the cell below shows through.
const UNTOUCHED: &str = "\u{0}";

/// Rows the chrome takes: the tab bar above the panes, the status bar below.
pub const CHROME_ROWS: u16 = 2;

/// What the client knows, for one screen.
#[derive(Debug)]
pub struct Scene<'a> {
    pub pen: &'a Pen,
    pub cols: u16,
    pub rows: u16,
    pub client: u64,
    pub workspace: Option<&'a WorkspaceInfo>,
    pub tab: Option<u64>,
    pub focus: Option<LeafId>,
    pub panes: &'a HashMap<u64, PaneInfo>,
    pub views: &'a HashMap<u64, View>,
    pub keymap: &'a Keymap,
    /// Text the mouse is selecting, shown in reverse.
    pub selection: Option<Selection>,
    /// The palette or a prompt, over everything else. While one is open no
    /// pane has the focus.
    pub overlay: Option<&'a Overlay>,
    /// A message for the status bar, such as a config error.
    pub notice: Option<&'a str>,
    /// Every project, worktree and workspace, once the daemon sent them.
    pub overview: Option<&'a Overview>,
    /// The machine in view; `None` is the one the client runs on.
    pub machine: Option<&'a str>,
    /// Whether that machine is out of reach, so its marks are old.
    pub away: bool,
    /// Whether the screen is too narrow for two panes: the focused one shows
    /// by itself.
    pub one_pane: bool,
    /// What the client knows of the machines not in view.
    pub elsewhere: Vec<Listed<'a>>,
    /// The inbox, newest first.
    pub inbox: &'a [InboxItem],
    /// The panes that rang their bell unseen.
    pub bells: &'a BTreeSet<u64>,
    /// The reviews that review leaves show.
    pub reviews: &'a Reviews,
    /// The files that document leaves show, and where each is scrolled.
    pub documents: &'a Documents,
    pub tops: &'a Tops,
    /// The checks of the worktree the checks overlay last asked for.
    pub checks: Option<&'a twyx_protocol::client::ChecksInfo>,
    /// The landing the landing view last got.
    pub landing: Option<&'a twyx_protocol::client::LandingInfo>,
    /// The shown workspace's files, for quick open.
    pub files: &'a [String],
    /// Why the shown workspace has no files, such as the default one.
    pub files_error: Option<&'a str>,
    pub sidebar: Option<SidebarScene<'a>>,
}

/// The sidebar on one screen.
#[derive(Debug, Clone, Copy)]
pub struct SidebarScene<'a> {
    pub rows: &'a [Row],
    pub cursor: Option<usize>,
    /// Beside the panes, which make room for it; else over them, for as
    /// long as workspace mode is open.
    pub docked: bool,
}

/// What the tab bar marks a tab with.
struct TabMarks {
    agent: Option<AgentState>,
    zoomed: bool,
    bell: bool,
}

/// The tab bar's tabs, from their names and marks.
fn bar_tabs<'a>(names: &'a [String], marks: &[TabMarks]) -> Vec<Tab<'a>> {
    names
        .iter()
        .zip(marks)
        .map(|(name, marks)| Tab {
            name,
            agent: marks.agent,
            zoomed: marks.zoomed,
            bell: marks.bell,
        })
        .collect()
}

/// Whether a screen `cols` wide has room for one pane only.
pub fn narrow(cols: u16) -> bool {
    cols < ONE_PANE_COLS
}

/// The sidebar's width on a screen `cols` wide.
pub fn sidebar_width(cols: u16) -> u16 {
    if narrow(cols) {
        cols
    } else {
        SPACE.sidebar.min(cols / 2)
    }
}

/// The tab area: the screen between the tab bar and the status bar, beside
/// a docked sidebar.
pub fn tab_area(cols: u16, rows: u16, docked: bool) -> (u16, u16) {
    let sidebar = if docked { sidebar_width(cols) } else { 0 };
    (
        cols.saturating_sub(sidebar).max(2),
        rows.saturating_sub(CHROME_ROWS).max(1),
    )
}

impl<'a> Scene<'a> {
    fn tab_info(&self) -> Option<&TabInfo> {
        self.workspace?
            .tabs
            .iter()
            .find(|tab| Some(tab.tab) == self.tab)
    }

    /// The leaseholder's tab area, which the layout is placed in.
    pub fn tab_size(&self) -> Option<(u16, u16)> {
        self.tab_info().map(|tab| (tab.cols, tab.rows))
    }

    pub fn floating_geometry(&self, leaf: LeafId) -> Option<Fractions> {
        self.tab_info()?
            .layout
            .floating
            .iter()
            .find(|floating| floating.leaf.id == leaf)
            .map(|floating| floating.geometry)
    }

    /// The column the tab area starts at: right of a docked sidebar.
    pub fn origin(&self) -> u16 {
        match self.sidebar {
            Some(sidebar) if sidebar.docked => sidebar_width(self.cols),
            _ => 0,
        }
    }

    /// The text a selection covers: rows joined by newlines, each without
    /// its trailing blanks.
    pub fn selected_text(&self, selection: &Selection) -> String {
        self.views
            .get(&selection.pane)
            .map(|view| view.selected_text(selection))
            .unwrap_or_default()
    }

    /// Where the sidebar is on this screen, when it shows.
    /// A docked sidebar runs from the top row, beside the tab bar; one over
    /// the panes starts below it.
    pub fn sidebar_area(&self) -> Option<Rect> {
        let top = u16::from(!self.sidebar?.docked);
        Some(Rect::new(
            0,
            top,
            sidebar_width(self.cols),
            self.rows.saturating_sub(CHROME_ROWS) + 1 - top,
        ))
    }

    /// Where each leaf of the client's tab lands on this screen.
    pub fn placed(&self) -> Vec<Placed> {
        let Some(tab) = self.tab_info() else {
            return Vec::new();
        };
        if self.one_pane {
            let (cols, rows) = tab_area(self.cols, self.rows, false);
            let area = Cells {
                x: 0,
                y: 1,
                width: cols,
                height: rows,
            };
            return tab
                .layout
                .place(area)
                .into_iter()
                .find(|placed| Some(placed.leaf.id) == self.focus)
                .map(|placed| placed.alone(area))
                .into_iter()
                .collect();
        }
        let area = Cells {
            x: self.origin(),
            y: 1,
            width: tab.cols,
            height: tab.rows,
        };
        tab.layout.place(area)
    }

    /// Which of the tab's panes the one in view is, as `2/3`; empty when
    /// every pane shows, or there is one.
    fn place(&self) -> String {
        let leaves = self
            .tab_info()
            .filter(|_| self.one_pane)
            .map(|tab| tab.layout.leaves())
            .unwrap_or_default();
        match leaves.iter().position(|leaf| Some(leaf.id) == self.focus) {
            Some(at) if leaves.len() > 1 => format!("{}/{}", at + 1, leaves.len()),
            _ => String::new(),
        }
    }

    /// Whether a leaf takes the next key.
    fn has_focus(&self, leaf: LeafId) -> bool {
        self.overlay.is_none() && Some(leaf) == self.focus
    }

    pub fn title(&self, pane: u64) -> String {
        self.panes
            .get(&pane)
            .map(|pane| pane.name.clone())
            .unwrap_or_default()
    }

    /// A leaf's title: its pane's, or what the view shows.
    pub fn leaf_title(&self, leaf: &Leaf) -> String {
        leaf_name(leaf, self.panes, self.overview)
    }

    /// The checks of `worktree`, once the daemon sent them.
    pub fn checks_of(&self, worktree: u64) -> &'a [twyx_protocol::client::CheckInfo] {
        self.checks
            .filter(|info| info.worktree == worktree)
            .map_or(&[], |info| info.checks.as_slice())
    }

    /// The landing of `worktree`, once the daemon sent it.
    pub fn landing_of(&self, worktree: u64) -> Option<&'a twyx_protocol::client::LandingInfo> {
        self.landing.filter(|info| info.worktree == worktree)
    }

    /// A pane's status mark, from the overview.
    fn mark(&self, pane: u64) -> Option<AgentState> {
        self.overview
            .filter(|_| !self.away)?
            .workspaces
            .iter()
            .flat_map(|workspace| &workspace.panes)
            .find(|each| each.pane == pane)?
            .mark
    }

    /// How many panes of every workspace show each mark, on every machine
    /// that is there.
    fn roll_up(&self) -> Vec<(AgentState, usize)> {
        let mut marks = std::collections::BTreeMap::new();
        let others = self.elsewhere.iter().filter(|other| !other.offline);
        for (at, overview) in self
            .overview
            .filter(|_| !self.away)
            .into_iter()
            .chain(others.map(|other| other.overview))
            .enumerate()
        {
            for pane in overview
                .workspaces
                .iter()
                .flat_map(|workspace| &workspace.panes)
            {
                if let Some(mark) = pane.mark {
                    marks.insert((at, pane.pane), mark);
                }
            }
        }
        AgentState::ALL
            .iter()
            .map(|state| (*state, marks.values().filter(|mark| *mark == state).count()))
            .collect()
    }

    /// The keys that run a command, from the prefix: `ctrl-g p a`.
    pub fn keys_for(&self, command: Command) -> Option<String> {
        self.keymap.keys_for(command)
    }

    /// The screen between the tab bar and the status bar, beside a docked
    /// sidebar: where the panes and the overlays go.
    pub fn panes_area(&self) -> Rect {
        let origin = self.origin();
        Rect::new(
            origin,
            1,
            self.cols.saturating_sub(origin),
            self.rows.saturating_sub(CHROME_ROWS),
        )
    }

    pub fn compose(&self) -> Grid {
        let mut grid = Grid::blank(self.cols, self.rows);
        let screen = Rect::new(0, 0, self.cols, self.rows);
        if self.rows == 0 || self.cols == 0 {
            return grid;
        }
        let pen = self.pen;
        let origin = self.origin();
        let panes_area = self.panes_area();
        let mut links = Links::default();

        let mut chrome = sentinel(screen);
        self.tab_bar(&mut chrome);
        self.status_bar(&mut chrome);
        if let (Some(sidebar), Some(area)) = (self.sidebar, self.sidebar_area())
            && sidebar.docked
        {
            self.render_sidebar(sidebar, area, &mut chrome);
        }

        let placed = self.placed();
        let tiled: Vec<&Placed> = placed.iter().filter(|p| !p.floating && p.frame).collect();
        let titles: Vec<String> = tiled
            .iter()
            .map(|p| frame_title(&placed, self.leaf_title(&p.leaf)))
            .collect();
        let badges: Vec<&str> = tiled.iter().map(|p| self.badge(p)).collect();
        let frames: Vec<Frame<'_>> = tiled
            .iter()
            .zip(titles.iter().zip(&badges))
            .map(|(placed, (title, badge))| Frame {
                outer: rect(placed.outer),
                title,
                badge,
                open: self.one_pane,
            })
            .collect();
        Frames {
            pen,
            frames: &frames,
            focused: tiled.iter().position(|p| self.has_focus(p.leaf.id)),
        }
        .render(panes_area, &mut chrome);
        overlay_cells(&mut grid, &chrome);

        for placed in tiled.iter().filter(|p| p.content) {
            self.pane(&mut grid, &mut links, placed, panes_area);
        }
        for placed in placed.iter().filter(|p| p.floating) {
            clear(&mut grid, rect(placed.outer).intersection(panes_area));
            let mut layer = sentinel(screen);
            let title = self.leaf_title(&placed.leaf);
            let badge = self.badge(placed);
            Frames {
                pen,
                frames: &[Frame {
                    outer: rect(placed.outer),
                    title: &title,
                    badge,
                    open: false,
                }],
                focused: self.has_focus(placed.leaf.id).then_some(0),
            }
            .render(panes_area, &mut layer);
            overlay_cells(&mut grid, &layer);
            self.pane(&mut grid, &mut links, placed, panes_area);
        }

        if let (Some(sidebar), Some(area)) = (self.sidebar, self.sidebar_area())
            && !sidebar.docked
        {
            let mut layer = sentinel(screen);
            self.render_sidebar(sidebar, area, &mut layer);
            overlay_cells(&mut grid, &layer);
        }

        if self.keymap.mode() != Mode::Normal && panes_area.height > 1 {
            let mut layer = sentinel(screen);
            let mut hints = self.keymap.hints();
            // Copy mode's search count or note comes first, so a narrow
            // bar keeps it.
            if let Some(line) = self.copy_line(&placed) {
                hints.insert(0, (String::new(), line));
            }
            let hints: Vec<(&str, &str)> = hints
                .iter()
                .map(|(key, word)| (key.as_str(), word.as_str()))
                .collect();
            let row = panes_area.bottom() - 1;
            // Copy mode's own position stays in sight, right of the keys.
            let end = placed
                .iter()
                .find(|p| self.keymap.mode() == Mode::Copy && Some(p.leaf.id) == self.focus)
                .and_then(|p| self.position_label(p)?.1)
                .filter(|label| label.cells.y == row && label.cells.right() <= self.cols)
                .map_or(self.cols, |label| label.cells.x);
            HintBar { pen, hints: &hints }.render(
                Rect::new(origin, row, end.saturating_sub(origin), 1),
                &mut layer,
            );
            overlay_cells(&mut grid, &layer);
        }

        let mut cursor = self.cursor(&placed, panes_area);
        if let Some(overlay) = self.overlay {
            let mut layer = sentinel(screen);
            // The cursor shows in the text field being typed in, where an
            // input method puts its window; an overlay with none leaves it
            // hidden at the pane's.
            if let Some(at) = overlay.render(self, panes_area, &mut layer).cursor {
                cursor = Some(Cursor {
                    col: at.x,
                    row: at.y,
                    shape: CursorShape::Beam,
                    visible: true,
                });
            }
            overlay_cells(&mut grid, &layer);
        }

        grid.links = links.targets;
        grid.cursor = cursor;
        grid
    }

    fn render_sidebar(&self, sidebar: SidebarScene<'_>, area: Rect, buf: &mut Buffer) {
        Sidebar {
            pen: self.pen,
            rows: sidebar.rows,
            cursor: sidebar.cursor,
            rule: !sidebar.docked && !narrow(self.cols),
        }
        .render(area, buf);
    }

    /// The tab bar's row, right of a docked sidebar.
    pub fn tab_bar_area(&self) -> Rect {
        Rect::new(self.origin(), 0, self.cols - self.origin(), 1)
    }

    /// The part of the tab bar's row the tabs have: all of it but for the
    /// place of a pane shown alone, at its right end.
    fn tabs_area(&self) -> Rect {
        let bar = self.tab_bar_area();
        let place = match width(&self.place()) as u16 {
            0 => 0,
            place => place + 2 * SPACE.pad,
        };
        Rect {
            width: bar.width.saturating_sub(place),
            ..bar
        }
    }

    /// The tab bar's tab names, and each tab's marks.
    fn bar_tabs(&self) -> (Vec<String>, Vec<TabMarks>) {
        let Some(workspace) = self.workspace else {
            return (Vec::new(), Vec::new());
        };
        let names = workspace
            .tabs
            .iter()
            .map(|tab| tab.label(|leaf| self.leaf_title(leaf)))
            .collect();
        let marks = workspace
            .tabs
            .iter()
            .map(|tab| TabMarks {
                agent: most_urgent(
                    tab.layout
                        .leaves()
                        .iter()
                        .filter_map(|leaf| self.mark(leaf.terminal()?.raw())),
                ),
                zoomed: tab.layout.zoomed.is_some(),
                bell: tab
                    .layout
                    .panes()
                    .iter()
                    .any(|pane| self.bells.contains(&pane.raw())),
            })
            .collect();
        (names, marks)
    }

    /// The index of the tab this client shows, in its workspace.
    pub fn active_tab(&self) -> usize {
        self.workspace
            .and_then(|workspace| {
                workspace
                    .tabs
                    .iter()
                    .position(|tab| Some(tab.tab) == self.tab)
            })
            .unwrap_or(0)
    }

    /// The slot of the tab bar under a column, as the tab bar draws it.
    pub fn tab_slot(&self, column: u16) -> Option<Slot> {
        let (names, marks) = self.bar_tabs();
        let tabs = bar_tabs(&names, &marks);
        slots(&tabs, self.active_tab(), self.tabs_area())
            .into_iter()
            .find(|placed| placed.holds(column))
            .map(|placed| placed.slot)
    }

    fn tab_bar(&self, buf: &mut Buffer) {
        let Some(workspace) = self.workspace else {
            return;
        };
        let (names, marks) = self.bar_tabs();
        // Which machine takes the input shows with the workspace.
        let name = match self.machine {
            Some(machine) => format!("{machine}: {}", workspace.name),
            None => workspace.name.clone(),
        };
        TabBar {
            pen: self.pen,
            tabs: &bar_tabs(&names, &marks),
            active: self.active_tab(),
            workspace: &name,
        }
        .render(self.tabs_area(), buf);
        let bar = self.tab_bar_area();
        let tabs = self.tabs_area();
        buf.set_style(
            Rect::new(tabs.right(), bar.y, bar.right() - tabs.right(), 1),
            self.pen.paper(),
        );
        put_text(
            buf,
            tabs.right() + SPACE.pad,
            bar.y,
            bar.right(),
            &self.place(),
            self.pen.face(self.pen.theme.type_.label),
        );
    }

    fn status_bar(&self, buf: &mut Buffer) {
        let location = self
            .workspace
            .map(WorkspaceInfo::location)
            .unwrap_or_default();
        let lease = self.tab_info().and_then(|tab| tab.lease);
        let note = match self.notice {
            Some(notice) => notice,
            None if lease.is_some() && lease != Some(self.client) => "sized by another client",
            // Where a server of the worktree under the cursor is, or why its
            // machine is not there.
            None => self
                .sidebar
                .as_ref()
                .and_then(|sidebar| sidebar.rows.get(sidebar.cursor?))
                .map_or("", |row| &row.note),
        };
        StatusBar {
            pen: self.pen,
            mode: self
                .overlay
                .map_or(self.keymap.mode().name(), Overlay::name),
            worktree: &location.name,
            branch: &location.branch,
            dirty: location.dirty,
            note,
            roll_up: &self.roll_up(),
            prefix: &self.keymap.prefix.to_string(),
        }
        .render(Rect::new(0, self.rows - 1, self.cols, 1), buf);
    }

    /// The badge on a pane's frame: `zoomed` on the pane the tab zooms.
    fn badge(&self, placed: &Placed) -> &'static str {
        let zoomed = self
            .tab_info()
            .is_some_and(|tab| tab.layout.zoomed == Some(placed.leaf.id));
        if zoomed { "zoomed" } else { "" }
    }

    /// Copies a pane's screen into its place, cut to the panes area. A pane
    /// that ended says so on its bottom rule.
    fn pane(&self, grid: &mut Grid, links: &mut Links, placed: &Placed, area: Rect) {
        let Some(pane) = placed.leaf.terminal().map(PaneId::raw) else {
            if let Content::Document(_) = placed.leaf.content {
                let mut layer = sentinel(Rect::new(0, 0, self.cols, self.rows));
                DocumentView {
                    pen: self.pen,
                    shown: self.documents.shown.get(&placed.leaf.id),
                    top: self
                        .tops
                        .0
                        .get(&placed.leaf.id)
                        .copied()
                        .unwrap_or_default(),
                    focused: self.has_focus(placed.leaf.id),
                }
                .render(rect(placed.inner).intersection(area), &mut layer);
                overlay_cells(grid, &layer);
            }
            if let Content::Review(worktree) = placed.leaf.content {
                let mut layer = sentinel(Rect::new(0, 0, self.cols, self.rows));
                ReviewView {
                    pen: self.pen,
                    info: self.reviews.infos.get(&worktree),
                    notes: self.reviews.notes.get(&worktree).map_or(&[], Vec::as_slice),
                    cursor: self
                        .reviews
                        .cursors
                        .get(&placed.leaf.id)
                        .copied()
                        .unwrap_or_default(),
                    focused: self.has_focus(placed.leaf.id),
                }
                .render(rect(placed.inner).intersection(area), &mut layer);
                overlay_cells(grid, &layer);
            }
            return;
        };
        let inner = rect(placed.inner).intersection(area);
        if let Some(view) = self.views.get(&pane) {
            for row in 0..inner.height {
                let y = usize::from(inner.y + row);
                let Some(source) = view.cells.get(usize::from(inner.y - placed.inner.y + row))
                else {
                    break;
                };
                let skip = usize::from(inner.x - placed.inner.x);
                for col in 0..inner.width {
                    let x = usize::from(inner.x + col);
                    let Some(cell) = source.get(skip + usize::from(col)) else {
                        break;
                    };
                    let mut cell = cell.clone();
                    // A wide cell cut at the edge cannot show its second half.
                    let last = col + 1 == inner.width;
                    if last
                        && source
                            .get(skip + usize::from(col) + 1)
                            .is_some_and(|c| c.text.is_empty())
                    {
                        cell = Cell::blank();
                    }
                    if col == 0 && cell.text.is_empty() {
                        cell = Cell::blank();
                    }
                    cell.link = cell.link.and_then(|id| links.intern(pane, id, view));
                    // A pane in reverse video (DECSCNM) shows every cell
                    // inverted, and a cell already in reverse the right way.
                    if view.modes.reverse_video {
                        cell.attrs ^= Attrs::REVERSE;
                    }
                    let local = (skip as u16 + col, inner.y - placed.inner.y + row);
                    if self.selection.is_some_and(|selection| {
                        selection.pane == pane && selection.contains(local.0, local.1)
                    }) {
                        cell.attrs ^= Attrs::REVERSE;
                    }
                    put(grid, x, y, cell);
                }
            }
        }
        if let Some(info) = self.panes.get(&pane)
            && info.state != PaneState::Running
        {
            self.ended(grid, placed, info, area);
        }
        self.position(grid, placed, area);
    }

    /// A view that is back shows how far on its bottom rule, and a thumb on
    /// its right rule.
    fn position(&self, grid: &mut Grid, placed: &Placed, area: Rect) {
        let Some((position, label)) = self.position_label(placed) else {
            return;
        };
        let pen = self.pen;
        let mut layer = sentinel(Rect::new(0, 0, self.cols, self.rows));
        let outer = rect(placed.outer);
        let rule = outer.right() - 1;
        let (start, length) = position.thumb(u32::from(outer.height.saturating_sub(2)), 1);
        // A pane shown alone has no right rule.
        let thumb = if self.one_pane { 0 } else { length };
        for y in start..start + thumb {
            let y = outer.y + 1 + y as u16;
            if y < outer.bottom() - 1 && area.contains(ratatui::layout::Position::new(rule, y)) {
                layer[(rule, y)].set_char(RULES.thumb).set_style(pen.fg(
                    if Some(placed.leaf.id) == self.focus {
                        Tone::Rgb(pen.theme.accent)
                    } else {
                        Tone::Rgb(pen.theme.graphite)
                    },
                ));
            }
        }
        if let Some(label) = label {
            let row = rect(label.cells);
            if area.intersection(row) == row {
                layer.set_string(
                    row.x,
                    row.y,
                    " ".repeat(usize::from(row.width)),
                    pen.paper(),
                );
                let face = pen.fg(Tone::Rgb(pen.theme.graphite));
                layer.set_string(row.x + SPACE.pad, row.y, &label.text, face);
                if let Some((at, new)) = &label.new_at {
                    layer.set_string(row.x + at, row.y, new, pen.accent());
                }
            }
        }
        overlay_cells(grid, &layer);
    }

    /// The position of a placed pane's view, and how it is written.
    fn position_label(&self, placed: &Placed) -> Option<(Position, Option<Label>)> {
        // No holder scrolls the history of a pane that ended.
        let pane = placed
            .leaf
            .terminal()
            .filter(|_| placed.content && placed.frame)
            .filter(|pane| {
                self.panes
                    .get(&pane.raw())
                    .is_some_and(|info| info.state == PaneState::Running)
            })?;
        let position = self.views.get(&pane.raw())?.position()?;
        Some((position, position.label(placed.outer)))
    }

    /// The pane whose position is written at a cell of the screen.
    pub fn position_at(&self, col: u16, row: u16) -> Option<u64> {
        let at = ratatui::layout::Position::new(col, row);
        let placed = self.placed();
        let over = placed
            .iter()
            .rev()
            .find(|p| p.floating && p.holds(col, row))
            .map(|p| p.leaf.id);
        placed
            .iter()
            .filter(|p| over.is_none_or(|over| p.leaf.id == over))
            .find(|p| {
                self.position_label(p)
                    .and_then(|(_, label)| label)
                    .is_some_and(|label| rect(label.cells).contains(at))
            })
            .and_then(|p| Some(p.leaf.terminal()?.raw()))
    }

    fn ended(&self, grid: &mut Grid, placed: &Placed, info: &PaneInfo, area: Rect) {
        let state = match &info.state {
            PaneState::Exited { code } => format!("exited {code}"),
            PaneState::Killed { signal } => format!("killed by {signal}"),
            PaneState::Lost => "ended".to_owned(),
            PaneState::Running => return,
        };
        let again = (info.launch != Launch::Unknown)
            .then(|| self.keys_for(Command::RunAgain))
            .flatten();
        let resume = info
            .resume
            .as_ref()
            .and_then(|kind| Some((self.keys_for(Command::Resume)?, format!("resume {kind}"))));
        let mut words: Vec<(&str, &str)> = vec![("", state.as_str())];
        if let Some(keys) = &again {
            words.push((keys.as_str(), "run again"));
        }
        if let Some((keys, word)) = &resume {
            words.push((keys.as_str(), word.as_str()));
        }
        let outer = rect(placed.outer);
        let row = Rect::new(outer.x, outer.bottom().saturating_sub(1), outer.width, 1);
        if outer.height < 2 || !area.contains(row.as_position()) {
            return;
        }
        let mut layer = sentinel(Rect::new(0, 0, self.cols, self.rows));
        HintBar {
            pen: self.pen,
            hints: &words,
        }
        .render(row, &mut layer);
        overlay_cells(grid, &layer);
    }

    /// What copy mode in the focused pane says, such as `3/17` or `no
    /// match`, while copy mode is open and it says anything.
    fn copy_line(&self, placed: &[Placed]) -> Option<String> {
        if self.keymap.mode() != Mode::Copy {
            return None;
        }
        let focused = placed.iter().find(|p| Some(p.leaf.id) == self.focus)?;
        let view = self.views.get(&focused.leaf.terminal()?.raw())?;
        Some(view.copy.line()).filter(|line| !line.is_empty())
    }

    /// The focused pane's cursor, where the pane put it. Where the pane
    /// hid it, or twyx does, it is still there, hidden: an input method
    /// puts its window at the terminal's cursor, and an agent CLI that
    /// draws its own cursor keeps the real one hidden where it types.
    fn cursor(&self, placed: &[Placed], area: Rect) -> Option<Cursor> {
        let focused = placed
            .iter()
            .find(|p| Some(p.leaf.id) == self.focus && p.content)?;
        let pane = focused.leaf.terminal()?.raw();
        let view = self.views.get(&pane)?;
        let state = self.panes.get(&pane)?.state.clone();
        let inside = rect(focused.inner).intersection(area);
        if inside.is_empty() {
            return None;
        }
        // Clamped into the pane, as a cursor past the last column waits
        // to wrap.
        let col = focused
            .inner
            .x
            .saturating_add(view.cursor.col)
            .clamp(inside.x, inside.right() - 1);
        let row = focused
            .inner
            .y
            .saturating_add(view.cursor.row)
            .clamp(inside.y, inside.bottom() - 1);
        // The copy cursor shows in copy mode; any other mode hides the cursor.
        let shown = matches!(self.keymap.mode(), Mode::Normal | Mode::Copy);
        // A floating pane above the cursor hides it.
        let covered = placed
            .iter()
            .filter(|p| p.floating && p.leaf.id != focused.leaf.id)
            .any(|p| rect(p.outer).contains(ratatui::layout::Position::new(col, row)));
        let visible = state == PaneState::Running
            && view.cursor.visible
            && shown
            && self.overlay.is_none()
            && (!covered || focused.floating);
        Some(Cursor {
            col,
            row,
            visible,
            ..view.cursor
        })
    }
}

/// Link ids are per pane; the grid gives each target one id of its own.
#[derive(Debug, Default)]
struct Links {
    ids: HashMap<(u64, u32), u32>,
    targets: HashMap<u32, String>,
}

impl Links {
    fn intern(&mut self, pane: u64, id: u32, view: &View) -> Option<u32> {
        if let Some(found) = self.ids.get(&(pane, id)) {
            return Some(*found);
        }
        let probe = Cell {
            link: Some(id),
            ..Cell::blank()
        };
        let target = view.link(&probe)?.to_owned();
        let next = self.targets.len() as u32 + 1;
        self.ids.insert((pane, id), next);
        self.targets.insert(next, target);
        Some(next)
    }
}

fn rect(cells: Cells) -> Rect {
    Rect::new(cells.x, cells.y, cells.width, cells.height)
}

fn sentinel(area: Rect) -> Buffer {
    let mut cell = ratatui::buffer::Cell::default();
    cell.set_symbol(UNTOUCHED);
    Buffer::filled(area, cell)
}

fn clear(grid: &mut Grid, area: Rect) {
    for y in area.top()..area.bottom() {
        for x in area.left()..area.right() {
            put(grid, usize::from(x), usize::from(y), Cell::blank());
        }
    }
}

/// Writes one cell of the grid. A wide cell whose other half this write
/// covers loses the half that is left: a first half alone would draw over
/// its neighbour, and a second half alone would leave half a glyph behind.
/// Cells written left to right keep each other whole.
fn put(grid: &mut Grid, x: usize, y: usize, cell: Cell) {
    let Some(row) = grid.cells.get_mut(y) else {
        return;
    };
    let Some(old) = row.get(x) else {
        return;
    };
    if old.text.is_empty() {
        // A spacer written over a spacer belongs to the cell just written
        // to its left.
        if !cell.text.is_empty()
            && let Some(head) = x.checked_sub(1).and_then(|left| row.get_mut(left))
        {
            *head = blank_like(head);
        }
    } else if let Some(tail) = row.get_mut(x + 1).filter(|tail| tail.text.is_empty()) {
        *tail = blank_like(tail);
    }
    row[x] = cell;
}

/// A blank cell on the same paper as `cell`.
fn blank_like(cell: &Cell) -> Cell {
    Cell {
        text: " ".to_owned(),
        ..cell.clone()
    }
}

/// Copies every cell a widget wrote into the grid. Ratatui leaves a plain
/// blank under the second half of a wide grapheme; here it becomes the
/// spacer the emitter skips, in the grapheme's style.
fn overlay_cells(grid: &mut Grid, buf: &Buffer) {
    let area = buf.area;
    let right = area.right().min(grid.cols);
    for y in area.top()..area.bottom().min(grid.rows) {
        let mut x = area.left();
        while x < right {
            let cell = &buf[(x, y)];
            if cell.symbol() == UNTOUCHED {
                x += 1;
                continue;
            }
            let mut head = convert(cell);
            let wide = width(cell.symbol()) > 1;
            if wide && x + 1 >= right {
                // No room for the second half.
                head.text = " ".to_owned();
            }
            let (col, row) = (usize::from(x), usize::from(y));
            let spacer = (wide && x + 1 < right).then(|| Cell {
                text: String::new(),
                ..head.clone()
            });
            put(grid, col, row, head);
            x += 1;
            if let Some(spacer) = spacer {
                put(grid, col + 1, row, spacer);
                x += 1;
            }
        }
    }
}

fn convert(cell: &ratatui::buffer::Cell) -> Cell {
    let colour = |color: Color| match color {
        Color::Reset => Colour::Default,
        Color::Indexed(index) => Colour::Palette(index),
        Color::Rgb(r, g, b) => Colour::Rgb { r, g, b },
        // The chrome draws only theme colours; a named one never reaches here.
        _ => Colour::Default,
    };
    let mut attrs = Attrs::empty();
    for (modifier, attr) in [
        (Modifier::BOLD, Attrs::BOLD),
        (Modifier::ITALIC, Attrs::ITALIC),
        (Modifier::CROSSED_OUT, Attrs::STRIKE),
    ] {
        if cell.modifier.contains(modifier) {
            attrs |= attr;
        }
    }
    Cell {
        text: cell.symbol().to_owned(),
        fg: colour(cell.fg),
        bg: colour(cell.bg),
        attrs,
        underline: if cell.modifier.contains(Modifier::UNDERLINED) {
            Underline::Single
        } else {
            Underline::None
        },
        ..Cell::blank()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chrome::Depth;
    use twyx_core::layout::{Axis, Layout, Leaf};
    use twyx_core::pane::PaneId;
    use twyx_core::theme::{Theme, Variant};
    use twyx_protocol::grid::{CursorShape, Modes, Row, Screen, Snapshot};

    fn view(text: &[&str], cols: u16, rows: u16) -> View {
        let mut view = View::new(cols, rows);
        let cells = (0..rows)
            .map(|row| {
                let line = text.get(usize::from(row)).copied().unwrap_or("");
                let mut cells: Vec<Cell> = line
                    .chars()
                    .map(|ch| Cell {
                        text: ch.to_string(),
                        ..Cell::blank()
                    })
                    .collect();
                cells.resize(usize::from(cols), Cell::blank());
                Row { cells }
            })
            .collect();
        view.apply_snapshot(Snapshot {
            seq: 1,
            screen: Screen {
                cols,
                rows,
                cursor: Cursor {
                    col: 1,
                    row: 0,
                    shape: CursorShape::Block,
                    visible: true,
                },
                modes: Modes::default(),
                title: String::new(),
            },
            rows: cells,
            links: Vec::new(),
            scrollback: 0,
            viewport: twyx_protocol::grid::Viewport::default(),
            copy: Default::default(),
            selects: false,
            fresh_lines: 0,
        });
        view
    }

    fn info(pane: u64, state: PaneState) -> PaneInfo {
        PaneInfo {
            pane,
            cols: 0,
            rows: 0,
            state,
            launch: Launch::Command(vec![format!("/bin/p{pane}")]),
            cwd: "/home/n/project".to_owned(),
            title: String::new(),
            name: format!("p{pane}"),
            agent: None,
            resume: None,
        }
    }

    /// What two panes side by side show, and what they are called.
    struct Two {
        tab: &'static str,
        states: [PaneState; 2],
        titles: [&'static str; 2],
        views: [View; 2],
        mode: Mode,
        overlay: Option<Overlay>,
        bells: BTreeSet<u64>,
    }

    impl Default for Two {
        fn default() -> Self {
            Self {
                tab: "main",
                states: [PaneState::Running, PaneState::Running],
                titles: ["", ""],
                views: [view(&["left", "wide"], 8, 2), view(&["right"], 8, 2)],
                mode: Mode::Normal,
                overlay: None,
                bells: BTreeSet::new(),
            }
        }
    }

    impl Two {
        /// The panes in a `tab`x4 tab area, on a client of `cols`x`rows`.
        fn compose(self, cols: u16, rows: u16, tab: u16, lease: u64) -> Grid {
            let leaf = |n: u64| Leaf::pane(LeafId(n), PaneId::from_raw(n));
            let mut layout = Layout::default();
            layout.split(None, leaf(1), Axis::Row);
            layout.split(Some(LeafId(1)), leaf(2), Axis::Row);
            let workspace = WorkspaceInfo {
                workspace: 1,
                name: "default".to_owned(),
                directory: "/home/n/project".to_owned(),
                worktree: None,
                tabs: vec![TabInfo {
                    tab: 7,
                    name: self.tab.to_owned(),
                    layout,
                    focus: None,
                    lease: Some(lease),
                    cols: tab,
                    rows: 4,
                }],
            };
            let [first, second] = self.states;
            let mut panes = HashMap::from([(1, info(1, first)), (2, info(2, second))]);
            for (pane, title) in [1, 2].into_iter().zip(self.titles) {
                if let Some(info) = panes.get_mut(&pane).filter(|_| !title.is_empty()) {
                    info.name = title.to_owned();
                }
            }
            let [left, right] = self.views;
            let views = HashMap::from([(1, left), (2, right)]);
            let pen = Pen::on_paper(Theme::sheet(Variant::Dark), Depth::Truecolor);
            let mut keymap = Keymap::default();
            keymap.open(self.mode);
            Scene {
                pen: &pen,
                cols,
                rows,
                client: 1,
                workspace: Some(&workspace),
                tab: Some(7),
                focus: Some(LeafId(2)),
                panes: &panes,
                views: &views,
                keymap: &keymap,
                selection: None,
                overlay: self.overlay.as_ref(),
                notice: None,
                overview: None,
                machine: None,
                away: false,
                one_pane: false,
                elsewhere: Vec::new(),
                inbox: &[],
                bells: &self.bells,
                reviews: &Reviews::default(),
                documents: &Documents::default(),
                tops: &Tops::default(),
                checks: None,
                landing: None,
                files: &[],
                files_error: None,
                sidebar: None,
            }
            .compose()
        }
    }

    fn texts(grid: &Grid) -> Vec<String> {
        grid.cells
            .iter()
            .map(|row| row.iter().map(|cell| cell.text.as_str()).collect())
            .collect()
    }

    /// Two panes side by side in a `tab`x4 tab area, on a client of
    /// `cols`x`rows`.
    fn screen(cols: u16, rows: u16, tab: u16, lease: u64, states: [PaneState; 2]) -> Vec<String> {
        texts(
            &Two {
                states,
                ..Two::default()
            }
            .compose(cols, rows, tab, lease),
        )
    }

    /// Every wide grapheme in the grid is followed by its spacer, and every
    /// spacer follows a wide grapheme.
    fn assert_whole(grid: &Grid) {
        for (y, row) in grid.cells.iter().enumerate() {
            for (x, cell) in row.iter().enumerate() {
                let wide = width(&cell.text) > 1;
                let next = row.get(x + 1).map(|next| next.text.as_str());
                assert!(
                    !wide || next == Some(""),
                    "row {y} col {x}: {:?}",
                    texts(grid)[y]
                );
                if cell.text.is_empty() {
                    assert!(
                        x > 0 && width(&row[x - 1].text) > 1,
                        "row {y} col {x}: {:?}",
                        texts(grid)[y]
                    );
                }
            }
        }
    }

    #[test]
    fn the_hint_bar_starts_with_what_copy_mode_says() {
        let searching = |copy: twyx_protocol::grid::CopyStatus, mode: Mode| {
            let mut right = view(&["right"], 8, 2);
            right.copy = copy;
            texts(
                &Two {
                    views: [view(&["left"], 8, 2), right],
                    mode,
                    ..Two::default()
                }
                .compose(60, 8, 60, 1),
            )
            .join("\n")
        };
        let count = twyx_protocol::grid::CopyStatus {
            matches: Some((3, 17)),
            note: None,
        };
        assert!(searching(count.clone(), Mode::Copy).contains("3/17 "));
        assert!(!searching(count, Mode::Pane).contains("3/17"));
        let none = twyx_protocol::grid::CopyStatus {
            matches: Some((0, 0)),
            note: Some("no match".to_owned()),
        };
        assert!(searching(none, Mode::Copy).contains("no match"));
    }

    #[test]
    fn a_hidden_cursor_stays_where_the_pane_has_it_inside_the_pane() {
        let at = |col: u16, row: u16, visible: bool, mode: Mode| {
            let mut right = view(&["right"], 8, 2);
            right.cursor = Cursor {
                col,
                row,
                visible,
                ..right.cursor
            };
            let grid = Two {
                views: [view(&["left"], 8, 2), right],
                mode,
                ..Two::default()
            }
            .compose(20, 6, 20, 1);
            let cursor = grid.cursor.expect("the pane's cursor");
            let border = grid.cells[usize::from(cursor.row)][usize::from(cursor.col) + 1]
                .text
                .clone();
            (cursor.col, cursor.row, cursor.visible, border)
        };
        let (col, row, visible, _) = at(1, 0, true, Mode::Normal);
        assert!(visible);
        // Hidden by the program, or by a mode of twyx's: still there.
        let place = |(col, row, visible, _): (u16, u16, bool, String)| (col, row, visible);
        assert_eq!(
            place(at(3, 1, false, Mode::Normal)),
            (col + 2, row + 1, false)
        );
        assert_eq!(place(at(3, 1, true, Mode::Pane)), (col + 2, row + 1, false));
        // Past the pane's last column, as a cursor that waits to wrap, it
        // stays on the pane's last cell.
        let (_, _, visible, border) = at(60, 1, false, Mode::Normal);
        assert!(!visible);
        assert_eq!(border, "│");
    }

    #[test]
    fn a_bell_unseen_marks_its_tab() {
        let tab = |bells: &[u64]| {
            texts(
                &Two {
                    bells: bells.iter().copied().collect(),
                    ..Two::default()
                }
                .compose(40, 6, 40, 1),
            )[0]
            .clone()
        };
        assert!(!tab(&[]).contains(twyx_core::theme::BELL));
        assert!(
            tab(&[1]).contains(twyx_core::theme::BELL),
            "{:?}",
            tab(&[1])
        );
        assert!(
            !tab(&[3]).contains(twyx_core::theme::BELL),
            "another tab's pane"
        );
    }

    #[test]
    fn panes_sit_inside_their_frames_between_the_bars() {
        let rows = screen(20, 6, 20, 1, [PaneState::Running, PaneState::Running]);
        // 20 columns: two boxes a blank apart and 15 inner, the spare one
        // on the left.
        assert_eq!(
            rows[1..5],
            [
                "╭─ p1 ───╮ ╭─ p2 ──╮",
                "│left    │ │right  │",
                "│wide    │ │       │",
                "╰────────╯ ╰───────╯",
            ]
        );
        assert!(rows[0].contains("1 main"), "{:?}", rows[0]);
        assert!(rows[5].contains("NORMAL"), "{:?}", rows[5]);
    }

    #[test]
    fn a_pane_scrolled_into_its_history_says_how_far_on_its_frame() {
        let mut scrolled = view(&["left", "wide"], 18, 2);
        scrolled.viewport.up = 12;
        scrolled.scrollback = 340;
        scrolled.fresh_lines = 3;
        let rows = texts(
            &Two {
                views: [scrolled, view(&["right"], 18, 2)],
                ..Two::default()
            }
            .compose(40, 6, 40, 1),
        );
        // No room for `3 new` on a pane this narrow.
        assert!(
            rows[4].starts_with("╰─────── 12 / 340 ─╯ ╰──"),
            "{:?}",
            rows[4]
        );
        assert!(rows[2].ends_with("│") && rows[3].contains('┃'), "{rows:?}");
        assert!(rows[5].contains("NORMAL"), "no mode opens: {:?}", rows[5]);
        // At the live screen the frame says nothing.
        let rows = screen(40, 6, 40, 1, [PaneState::Running, PaneState::Running]);
        assert!(!rows[4].contains('/'), "{:?}", rows[4]);
    }

    #[test]
    fn a_pane_whose_holder_is_gone_shows_no_place_in_a_history() {
        let mut scrolled = view(&["left", "wide"], 18, 2);
        scrolled.viewport.up = 9;
        scrolled.scrollback = 475;
        let rows = texts(
            &Two {
                views: [scrolled, view(&["right"], 18, 2)],
                states: [PaneState::Lost, PaneState::Running],
                ..Two::default()
            }
            .compose(40, 6, 40, 1),
        );
        assert!(!rows[4].contains('/'), "{:?}", rows[4]);
    }

    #[test]
    fn a_client_without_the_lease_shows_the_tab_cropped_and_says_so() {
        let rows = screen(12, 5, 20, 99, [PaneState::Running, PaneState::Running]);
        assert_eq!(rows[1], "╭─ p1 ───╮ ╭");
        assert_eq!(rows[3], "│wide    │ │");
        assert!(rows[4].contains("NORMAL"), "{:?}", rows[4]);
        let wide = screen(60, 6, 20, 99, [PaneState::Running, PaneState::Running]);
        assert!(wide[5].contains("sized by another client"), "{:?}", wide[5]);
    }

    #[test]
    fn an_ended_pane_shows_its_exit_and_the_keys_that_run_it_again() {
        let rows = screen(
            80,
            6,
            80,
            1,
            [PaneState::Exited { code: 3 }, PaneState::Running],
        );
        assert!(
            rows[4].starts_with("╰─ exited 3  ctrl-g p a run again"),
            "{:?}",
            rows[4]
        );
    }

    #[test]
    fn the_cursor_shows_in_the_text_field_of_an_overlay() {
        use twyx_core::keys::{Chord, Key};
        use twyx_protocol::dialog::{Dialog, Purpose};
        use twyx_protocol::field::Field;
        let compose = |overlay: &Overlay| {
            Two {
                overlay: Some(overlay.clone()),
                ..Two::default()
            }
            .compose(60, 12, 60, 1)
        };
        // The cell before the cursor, and the cursor.
        let at = |grid: &Grid| {
            let cursor = grid.cursor.expect("a cursor in the field");
            let row = &grid.cells[usize::from(cursor.row)];
            (row[usize::from(cursor.col) - 1].clone(), cursor)
        };
        let paper = compose(&Overlay::palette()).cells[0][0].bg;

        let mut rename = Overlay::Dialog(Dialog::Prompt {
            title: "rename tab".to_owned(),
            text: Field::filled("名前 x"),
            purpose: Purpose::RenameTab { tab: 7 },
        });
        let grid = compose(&rename);
        let (before, cursor) = at(&grid);
        assert_eq!(before.text, "x");
        assert_eq!(cursor.shape, CursorShape::Beam);
        assert!(cursor.visible);
        assert_ne!(before.bg, paper, "the name filled in shows selected");
        let end = cursor.col;

        if let Overlay::Dialog(dialog) = &mut rename {
            dialog.key(Chord::plain(Key::Left));
            dialog.key(Chord::plain(Key::Left));
        }
        let grid = compose(&rename);
        let (before, cursor) = at(&grid);
        assert_eq!(
            (before.text.as_str(), cursor.col),
            ("", end - 2),
            "after the spacer of a wide character"
        );
        let row = &grid.cells[usize::from(cursor.row)];
        assert_eq!(row[usize::from(cursor.col) - 2].text, "前");
        assert_eq!(before.bg, paper, "a cursor key keeps the name, unselected");

        // A line longer than the palette keeps the cursor in it.
        let long = Overlay::Dialog(Dialog::Prompt {
            title: "commit message".to_owned(),
            text: Field::with("y".repeat(200)),
            purpose: Purpose::Commit { worktree: 1 },
        });
        let grid = compose(&long);
        let (before, cursor) = at(&grid);
        assert_eq!(before.text, "y");
        assert!(cursor.col < 58, "inside the frame: {}", cursor.col);

        // The palette's query, and the field of a form being typed in.
        let mut palette = Overlay::palette();
        if let Overlay::Picker(picker) = &mut palette {
            picker.query = Field::with("spl");
        }
        assert_eq!(at(&compose(&palette)).0.text, "l");
        let form = Overlay::Dialog(Dialog::Form {
            title: "pull request".to_owned(),
            fields: vec![
                ("title".to_owned(), Field::with("fix")),
                ("body".to_owned(), Field::with("more")),
            ],
            at: 1,
            purpose: Purpose::PullRequest { worktree: 1 },
        });
        let grid = compose(&form);
        let (before, cursor) = at(&grid);
        assert_eq!(before.text, "e");
        let row: String = grid.cells[usize::from(cursor.row)]
            .iter()
            .map(|cell| cell.text.as_str())
            .collect();
        assert!(row.contains("› body   more"), "{row:?}");

        // A list with no text field shows no cursor: the pane's stays
        // hidden where the pane has it.
        let cursor = compose(&Overlay::Inbox { selected: 0 }).cursor;
        assert!(cursor.is_some_and(|cursor| !cursor.visible), "{cursor:?}");
    }

    #[test]
    fn wide_letters_in_the_chrome_keep_their_second_half() {
        let grid = Two {
            tab: "漢字",
            titles: ["日本語", "p2"],
            ..Two::default()
        }
        .compose(40, 6, 40, 1);
        let rows = texts(&grid);
        assert!(rows[0].contains("漢字"), "{:?}", rows[0]);
        assert!(rows[1].contains("日本語"), "{:?}", rows[1]);
        assert_whole(&grid);
        // The spacer takes the style of its grapheme, so the chip's paper
        // runs under both halves.
        let row = &grid.cells[0];
        let head = row
            .iter()
            .position(|cell| cell.text == "漢")
            .expect("the tab");
        assert_eq!(row[head + 1].text, "");
        assert_eq!(row[head + 1].bg, row[head].bg);
    }

    #[test]
    fn a_wide_cell_cut_by_a_floating_or_chrome_layer_loses_its_other_half() {
        let wide = |text: &str| {
            let mut view = view(&[], 8, 2);
            let mut cells = Vec::new();
            for ch in text.chars() {
                cells.push(Cell {
                    text: ch.to_string(),
                    ..Cell::blank()
                });
                if width(&ch.to_string()) > 1 {
                    cells.push(Cell {
                        text: String::new(),
                        ..Cell::blank()
                    });
                }
            }
            cells.resize(8, Cell::blank());
            view.apply_frame(twyx_protocol::grid::Frame {
                seq: 2,
                screen: Screen {
                    cols: 8,
                    rows: 2,
                    cursor: view.cursor,
                    modes: Modes::default(),
                    title: String::new(),
                },
                changed: vec![twyx_protocol::grid::RowUpdate { row: 0, cells }],
                links: Vec::new(),
                scrollback: 0,
                viewport: twyx_protocol::grid::Viewport::default(),
                copy: Default::default(),
                selects: false,
                fresh_lines: 0,
            });
            view
        };
        // Pane 2 is seven columns wide here, so its fourth wide cell has
        // only its first half inside.
        let mut grid = Two {
            views: [wide("a字b"), wide("字字字字")],
            ..Two::default()
        }
        .compose(20, 6, 20, 1);
        assert_eq!(texts(&grid)[2], "│a字b    │ │字字字 │");
        assert_whole(&grid);
        // A layer over only the first half, and over only the second.
        put(&mut grid, 2, 2, Cell::blank());
        put(&mut grid, 15, 2, Cell::blank());
        assert_eq!(texts(&grid)[2], "│a  b    │ │字  字 │");
        assert_whole(&grid);
    }

    #[test]
    fn a_pane_in_reverse_video_shows_its_cells_inverted() {
        let mut reversed = view(&["ab"], 8, 2);
        reversed.modes.reverse_video = true;
        reversed.cells[0][1].attrs = Attrs::REVERSE;
        let grid = Two {
            views: [reversed, view(&["right"], 8, 2)],
            ..Two::default()
        }
        .compose(20, 6, 20, 1);
        // The left pane's cells start in column 1 of row 2.
        assert!(grid.cells[2][1].attrs.contains(Attrs::REVERSE));
        assert!(!grid.cells[2][2].attrs.contains(Attrs::REVERSE));
        assert!(
            grid.cells[3][1].attrs.contains(Attrs::REVERSE),
            "a blank too"
        );
        assert!(
            !grid.cells[2][12].attrs.contains(Attrs::REVERSE),
            "not the other pane"
        );
    }
}
