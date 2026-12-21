//! Mouse events on the composed screen.
//!
//! A press on another pane focuses it. A press on a rule between panes drags
//! it; on a floating pane's top rule it moves the pane, and on its bottom
//! right corner it resizes it. Over the focused pane, a program that asked
//! for the mouse gets it; otherwise a drag selects text, and the release
//! copies it. Shift always selects.
//!
//! The pane's holder keeps the selection, on the engine's own, when it can
//! (holder protocol minor 8, through client protocol minor 20): the client
//! sends where the pointer is, the holder selects and highlights, and on
//! the release sends the text, so a soft-wrapped line copies as one line.
//! A double click selects a word, a triple click the whole line, and a drag
//! past the pane's top or bottom scrolls its history at a steady rate while
//! the button is held. The selection stays shown after the release until
//! the next press, or a key typed into the pane. With an older daemon or
//! holder, or in copy mode, which has the holder's selection, the client
//! selects the cells it shows instead, as it did before.
//!
//! A click with `ctrl` or `alt` held, where a click would select, opens the
//! URL or the path under the pointer: in a pane whose program did not ask
//! for the mouse, or with `shift` held too. A program that asked for the
//! mouse gets its own `ctrl`-click, as Neovim jumps to a tag with it. The
//! pane's holder gives the whole line, soft wraps joined (holder protocol
//! minor 8, through client protocol minor 20); with an older one the
//! client reads the row it shows.
//!
//! On the tab bar, a click shows a tab, or the nearest tab a `+3` count
//! hides, and the wheel shows the previous or next tab. A tab dragged along
//! the bar moves to where the pointer is, once the pointer goes past
//! another tab the way it moves (client protocol minor 21). The tab bar's
//! own layout finds the tab under the pointer, so the click lands on what
//! was drawn there.
//!
//! The wheel goes to the pane under the pointer, focused or not, and moves
//! no focus. A program that asked for the mouse gets the wheel; on the
//! alternate screen a program gets arrow keys, unless it turned alternate
//! scroll off; anywhere else the wheel scrolls the pane's viewport through
//! its history, with no mode to leave: the next key typed into the pane
//! brings it back.

use std::time::{Duration, Instant};

use crossterm::event::{Event, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use twyx_core::keys::Mode;
use twyx_core::layout::{Cells, Fractions, LeafId, Placed, Side, rule_at, under};
use twyx_core::links::Target;
use twyx_core::select::Clicks;
use twyx_protocol::client::{PaneState, TOO_OLD_TO_MOVE, ToDaemon};
use twyx_protocol::grid::MouseMode;
use twyx_protocol::holder::{CopyAction, SelectAction, SelectUnit};
use twyx_protocol::input::{InputEvent, KeyCode, KeyEvent, Modifiers};
pub use twyx_protocol::view::Selection;

use crate::chrome::bars::Slot;
use crate::compositor::Scene;
use crate::input;

#[derive(Debug, Clone, Copy)]
enum Drag {
    Rule {
        leaf: LeafId,
        side: Side,
        last: (u16, u16),
    },
    Floating {
        leaf: LeafId,
        start: (u16, u16),
        geometry: Fractions,
        resize: bool,
    },
    Select(Selection),
    /// A selection the pane's holder keeps.
    Held(Held),
    /// The pane took the press; its drags and release go to it too.
    Pane,
    /// A tab dragged along the tab bar.
    Tab {
        tab: u64,
        /// The pointer's last column.
        last: u16,
        /// Whether the user heard that the daemon cannot move tabs.
        told: bool,
    },
}

/// A drag that selects in the pane's holder.
#[derive(Debug, Clone, Copy)]
struct Held {
    pane: u64,
    /// Where the press was, in the pane's cells.
    anchor: (u16, u16),
    unit: SelectUnit,
    /// Whether the holder was told to start: at once for a word or a line,
    /// at the first move off the cell for a plain drag, so a click selects
    /// nothing.
    started: bool,
    /// Where the pointer is, cut to the pane's cells.
    head: (u16, u16),
    /// Rows the pointer is past the pane's top, negative, or its bottom.
    past: i32,
    /// When the history scrolls next, while the pointer is past an edge.
    next_scroll: Option<Instant>,
}

/// How often a drag past a pane's edge scrolls its history.
const AUTOSCROLL: Duration = Duration::from_millis(50);

/// The most lines one step of that scrolls, the further past the edge the
/// faster.
const AUTOSCROLL_LINES: i32 = 4;

/// What the client does with one mouse event.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Send(ToDaemon),
    /// The wheel scrolled the focused pane back in copy mode, as a daemon
    /// from before client protocol minor 18 has it: the client is in copy
    /// mode now.
    OpenCopy,
    /// Put this text on the outer terminal's clipboard.
    Copy(String),
    /// A modifier-click found a URL or a path in a pane's row.
    Open {
        pane: u64,
        target: Target,
    },
    /// A note for the status bar.
    Note(String),
}

/// A press that opens what is under it if the button comes up on the
/// same cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct LinkPress {
    pane: u64,
    /// The cell, in the pane's cells and on the outer terminal.
    local: (u16, u16),
    at: (u16, u16),
}

#[derive(Debug)]
pub struct Mouse {
    drag: Option<Drag>,
    /// Lines one notch of the wheel scrolls.
    pub notch: u16,
    /// Whether the daemon scrolls and sends input to a pane that does not
    /// have the focus: client protocol minor 18 or later.
    pub targets: bool,
    /// Whether the daemon passes on a holder's selection: client protocol
    /// minor 20 or later.
    pub selects: bool,
    /// Whether the daemon moves tabs: client protocol minor 21 or later.
    pub moves_tabs: bool,
    clicks: Clicks,
    /// The pane that shows the selection this client made last.
    shown: Option<u64>,
    /// A modifier-click's press, until its release.
    link: Option<LinkPress>,
}

impl Default for Mouse {
    fn default() -> Self {
        Self::new(twyx_core::config::SCROLL_LINES, true)
    }
}

impl Mouse {
    pub fn new(notch: u16, targets: bool) -> Self {
        Self {
            drag: None,
            notch,
            targets,
            selects: true,
            moves_tabs: true,
            clicks: Clicks::default(),
            shown: None,
            link: None,
        }
    }

    /// When a drag past a pane's edge next scrolls it, if one does.
    pub fn next_scroll(&self) -> Option<Instant> {
        match self.drag {
            Some(Drag::Held(held)) => held.next_scroll,
            _ => None,
        }
    }

    /// Scrolls the history of a pane a drag holds the pointer past the
    /// edge of, when it is time, and keeps the selection's end at the edge.
    pub fn tick(&mut self, now: Instant) -> Vec<Action> {
        let Some(Drag::Held(mut held)) = self.drag else {
            return Vec::new();
        };
        if held.next_scroll.is_none_or(|due| due > now) {
            return Vec::new();
        }
        held.next_scroll = Some(now + AUTOSCROLL);
        self.drag = Some(Drag::Held(held));
        vec![held.extend(scroll_lines(held.past))]
    }

    pub fn selection(&self) -> Option<Selection> {
        match self.drag {
            Some(Drag::Select(selection)) => Some(selection),
            _ => None,
        }
    }

    /// Takes one event, as [`Mouse::handle`] does, and says too whether it
    /// changed what the client draws itself. A press, a release or the
    /// wheel always may. Motion, with a button held or none, changes only a
    /// selection: what it sends to a pane or the daemon is drawn when their
    /// answer comes, so the pointer crossing the screen draws nothing.
    pub fn take(&mut self, scene: &Scene<'_>, mouse: MouseEvent) -> (Vec<Action>, bool) {
        let before = self.selection();
        let actions = self.handle(scene, mouse);
        let changed = !is_motion(mouse.kind)
            || self.selection() != before
            || actions
                .iter()
                .any(|action| matches!(action, Action::OpenCopy));
        (actions, changed)
    }

    pub fn handle(&mut self, scene: &Scene<'_>, mouse: MouseEvent) -> Vec<Action> {
        let at = (mouse.column, mouse.row);
        match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) => self.press(scene, mouse),
            MouseEventKind::Drag(MouseButton::Left) => self.drag(scene, mouse, at),
            MouseEventKind::Up(MouseButton::Left) => self.release(scene, mouse),
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => self.wheel(scene, mouse),
            MouseEventKind::ScrollLeft | MouseEventKind::ScrollRight => self.sideways(scene, mouse),
            _ => to_focused(scene, mouse).into_iter().collect(),
        }
    }

    fn press(&mut self, scene: &Scene<'_>, mouse: MouseEvent) -> Vec<Action> {
        let (col, row) = (mouse.column, mouse.row);
        let placed = scene.placed();
        let mut actions = Vec::new();
        self.link = None;
        // Any press ends the selection shown, wherever it is.
        if let Some(pane) = self.shown.take() {
            actions.push(select(pane, SelectAction::Clear));
        }
        if on_tab_bar(scene, mouse) {
            actions.extend(self.press_tab(scene, col));
            return actions;
        }

        if let Some(floating) = placed
            .iter()
            .rev()
            .find(|p| p.floating && p.holds(col, row))
        {
            if Some(floating.leaf.id) != scene.focus {
                actions.push(Action::Send(ToDaemon::FocusLeaf {
                    leaf: floating.leaf.id,
                }));
            }
            let outer = floating.outer;
            let corner = col + 1 == outer.right() && row + 1 == outer.bottom();
            if (row == outer.y || corner)
                && let Some(geometry) = scene.floating_geometry(floating.leaf.id)
            {
                self.drag = Some(Drag::Floating {
                    leaf: floating.leaf.id,
                    start: (col, row),
                    geometry,
                    resize: corner,
                });
                return actions;
            }
            if !actions.is_empty() {
                return actions;
            }
        } else if let Some((leaf, side)) =
            tab_area(scene).and_then(|area| rule_at(&placed, area, col, row))
        {
            self.drag = Some(Drag::Rule {
                leaf,
                side,
                last: (col, row),
            });
            return actions;
        }

        let Some(target) = under(&placed, col, row) else {
            return actions;
        };
        let shift = mouse.modifiers.contains(KeyModifiers::SHIFT);
        let opens = mouse
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
        // A modifier-click opens what is under it where a click selects:
        // a program that asked for the mouse gets it unless shift is held.
        let link = target
            .leaf
            .terminal()
            .map(|pane| pane.raw())
            .zip(target.local(col, row))
            .filter(|(pane, _)| opens && (shift || !wants_mouse(scene, *pane)))
            .map(|(pane, local)| LinkPress {
                pane,
                local,
                at: (col, row),
            });
        if Some(target.leaf.id) != scene.focus {
            actions.push(Action::Send(ToDaemon::FocusLeaf {
                leaf: target.leaf.id,
            }));
            self.link = link;
            return actions;
        }
        let Some(local) = target.local(col, row) else {
            return actions;
        };
        let Some(pane) = target.leaf.terminal().map(|pane| pane.raw()) else {
            return actions;
        };
        if wants_mouse(scene, pane) && !shift {
            self.drag = Some(Drag::Pane);
            actions.extend(to_focused(scene, mouse));
        } else if self.selects && holder_selects(scene, pane) {
            self.link = link;
            // A modifier-click is a click: a second one opens again
            // rather than selecting a word.
            let count = if link.is_some() {
                self.clicks.reset();
                1
            } else {
                self.clicks.press(Instant::now(), pane, local)
            };
            let unit = match count {
                1 => SelectUnit::Cell,
                2 => SelectUnit::Word,
                _ => SelectUnit::Line,
            };
            let mut held = Held {
                pane,
                anchor: local,
                unit,
                started: false,
                head: local,
                past: 0,
                next_scroll: None,
            };
            // A word or a line shows at once; a plain drag waits to move.
            if unit != SelectUnit::Cell {
                actions.push(held.start());
                self.shown = Some(pane);
            }
            self.drag = Some(Drag::Held(held));
        } else {
            self.link = link;
            self.drag = Some(Drag::Select(Selection {
                pane,
                anchor: local,
                head: local,
            }));
        }
        actions
    }

    /// What a modifier-click opens, once its button came up where it went
    /// down: the line the pane's holder gives, or the client's own row of
    /// a pane whose holder cannot give it.
    fn open(&mut self, scene: &Scene<'_>, press: LinkPress) -> Option<Action> {
        let pane = press.pane;
        let (col, row) = press.local;
        let view = scene.views.get(&pane)?;
        let running = scene
            .panes
            .get(&pane)
            .is_some_and(|info| info.state == PaneState::Running);
        if self.selects && running && view.selects {
            return Some(Action::Send(ToDaemon::LineAt { pane, col, row }));
        }
        let (text, at) = view.line_at(col, row)?;
        let target = twyx_core::links::find(&text, at)?;
        Some(Action::Open { pane, target })
    }

    /// A drag, or the release that ends it, of a selection the holder
    /// keeps: the pointer, cut to the pane's cells, and how far past its
    /// top or bottom it is.
    fn drag_held(&mut self, scene: &Scene<'_>, mut held: Held, at: (u16, u16)) -> Vec<Action> {
        let placed = scene.placed();
        let Some(target) = placed
            .iter()
            .find(|p| p.leaf.terminal().map(|pane| pane.raw()) == Some(held.pane))
        else {
            return Vec::new();
        };
        let inner = target.inner;
        if inner.width == 0 || inner.height == 0 {
            return Vec::new();
        }
        let head = (
            at.0.clamp(inner.x, inner.right() - 1) - inner.x,
            at.1.clamp(inner.y, inner.bottom() - 1) - inner.y,
        );
        let past = if at.1 < inner.y {
            -i32::from(inner.y - at.1)
        } else if at.1 >= inner.bottom() {
            i32::from(at.1 - inner.bottom() + 1)
        } else {
            0
        };
        let mut actions = Vec::new();
        let starts = !held.started;
        if starts {
            if head == held.anchor && past == 0 {
                return actions;
            }
            // A drag is no double click.
            self.clicks.reset();
            actions.push(held.start());
            self.shown = Some(held.pane);
        }
        let scroll = if past != 0 && held.past == 0 {
            // The history scrolls at once, then at a steady rate.
            held.next_scroll = Some(Instant::now() + AUTOSCROLL);
            scroll_lines(past)
        } else {
            0
        };
        if past == 0 {
            held.next_scroll = None;
        }
        if starts || head != held.head || scroll != 0 {
            held.head = head;
            actions.push(held.extend(scroll));
        }
        held.past = past;
        self.drag = Some(Drag::Held(held));
        actions
    }

    fn drag(&mut self, scene: &Scene<'_>, mouse: MouseEvent, at: (u16, u16)) -> Vec<Action> {
        // A drag off the cell is no click.
        if self.link.is_some_and(|press| press.at != at) {
            self.link = None;
        }
        let Some(drag) = self.drag else {
            return to_focused(scene, mouse).into_iter().collect();
        };
        match drag {
            Drag::Rule { leaf, side, last } => {
                let cells = match side {
                    Side::Right => i32::from(at.0) - i32::from(last.0),
                    _ => i32::from(at.1) - i32::from(last.1),
                };
                if cells == 0 {
                    return Vec::new();
                }
                self.drag = Some(Drag::Rule {
                    leaf,
                    side,
                    last: at,
                });
                vec![Action::Send(ToDaemon::DragRule { leaf, side, cells })]
            }
            Drag::Floating {
                leaf,
                start,
                geometry,
                resize,
            } => {
                let Some((cols, rows)) = scene.tab_size() else {
                    return Vec::new();
                };
                let dx = (f32::from(at.0) - f32::from(start.0)) / f32::from(cols.max(1));
                let dy = (f32::from(at.1) - f32::from(start.1)) / f32::from(rows.max(1));
                let geometry = if resize {
                    Fractions {
                        width: geometry.width + dx,
                        height: geometry.height + dy,
                        ..geometry
                    }
                } else {
                    Fractions {
                        x: geometry.x + dx,
                        y: geometry.y + dy,
                        ..geometry
                    }
                };
                vec![Action::Send(ToDaemon::MoveFloating { leaf, geometry })]
            }
            Drag::Held(held) => self.drag_held(scene, held, at),
            Drag::Select(selection) => {
                let placed = scene.placed();
                if let Some(target) = placed
                    .iter()
                    .find(|p| p.leaf.terminal().map(|pane| pane.raw()) == Some(selection.pane))
                {
                    let inner = target.inner;
                    let col = at.0.clamp(inner.x, inner.right().saturating_sub(1)) - inner.x;
                    let row = at.1.clamp(inner.y, inner.bottom().saturating_sub(1)) - inner.y;
                    self.drag = Some(Drag::Select(Selection {
                        head: (col, row),
                        ..selection
                    }));
                }
                Vec::new()
            }
            Drag::Pane => to_focused(scene, mouse).into_iter().collect(),
            Drag::Tab { tab, last, told } => self.drag_tab(scene, tab, last, told, at.0),
        }
    }

    /// A press on the tab bar: a tab shows and can be dragged; a count of
    /// hidden tabs shows the nearest of them.
    fn press_tab(&mut self, scene: &Scene<'_>, column: u16) -> Vec<Action> {
        let Some(workspace) = scene.workspace else {
            return Vec::new();
        };
        let tabs = &workspace.tabs;
        let index = match scene.tab_slot(column) {
            Some(Slot::Tab(index)) => index,
            Some(Slot::Before(count)) => count.saturating_sub(1),
            Some(Slot::After(count)) => tabs.len().saturating_sub(count),
            None => return Vec::new(),
        };
        let Some(tab) = tabs.get(index).map(|tab| tab.tab) else {
            return Vec::new();
        };
        if matches!(scene.tab_slot(column), Some(Slot::Tab(_))) {
            self.drag = Some(Drag::Tab {
                tab,
                last: column,
                told: false,
            });
        }
        if Some(tab) == scene.tab {
            return Vec::new();
        }
        vec![Action::Send(ToDaemon::SelectTab { tab })]
    }

    /// A dragged tab moves to the tab under the pointer once the pointer,
    /// moving that way, is over it: a wide tab dragged past a narrow one
    /// does not swap back while the pointer is still over itself.
    fn drag_tab(
        &mut self,
        scene: &Scene<'_>,
        tab: u64,
        last: u16,
        told: bool,
        column: u16,
    ) -> Vec<Action> {
        self.drag = Some(Drag::Tab {
            tab,
            last: column,
            told,
        });
        let Some(from) = scene
            .workspace
            .and_then(|workspace| workspace.tabs.iter().position(|entry| entry.tab == tab))
        else {
            return Vec::new();
        };
        let Some(Slot::Tab(to)) = scene.tab_slot(column) else {
            return Vec::new();
        };
        let onward = (to > from && column > last) || (to < from && column < last);
        if !onward {
            return Vec::new();
        }
        if !self.moves_tabs {
            if told {
                return Vec::new();
            }
            self.drag = Some(Drag::Tab {
                tab,
                last: column,
                told: true,
            });
            return vec![Action::Note(TOO_OLD_TO_MOVE.to_owned())];
        }
        vec![Action::Send(ToDaemon::MoveTab { tab, to })]
    }

    /// The wheel over the tab bar shows the previous or next tab, and stops
    /// at the ends.
    fn wheel_tab(scene: &Scene<'_>, up: bool) -> Vec<Action> {
        let Some(workspace) = scene.workspace else {
            return Vec::new();
        };
        let at = scene.active_tab();
        let next = if up { at.checked_sub(1) } else { Some(at + 1) };
        match next.and_then(|index| workspace.tabs.get(index)) {
            Some(tab) if Some(tab.tab) != scene.tab => {
                vec![Action::Send(ToDaemon::SelectTab { tab: tab.tab })]
            }
            _ => Vec::new(),
        }
    }

    fn release(&mut self, scene: &Scene<'_>, mouse: MouseEvent) -> Vec<Action> {
        let link = self
            .link
            .take()
            .filter(|press| press.at == (mouse.column, mouse.row));
        if let Some(press) = link {
            self.drag = None;
            return self.open(scene, press).into_iter().collect();
        }
        if let Some(Drag::Held(held)) = self.drag {
            // Where the button came up, then the copy, of what the holder
            // selected: the copy happens on the release.
            let mut actions = self.drag_held(scene, held, (mouse.column, mouse.row));
            if let Some(Drag::Held(held)) = self.drag.take()
                && held.started
            {
                actions.push(select(held.pane, SelectAction::Copy));
            }
            return actions;
        }
        match self.drag.take() {
            Some(Drag::Select(selection)) if selection.anchor != selection.head => {
                let text = scene.selected_text(&selection);
                if text.is_empty() {
                    Vec::new()
                } else {
                    vec![Action::Copy(text)]
                }
            }
            Some(Drag::Pane) | None => to_focused(scene, mouse).into_iter().collect(),
            Some(_) => Vec::new(),
        }
    }

    /// A sideways wheel, which trackpads mix into vertical swipes: only a
    /// program under the pointer that asked for the mouse gets it, and no
    /// other pane moves.
    fn sideways(&self, scene: &Scene<'_>, mouse: MouseEvent) -> Vec<Action> {
        let placed = scene.placed();
        let Some(target) = under(&placed, mouse.column, mouse.row).filter(|p| p.content) else {
            return Vec::new();
        };
        let Some(pane) = target.leaf.terminal().map(|pane| pane.raw()) else {
            return Vec::new();
        };
        let focused = Some(target.leaf.id) == scene.focus;
        let running = scene
            .panes
            .get(&pane)
            .is_some_and(|info| info.state == PaneState::Running);
        if !running || !wants_mouse(scene, pane) || (!focused && !self.targets) {
            return Vec::new();
        }
        local(target, mouse)
            .and_then(|local| input::to_input(Event::Mouse(local)))
            .map(|event| {
                Action::Send(if focused {
                    ToDaemon::Input(event)
                } else {
                    ToDaemon::InputTo { pane, event }
                })
            })
            .into_iter()
            .collect()
    }

    /// The wheel over the pane under the pointer.
    fn wheel(&self, scene: &Scene<'_>, mouse: MouseEvent) -> Vec<Action> {
        if on_tab_bar(scene, mouse) {
            return Self::wheel_tab(scene, mouse.kind == MouseEventKind::ScrollUp);
        }
        let placed = scene.placed();
        let Some(target) = under(&placed, mouse.column, mouse.row).filter(|p| p.content) else {
            return Vec::new();
        };
        let Some(pane) = target.leaf.terminal().map(|pane| pane.raw()) else {
            return Vec::new();
        };
        let Some(view) = scene.views.get(&pane) else {
            return Vec::new();
        };
        let focused = Some(target.leaf.id) == scene.focus;
        let up = mouse.kind == MouseEventKind::ScrollUp;
        let notch = i32::from(self.notch.max(1));
        let lines = if up { -notch } else { notch };
        // The old way, copy mode, for a daemon from before minor 18 or a
        // holder from before minor 7 that outlived an upgrade: neither
        // scrolls a viewport without it, and copy mode reaches only the
        // focused pane.
        let old = !self.targets || !view.viewport.scrolls;
        if old && !focused {
            return Vec::new();
        }
        // Copy mode the user opened scrolls its own cursor, as it always
        // did. A holder that scrolls does that for a Scroll to its pane, so
        // a wheel over another pane never moves the one in copy mode.
        if focused && scene.keymap.mode() == Mode::Copy {
            return vec![Action::Send(if old {
                ToDaemon::Copy(CopyAction::Scroll(lines))
            } else {
                ToDaemon::Scroll { pane, lines }
            })];
        }
        let running = scene
            .panes
            .get(&pane)
            .is_some_and(|info| info.state == PaneState::Running);
        let input = |event: InputEvent| {
            Action::Send(if focused {
                ToDaemon::Input(event)
            } else {
                ToDaemon::InputTo { pane, event }
            })
        };
        if running && view.modes.mouse != MouseMode::Off {
            return local(target, mouse)
                .and_then(|local| input::to_input(Event::Mouse(local)))
                .map(input)
                .into_iter()
                .collect();
        }
        if view.modes.alt_screen {
            // Alternate scroll (DECSET 1007), on unless the program turned it
            // off: the program gets arrow keys, as a terminal sends them.
            if !running || !view.viewport.alternate_scroll {
                return Vec::new();
            }
            let code = if up { KeyCode::Up } else { KeyCode::Down };
            return (0..notch)
                .map(|_| input(InputEvent::Key(KeyEvent::press(code, Modifiers::empty()))))
                .collect();
        }
        // A pane whose holder is gone has no history to scroll.
        if !running {
            return Vec::new();
        }
        if old {
            // Copy mode shows in the status bar and closes with its keys;
            // only up into a history there is.
            return if up && view.viewport.up < view.scrollback {
                vec![
                    Action::OpenCopy,
                    Action::Send(ToDaemon::Copy(CopyAction::Scroll(lines))),
                ]
            } else {
                Vec::new()
            };
        }
        // The holder knows where the viewport is and stops it at either
        // end; down at the live screen moves nothing there. The viewport
        // here is only as new as the pane's last frame, and a burst of
        // notches, up then down, comes before the next one.
        vec![Action::Send(ToDaemon::Scroll { pane, lines })]
    }
}

impl Held {
    fn start(&mut self) -> Action {
        self.started = true;
        select(
            self.pane,
            SelectAction::Start {
                col: self.anchor.0,
                row: self.anchor.1,
                unit: self.unit,
            },
        )
    }

    fn extend(&self, scroll: i32) -> Action {
        select(
            self.pane,
            SelectAction::Extend {
                col: self.head.0,
                row: self.head.1,
                scroll,
            },
        )
    }
}

fn select(pane: u64, action: SelectAction) -> Action {
    Action::Send(ToDaemon::Select { pane, action })
}

/// The lines one step of a drag past an edge scrolls, up when negative.
fn scroll_lines(past: i32) -> i32 {
    past.clamp(-AUTOSCROLL_LINES, AUTOSCROLL_LINES)
}

/// Whether the pane's holder keeps the selection: a holder of minor 8 or
/// later, which still runs, outside copy mode, which has the holder's
/// selection. Copy mode is only ever in the focused pane, where a press
/// selects.
fn holder_selects(scene: &Scene<'_>, pane: u64) -> bool {
    let running = scene
        .panes
        .get(&pane)
        .is_some_and(|info| info.state == PaneState::Running);
    running
        && scene.keymap.mode() != Mode::Copy
        && scene.views.get(&pane).is_some_and(|view| view.selects)
}

/// Whether the pointer moved, with a button held or none.
/// Whether an event is on the tab bar: its row, right of a docked sidebar.
fn on_tab_bar(scene: &Scene<'_>, mouse: MouseEvent) -> bool {
    let bar = scene.tab_bar_area();
    mouse.row == bar.y && mouse.column >= bar.x && mouse.column < bar.right()
}

pub fn is_motion(kind: MouseEventKind) -> bool {
    matches!(kind, MouseEventKind::Moved | MouseEventKind::Drag(_))
}

fn wants_mouse(scene: &Scene<'_>, pane: u64) -> bool {
    scene
        .views
        .get(&pane)
        .is_some_and(|view| view.modes.mouse != MouseMode::Off)
}

/// The event in the focused pane's own cells, cut to its edges.
fn to_focused(scene: &Scene<'_>, mouse: MouseEvent) -> Option<Action> {
    let placed = scene.placed();
    let target = placed
        .iter()
        .find(|p| Some(p.leaf.id) == scene.focus && p.content)?;
    input::to_input(Event::Mouse(local(target, mouse)?))
        .map(|event| Action::Send(ToDaemon::Input(event)))
}

/// The event in a pane's own cells, cut to its edges.
fn local(target: &Placed, mouse: MouseEvent) -> Option<MouseEvent> {
    let inner = target.inner;
    if inner.width == 0 || inner.height == 0 {
        return None;
    }
    Some(MouseEvent {
        column: mouse.column.clamp(inner.x, inner.right() - 1) - inner.x,
        row: mouse.row.clamp(inner.y, inner.bottom() - 1) - inner.y,
        ..mouse
    })
}

/// The area the scene placed the tab's leaves in.
fn tab_area(scene: &Scene<'_>) -> Option<Cells> {
    let (cols, rows) = scene.tab_size()?;
    Some(Cells {
        x: scene.origin(),
        y: 1,
        width: cols,
        height: rows,
    })
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use crossterm::event::KeyModifiers;
    use twyx_core::keys::Keymap;
    use twyx_core::layout::{Axis, Layout, Leaf};
    use twyx_core::pane::PaneId;
    use twyx_core::theme::{Theme, Variant};
    use twyx_protocol::client::{Launch, PaneInfo, TabInfo, WorkspaceInfo};
    use twyx_protocol::input::{MouseAction, MouseButton as Button};
    use twyx_protocol::view::View;

    use super::*;
    use crate::chrome::{Depth, Pen};
    use crate::document::{Documents, Tops};
    use crate::review::Reviews;

    /// Two panes side by side, as `"╭─ p1 ───╮ ╭─ p2 ──╮"`: pane 1's cells
    /// start at column 1 and pane 2's at column 12, both on rows 2 and 3.
    /// Pane 2 has the focus.
    struct Two {
        views: [View; 2],
        states: [PaneState; 2],
        keymap: Keymap,
        /// The holders are from before minor 7, adopted after an upgrade.
        old_holders: bool,
        /// The holders keep the selection: minor 8 or later.
        holders_select: bool,
        /// The modifiers held with each event.
        modifiers: KeyModifiers,
    }

    /// A shell's screen with 100 lines of history, at its live screen.
    fn shell() -> View {
        let mut view = View::new(8, 2);
        view.scrollback = 100;
        view
    }

    impl Two {
        fn new(left: View) -> Self {
            Self {
                views: [left, shell()],
                states: [PaneState::Running, PaneState::Running],
                keymap: Keymap::default(),
                old_holders: false,
                holders_select: true,
                modifiers: KeyModifiers::NONE,
            }
        }

        fn wheel(&self, mouse: &Mouse, up: bool, column: u16) -> Vec<Action> {
            let kind = if up {
                MouseEventKind::ScrollUp
            } else {
                MouseEventKind::ScrollDown
            };
            self.mouse(mouse, kind, column)
        }

        fn mouse(&self, mouse: &Mouse, kind: MouseEventKind, column: u16) -> Vec<Action> {
            let mut mouse_state = Mouse::new(mouse.notch, mouse.targets);
            self.take(&mut mouse_state, kind, column).0
        }

        /// One event to `mouse`, which keeps its drag, on row 2.
        fn take(
            &self,
            mouse: &mut Mouse,
            kind: MouseEventKind,
            column: u16,
        ) -> (Vec<Action>, bool) {
            self.take_at(mouse, kind, column, 2)
        }

        /// One event to `mouse`, which keeps its drag, at a cell.
        fn take_at(
            &self,
            mouse: &mut Mouse,
            kind: MouseEventKind,
            column: u16,
            row: u16,
        ) -> (Vec<Action>, bool) {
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
                    name: "main".to_owned(),
                    layout,
                    lease: Some(1),
                    cols: 20,
                    rows: 4,
                }],
            };
            let info = |pane: u64, state: PaneState| PaneInfo {
                pane,
                cols: 8,
                rows: 2,
                state,
                launch: Launch::Shell,
                cwd: "/home/n/project".to_owned(),
                title: String::new(),
                agent: None,
                resume: None,
            };
            let [first, second] = self.states.clone();
            let panes = HashMap::from([(1, info(1, first)), (2, info(2, second))]);
            let [mut left, mut right] = self.views.clone();
            left.viewport.scrolls = !self.old_holders;
            right.viewport.scrolls = !self.old_holders;
            left.selects = self.holders_select && !self.old_holders;
            right.selects = self.holders_select && !self.old_holders;
            let views = HashMap::from([(1, left), (2, right)]);
            let pen = Pen::on_paper(Theme::sheet(Variant::Dark), Depth::Truecolor);
            let scene = Scene {
                pen: &pen,
                cols: 20,
                rows: 6,
                client: 1,
                workspace: Some(&workspace),
                tab: Some(7),
                focus: Some(LeafId(2)),
                panes: &panes,
                views: &views,
                keymap: &self.keymap,
                selection: None,
                overlay: None,
                notice: None,
                overview: None,
                inbox: &[],
                bells: &std::collections::BTreeSet::new(),
                reviews: &Reviews::default(),
                documents: &Documents::default(),
                tops: &Tops::default(),
                checks: None,
                files: &[],
                files_error: None,
                sidebar: None,
            };
            mouse.take(
                &scene,
                MouseEvent {
                    kind,
                    column,
                    row,
                    modifiers: self.modifiers,
                },
            )
        }
    }

    const LEFT: u16 = 3;
    const RIGHT: u16 = 14;

    fn scroll(pane: u64, lines: i32) -> Vec<Action> {
        vec![Action::Send(ToDaemon::Scroll { pane, lines })]
    }

    fn keys(code: KeyCode, to: Option<u64>) -> Vec<Action> {
        let event = InputEvent::Key(KeyEvent::press(code, Modifiers::empty()));
        let request = match to {
            Some(pane) => ToDaemon::InputTo {
                pane,
                event: event.clone(),
            },
            None => ToDaemon::Input(event),
        };
        vec![Action::Send(request); 3]
    }

    #[test]
    fn the_wheel_scrolls_the_pane_under_the_pointer_without_copy_mode_or_focus() {
        let two = Two::new(shell());
        let mouse = Mouse::default();
        assert_eq!(two.wheel(&mouse, true, LEFT), scroll(1, -3));
        assert_eq!(two.wheel(&mouse, true, RIGHT), scroll(2, -3));
    }

    #[test]
    fn every_notch_reaches_the_holder_which_stops_the_viewport_at_either_end() {
        // The viewport here is only as new as the pane's last frame: a burst
        // of notches, up then down, all come before the next one, so none
        // is dropped on what that frame said.
        let mut two = Two::new(shell());
        let mouse = Mouse::default();
        assert_eq!(two.wheel(&mouse, true, LEFT), scroll(1, -3));
        assert_eq!(two.wheel(&mouse, false, LEFT), scroll(1, 3));
        two.views[0].viewport.up = 100;
        assert_eq!(two.wheel(&mouse, true, LEFT), scroll(1, -3));
        let empty = Two::new(View::new(8, 2));
        assert_eq!(empty.wheel(&mouse, true, LEFT), scroll(1, -3));
    }

    #[test]
    fn copy_mode_from_a_daemon_before_minor_18_opens_only_up_into_history() {
        let old = Mouse::new(3, false);
        let mut two = Two::new(shell());
        two.views[1].viewport.up = 100;
        assert_eq!(two.wheel(&old, true, RIGHT), []);
        two.views[1] = View::new(8, 2);
        assert_eq!(two.wheel(&old, true, RIGHT), []);
        assert_eq!(two.wheel(&old, false, RIGHT), []);
    }

    #[test]
    fn the_wheel_on_the_alternate_screen_sends_arrows_while_alternate_scroll_is_on() {
        let mut two = Two::new(shell());
        two.views[0].modes.alt_screen = true;
        two.views[1].modes.alt_screen = true;
        let mouse = Mouse::default();
        assert_eq!(two.wheel(&mouse, true, LEFT), keys(KeyCode::Up, Some(1)));
        assert_eq!(two.wheel(&mouse, false, RIGHT), keys(KeyCode::Down, None));
        two.views[0].viewport.alternate_scroll = false;
        assert_eq!(two.wheel(&mouse, true, LEFT), []);
        assert_eq!(two.wheel(&mouse, false, LEFT), []);
    }

    #[test]
    fn a_program_that_asked_for_the_mouse_gets_the_wheel_in_its_own_cells() {
        let mut two = Two::new(shell());
        two.views[0].modes.mouse = MouseMode::Click;
        two.views[1].modes.mouse = MouseMode::Click;
        two.views[1].modes.alt_screen = true;
        let mouse = Mouse::default();
        let wheel = |button, col| {
            InputEvent::Mouse(twyx_protocol::input::MouseEvent {
                col,
                row: 0,
                button,
                action: MouseAction::Press,
                mods: Modifiers::empty(),
                pixel_col: None,
                pixel_row: None,
            })
        };
        assert_eq!(
            two.wheel(&mouse, true, LEFT),
            [Action::Send(ToDaemon::InputTo {
                pane: 1,
                event: wheel(Button::WheelUp, 2),
            })]
        );
        assert_eq!(
            two.wheel(&mouse, false, RIGHT),
            [Action::Send(ToDaemon::Input(wheel(Button::WheelDown, 2)))]
        );
    }

    #[test]
    fn copy_mode_the_user_opened_scrolls_as_it_did() {
        let mut two = Two::new(shell());
        two.keymap.open(Mode::Copy);
        let mouse = Mouse::default();
        // The holder scrolls copy mode's cursor for a Scroll to its pane.
        assert_eq!(two.wheel(&mouse, true, RIGHT), scroll(2, -3));
        // Another pane scrolls without copy mode, never the one in it.
        assert_eq!(two.wheel(&mouse, true, LEFT), scroll(1, -3));
        two.old_holders = true;
        assert_eq!(
            two.wheel(&mouse, true, RIGHT),
            [Action::Send(ToDaemon::Copy(CopyAction::Scroll(-3)))]
        );
    }

    #[test]
    fn a_holder_from_before_an_upgrade_scrolls_the_focused_pane_in_copy_mode() {
        let mut two = Two::new(shell());
        two.old_holders = true;
        let mouse = Mouse::default();
        assert_eq!(
            two.wheel(&mouse, true, RIGHT),
            [
                Action::OpenCopy,
                Action::Send(ToDaemon::Copy(CopyAction::Scroll(-3)))
            ]
        );
        // Down at the live screen opens nothing.
        assert_eq!(two.wheel(&mouse, false, RIGHT), []);
        // Copy mode reaches only the focused pane.
        assert_eq!(two.wheel(&mouse, true, LEFT), []);
    }

    #[test]
    fn a_sideways_wheel_reaches_only_a_program_under_the_pointer_that_asked_for_the_mouse() {
        let mut two = Two::new(shell());
        let mouse = Mouse::default();
        for kind in [MouseEventKind::ScrollLeft, MouseEventKind::ScrollRight] {
            // Neither pane asked: nothing moves, the focused pane included.
            assert_eq!(two.mouse(&mouse, kind, LEFT), []);
            assert_eq!(two.mouse(&mouse, kind, RIGHT), []);
        }
        two.views[0].modes.mouse = MouseMode::Click;
        let sent = two.mouse(&mouse, MouseEventKind::ScrollLeft, LEFT);
        assert!(
            matches!(
                sent.as_slice(),
                [Action::Send(ToDaemon::InputTo { pane: 1, .. })]
            ),
            "{sent:?}"
        );
        // The focused pane, which did not ask, still gets nothing.
        assert_eq!(two.mouse(&mouse, MouseEventKind::ScrollLeft, RIGHT), []);
    }

    #[test]
    fn a_pane_whose_holder_is_gone_never_opens_copy_mode() {
        let mut two = Two::new(shell());
        two.states[0] = PaneState::Lost;
        let mouse = Mouse::default();
        // No holder keeps its history.
        assert_eq!(two.wheel(&mouse, true, LEFT), []);
        assert_eq!(two.wheel(&mouse, false, LEFT), []);
        two.views[0].modes.alt_screen = true;
        assert_eq!(two.wheel(&mouse, true, LEFT), []);
        two.views[0].modes.mouse = MouseMode::Click;
        assert_eq!(two.wheel(&mouse, true, LEFT), []);

        let old = Mouse::new(3, false);
        let mut focused = Two::new(shell());
        focused.states[1] = PaneState::Exited { code: 0 };
        assert_eq!(focused.wheel(&old, true, RIGHT), []);
    }

    #[test]
    fn a_daemon_before_minor_18_keeps_the_wheel_on_the_focused_pane_in_copy_mode() {
        let two = Two::new(shell());
        let old = Mouse::new(3, false);
        assert_eq!(two.wheel(&old, true, LEFT), []);
        assert_eq!(
            two.wheel(&old, true, RIGHT),
            [
                Action::OpenCopy,
                Action::Send(ToDaemon::Copy(CopyAction::Scroll(-3)))
            ]
        );
        assert_eq!(two.wheel(&old, false, RIGHT), []);
    }

    #[test]
    fn motion_draws_nothing_unless_it_moves_a_selection() {
        let mut two = Two::new(shell());
        let mut mouse = Mouse::default();
        // The pointer crossing panes that did not ask for the mouse: sent
        // to the focused pane, whose holder drops it, and nothing to draw.
        let (_, changed) = two.take(&mut mouse, MouseEventKind::Moved, LEFT);
        assert!(!changed);
        let (_, changed) = two.take(&mut mouse, MouseEventKind::Moved, RIGHT);
        assert!(!changed);

        // A program that asked for every motion still gets it, and that
        // alone draws nothing: its answer arrives as a frame.
        two.views[1].modes.mouse = MouseMode::Motion;
        let (sent, changed) = two.take(&mut mouse, MouseEventKind::Moved, RIGHT);
        assert!(
            matches!(
                sent.as_slice(),
                [Action::Send(ToDaemon::Input(InputEvent::Mouse(
                    twyx_protocol::input::MouseEvent {
                        action: MouseAction::Motion,
                        button: Button::None,
                        col: 2,
                        ..
                    }
                )))]
            ),
            "{sent:?}"
        );
        assert!(!changed);
        // So does a drag the program took.
        let (_, changed) = two.take(&mut mouse, MouseEventKind::Down(MouseButton::Left), RIGHT);
        assert!(changed, "a press may change what is drawn");
        let (sent, changed) = two.take(&mut mouse, MouseEventKind::Drag(MouseButton::Left), 15);
        assert!(matches!(
            sent.as_slice(),
            [Action::Send(ToDaemon::Input(_))]
        ));
        assert!(!changed);
        two.take(&mut mouse, MouseEventKind::Up(MouseButton::Left), 15);

        // A drag that selects text draws the selection as it grows, and
        // not again while it stays the same, where the client selects.
        two.views[1].modes.mouse = MouseMode::Off;
        two.holders_select = false;
        two.take(&mut mouse, MouseEventKind::Down(MouseButton::Left), RIGHT);
        let (_, changed) = two.take(&mut mouse, MouseEventKind::Drag(MouseButton::Left), 16);
        assert!(changed);
        let (_, changed) = two.take(&mut mouse, MouseEventKind::Drag(MouseButton::Left), 16);
        assert!(!changed);
    }

    #[test]
    fn a_notch_scrolls_the_lines_the_config_gives() {
        let two = Two::new(shell());
        assert_eq!(two.wheel(&Mouse::new(5, true), true, LEFT), scroll(1, -5));
    }

    const DOWN: MouseEventKind = MouseEventKind::Down(MouseButton::Left);
    const UP: MouseEventKind = MouseEventKind::Up(MouseButton::Left);
    const DRAG: MouseEventKind = MouseEventKind::Drag(MouseButton::Left);

    fn select(pane: u64, action: SelectAction) -> Action {
        Action::Send(ToDaemon::Select { pane, action })
    }

    fn start(col: u16, row: u16, unit: SelectUnit) -> Action {
        select(2, SelectAction::Start { col, row, unit })
    }

    fn extend(col: u16, row: u16, scroll: i32) -> Action {
        select(2, SelectAction::Extend { col, row, scroll })
    }

    #[test]
    fn a_drag_selects_in_the_holder_and_the_release_copies() {
        let two = Two::new(shell());
        let mut mouse = Mouse::default();
        // A click alone selects nothing.
        assert_eq!(two.take(&mut mouse, DOWN, RIGHT).0, []);
        assert_eq!(two.take(&mut mouse, UP, RIGHT).0, []);
        assert_eq!(two.take(&mut mouse, DOWN, RIGHT + 1).0, []);
        // The first move off the cell starts it there.
        assert_eq!(
            two.take(&mut mouse, DRAG, RIGHT + 3).0,
            [start(3, 0, SelectUnit::Cell), extend(5, 0, 0)]
        );
        assert_eq!(two.take(&mut mouse, DRAG, RIGHT + 3).0, []);
        assert_eq!(
            two.take(&mut mouse, UP, RIGHT + 4).0,
            [extend(6, 0, 0), select(2, SelectAction::Copy)]
        );
        // The next press ends it, and is no double click after a drag.
        assert_eq!(
            two.take(&mut mouse, DOWN, RIGHT + 4).0,
            [select(2, SelectAction::Clear)]
        );
        assert_eq!(two.take(&mut mouse, UP, RIGHT + 4).0, []);
    }

    #[test]
    fn a_double_click_selects_a_word_and_a_triple_click_a_line() {
        let two = Two::new(shell());
        let mut mouse = Mouse::default();
        two.take(&mut mouse, DOWN, RIGHT);
        two.take(&mut mouse, UP, RIGHT);
        assert_eq!(
            two.take(&mut mouse, DOWN, RIGHT).0,
            [start(2, 0, SelectUnit::Word)]
        );
        assert_eq!(
            two.take(&mut mouse, UP, RIGHT).0,
            [select(2, SelectAction::Copy)]
        );
        assert_eq!(
            two.take(&mut mouse, DOWN, RIGHT).0,
            [
                select(2, SelectAction::Clear),
                start(2, 0, SelectUnit::Line)
            ]
        );
        // A drag after it extends by lines.
        assert_eq!(two.take_at(&mut mouse, DRAG, RIGHT, 3).0, [extend(2, 1, 0)]);
        assert_eq!(
            two.take_at(&mut mouse, UP, RIGHT, 3).0,
            [select(2, SelectAction::Copy)]
        );
    }

    #[test]
    fn a_drag_past_the_edge_scrolls_the_history_while_it_is_held() {
        let two = Two::new(shell());
        let mut mouse = Mouse::default();
        two.take_at(&mut mouse, DOWN, RIGHT, 3);
        // Pane 2's cells are on rows 2 and 3: two rows above them, it
        // scrolls two lines at once, with the end on its top row.
        assert_eq!(
            two.take_at(&mut mouse, DRAG, RIGHT, 0).0,
            [start(2, 1, SelectUnit::Cell), extend(2, 0, -2)]
        );
        let due = mouse.next_scroll().expect("a scroll to come");
        assert_eq!(mouse.tick(due - Duration::from_millis(1)), []);
        assert_eq!(mouse.tick(due), [extend(2, 0, -2)]);
        assert!(mouse.next_scroll().is_some_and(|next| next > due));
        // Back over the pane it stops.
        assert_eq!(two.take_at(&mut mouse, DRAG, RIGHT, 3).0, [extend(2, 1, 0)]);
        assert_eq!(mouse.next_scroll(), None);
        // Below it, it scrolls down.
        assert_eq!(
            two.take_at(&mut mouse, DRAG, RIGHT + 1, 4).0,
            [extend(3, 1, 1)]
        );
        assert_eq!(
            two.take_at(&mut mouse, UP, RIGHT + 1, 4).0,
            [select(2, SelectAction::Copy)]
        );
        assert_eq!(mouse.next_scroll(), None, "the release ends it");
    }

    #[test]
    fn an_older_daemon_or_holder_or_copy_mode_selects_in_the_client() {
        let copies = |two: &Two, mouse: &mut Mouse| {
            two.take(mouse, DOWN, RIGHT);
            two.take(mouse, DRAG, RIGHT + 3);
            assert!(mouse.selection().is_some(), "the client selects");
            two.take(mouse, UP, RIGHT + 3).0
        };
        let mut two = Two::new(shell());
        two.holders_select = false;
        // The view is blank: the client copies nothing.
        assert_eq!(copies(&two, &mut Mouse::default()), []);
        let two = Two::new(shell());
        let mut old = Mouse {
            selects: false,
            ..Mouse::default()
        };
        assert_eq!(copies(&two, &mut old), []);
        let mut two = Two::new(shell());
        two.keymap.open(Mode::Copy);
        assert_eq!(copies(&two, &mut Mouse::default()), []);
    }

    fn line_at(pane: u64, col: u16) -> Vec<Action> {
        vec![Action::Send(ToDaemon::LineAt { pane, col, row: 0 })]
    }

    #[test]
    fn a_modifier_click_asks_the_holder_for_the_line_under_it() {
        let mut two = Two::new(shell());
        let mut mouse = Mouse::default();
        for modifiers in [KeyModifiers::CONTROL, KeyModifiers::ALT] {
            two.modifiers = modifiers;
            assert_eq!(two.take(&mut mouse, DOWN, RIGHT).0, []);
            assert_eq!(two.take(&mut mouse, UP, RIGHT).0, line_at(2, 2));
            // Twice is no double click: it asks again.
            assert_eq!(two.take(&mut mouse, DOWN, RIGHT).0, []);
            assert_eq!(two.take(&mut mouse, UP, RIGHT).0, line_at(2, 2));
        }
        // On another pane, it focuses it too.
        two.modifiers = KeyModifiers::CONTROL;
        assert_eq!(
            two.take(&mut mouse, DOWN, LEFT).0,
            [Action::Send(ToDaemon::FocusLeaf { leaf: LeafId(1) })]
        );
        assert_eq!(two.take(&mut mouse, UP, LEFT).0, line_at(1, 2));
        // A plain click asks nothing.
        two.modifiers = KeyModifiers::NONE;
        two.take(&mut mouse, DOWN, RIGHT);
        assert_eq!(two.take(&mut mouse, UP, RIGHT).0, []);
    }

    #[test]
    fn a_modifier_drag_still_selects() {
        let mut two = Two::new(shell());
        two.modifiers = KeyModifiers::CONTROL;
        let mut mouse = Mouse::default();
        assert_eq!(two.take(&mut mouse, DOWN, RIGHT).0, []);
        assert_eq!(
            two.take(&mut mouse, DRAG, RIGHT + 3).0,
            [start(2, 0, SelectUnit::Cell), extend(5, 0, 0)]
        );
        // Back on the cell it started on, it is still a drag.
        assert_eq!(two.take(&mut mouse, DRAG, RIGHT).0, [extend(2, 0, 0)]);
        assert_eq!(
            two.take(&mut mouse, UP, RIGHT).0,
            [select(2, SelectAction::Copy)]
        );
    }

    #[test]
    fn a_program_that_asked_for_the_mouse_gets_its_ctrl_click_unless_shift_is_held() {
        let mut two = Two::new(shell());
        two.views[1].modes.mouse = MouseMode::Click;
        two.modifiers = KeyModifiers::CONTROL;
        let mut mouse = Mouse::default();
        assert!(matches!(
            two.take(&mut mouse, DOWN, RIGHT).0.as_slice(),
            [Action::Send(ToDaemon::Input(_))]
        ));
        assert!(matches!(
            two.take(&mut mouse, UP, RIGHT).0.as_slice(),
            [Action::Send(ToDaemon::Input(_))]
        ));
        two.modifiers = KeyModifiers::CONTROL | KeyModifiers::SHIFT;
        assert_eq!(two.take(&mut mouse, DOWN, RIGHT).0, []);
        assert_eq!(two.take(&mut mouse, UP, RIGHT).0, line_at(2, 2));
    }

    #[test]
    fn an_older_holder_or_daemon_opens_what_the_row_shows() {
        let mut view = shell();
        for (cell, ch) in view.cells[0].iter_mut().zip("a.rs:3".chars()) {
            cell.text = ch.to_string();
        }
        let mut two = Two::new(shell());
        two.views[1] = view;
        two.modifiers = KeyModifiers::ALT;
        let opens = Action::Open {
            pane: 2,
            target: Target::Path {
                path: "a.rs".to_owned(),
                line: Some(3),
                col: None,
            },
        };
        two.holders_select = false;
        let mut mouse = Mouse::default();
        two.take(&mut mouse, DOWN, RIGHT);
        assert_eq!(
            two.take(&mut mouse, UP, RIGHT).0,
            std::slice::from_ref(&opens)
        );
        two.holders_select = true;
        let mut old = Mouse {
            selects: false,
            ..Mouse::default()
        };
        two.take(&mut old, DOWN, RIGHT);
        assert_eq!(two.take(&mut old, UP, RIGHT).0, [opens]);
        // A blank cell opens nothing.
        two.take(&mut old, DOWN, RIGHT + 4);
        assert_eq!(two.take(&mut old, UP, RIGHT + 4).0, []);
    }

    /// A tab bar `cols` wide over tabs named by `names`, with ids from 10,
    /// showing the tab at `active`; the tab at `zoomed` zooms a pane.
    struct Bar {
        names: Vec<String>,
        cols: u16,
        active: usize,
        zoomed: Option<usize>,
        keymap: Keymap,
    }

    impl Bar {
        fn new(names: &[&str], cols: u16, active: usize) -> Self {
            Self {
                names: names.iter().map(|name| (*name).to_owned()).collect(),
                cols,
                active,
                zoomed: None,
                keymap: Keymap::default(),
            }
        }

        fn tab(index: usize) -> u64 {
            10 + index as u64
        }

        fn workspace(&self) -> WorkspaceInfo {
            WorkspaceInfo {
                workspace: 1,
                name: "default".to_owned(),
                directory: "/home/n/project".to_owned(),
                worktree: None,
                tabs: self
                    .names
                    .iter()
                    .enumerate()
                    .map(|(index, name)| {
                        let mut layout = Layout::default();
                        let pane = 100 + index as u64;
                        layout.split(
                            None,
                            Leaf::pane(LeafId(pane), PaneId::from_raw(pane)),
                            Axis::Row,
                        );
                        if self.zoomed == Some(index) {
                            layout.zoomed = Some(LeafId(pane));
                        }
                        TabInfo {
                            tab: Self::tab(index),
                            name: name.clone(),
                            layout,
                            lease: Some(1),
                            cols: self.cols,
                            rows: 4,
                        }
                    })
                    .collect(),
            }
        }

        fn with_scene<T>(&self, run: impl FnOnce(&Scene<'_>) -> T) -> T {
            let workspace = self.workspace();
            let panes = HashMap::new();
            let views = HashMap::new();
            let pen = Pen::on_paper(Theme::sheet(Variant::Dark), Depth::Truecolor);
            let scene = Scene {
                pen: &pen,
                cols: self.cols,
                rows: 6,
                client: 1,
                workspace: Some(&workspace),
                tab: Some(Self::tab(self.active)),
                focus: None,
                panes: &panes,
                views: &views,
                bells: &std::collections::BTreeSet::new(),
                keymap: &self.keymap,
                selection: None,
                overlay: None,
                notice: None,
                overview: None,
                inbox: &[],
                reviews: &Reviews::default(),
                documents: &Documents::default(),
                tops: &Tops::default(),
                checks: None,
                files: &[],
                files_error: None,
                sidebar: None,
            };
            run(&scene)
        }

        fn take(&self, mouse: &mut Mouse, kind: MouseEventKind, column: u16) -> Vec<Action> {
            self.with_scene(|scene| {
                mouse
                    .take(
                        scene,
                        MouseEvent {
                            kind,
                            column,
                            row: 0,
                            modifiers: KeyModifiers::NONE,
                        },
                    )
                    .0
            })
        }

        /// The tab bar as it is drawn.
        fn drawn(&self) -> String {
            self.row(0)
        }

        /// One row of the screen as it is drawn.
        fn row(&self, row: usize) -> String {
            self.with_scene(|scene| {
                scene.compose().cells[row]
                    .iter()
                    .map(|cell| cell.text.chars().next().unwrap_or(' '))
                    .collect()
            })
        }

        /// The first column the drawn bar shows `text` at.
        fn column_of(&self, text: &str) -> u16 {
            let drawn = self.drawn();
            let at = drawn
                .find(text)
                .unwrap_or_else(|| panic!("{text:?} in {drawn:?}"));
            drawn[..at].chars().count() as u16
        }
    }

    fn select_tab(index: usize) -> Vec<Action> {
        vec![Action::Send(ToDaemon::SelectTab {
            tab: Bar::tab(index),
        })]
    }

    #[test]
    fn a_click_on_the_tab_bar_shows_the_tab_drawn_under_it() {
        let bar = Bar::new(&["edit", "logs", "tests"], 60, 0);
        let mut mouse = Mouse::default();
        assert_eq!(
            bar.take(&mut mouse, DOWN, bar.column_of("2 logs")),
            select_tab(1)
        );
        bar.take(&mut mouse, UP, bar.column_of("2 logs"));
        assert_eq!(
            bar.take(&mut mouse, DOWN, bar.column_of("tests") + 4),
            select_tab(2)
        );
        bar.take(&mut mouse, UP, 0);
        // The shown tab, the padding and the workspace name show nothing.
        assert_eq!(bar.take(&mut mouse, DOWN, bar.column_of("1 edit")), []);
        bar.take(&mut mouse, UP, 0);
        assert_eq!(bar.take(&mut mouse, DOWN, 0), []);
        bar.take(&mut mouse, UP, 0);
        assert_eq!(bar.take(&mut mouse, DOWN, bar.column_of("default")), []);
    }

    #[test]
    fn a_click_finds_the_tab_where_a_full_bar_draws_it() {
        let names = [
            "alpha", "bravo", "charlie", "delta", "echo", "foxtrot", "golf",
        ];
        let bar = Bar::new(&names, 30, 4);
        let drawn = bar.drawn();
        // The bar shows the active tab and its neighbours, and counts the rest.
        assert!(drawn.contains("5 echo"), "{drawn:?}");
        assert!(drawn.contains('+'), "{drawn:?}");
        assert!(!drawn.contains("alpha"), "{drawn:?}");
        bar.with_scene(|scene| {
            for (index, name) in names.iter().enumerate() {
                let label = format!("{} {name}", index + 1);
                if let Some(at) = drawn.find(&label) {
                    let column = drawn[..at].chars().count() as u16;
                    for column in column..column + label.chars().count() as u16 {
                        assert_eq!(scene.tab_slot(column), Some(Slot::Tab(index)), "{label}");
                    }
                }
            }
        });
        let mut mouse = Mouse::default();
        // A count of hidden tabs shows the nearest of them.
        let left = bar.column_of("+");
        let hidden = drawn[left as usize + 1..]
            .split(' ')
            .next()
            .and_then(|count| count.parse::<usize>().ok())
            .expect("a count");
        assert_eq!(bar.take(&mut mouse, DOWN, left), select_tab(hidden - 1));
        bar.take(&mut mouse, UP, left);
        let right = drawn.rfind('+').expect("a count at the right") as u16;
        assert_ne!(left, right);
        let after = drawn[right as usize + 1..]
            .split(' ')
            .next()
            .and_then(|count| count.parse::<usize>().ok())
            .expect("a count");
        assert_eq!(
            bar.take(&mut mouse, DOWN, right),
            select_tab(names.len() - after)
        );
        // A tab too wide for the bar is cut, alone, and still takes the
        // click to its last cell.
        let wide = Bar::new(&["a-very-long-tab-name-that-cannot-fit", "b"], 20, 0);
        assert!(
            wide.drawn().starts_with("  1 a-very-long-tab-"),
            "{:?}",
            wide.drawn()
        );
        wide.with_scene(|scene| {
            assert_eq!(scene.tab_slot(19), Some(Slot::Tab(0)));
            assert_eq!(scene.tab_slot(0), None);
        });
    }

    #[test]
    fn the_wheel_over_the_tab_bar_goes_to_the_previous_or_next_tab() {
        let mut mouse = Mouse::default();
        let wheel = |active: usize, kind: MouseEventKind, mouse: &mut Mouse| {
            Bar::new(&["a", "b", "c"], 40, active).take(mouse, kind, 20)
        };
        assert_eq!(
            wheel(1, MouseEventKind::ScrollUp, &mut mouse),
            select_tab(0)
        );
        assert_eq!(
            wheel(1, MouseEventKind::ScrollDown, &mut mouse),
            select_tab(2)
        );
        // It stops at the ends.
        assert_eq!(wheel(0, MouseEventKind::ScrollUp, &mut mouse), []);
        assert_eq!(wheel(2, MouseEventKind::ScrollDown, &mut mouse), []);
    }

    #[test]
    fn a_tab_dragged_past_another_moves_there_and_a_daemon_before_minor_21_is_not_asked() {
        let names = ["wide-tab-name", "b", "c"];
        let bar = Bar::new(&names, 60, 0);
        let start = bar.column_of("1 wide");
        let over_b = bar.column_of("2 b");
        let over_c = bar.column_of("3 c");
        let mut mouse = Mouse::default();
        assert_eq!(bar.take(&mut mouse, DOWN, start), []);
        // Still over itself: nothing moves.
        assert_eq!(bar.take(&mut mouse, DRAG, start + 3), []);
        assert_eq!(
            bar.take(&mut mouse, DRAG, over_b),
            [Action::Send(ToDaemon::MoveTab {
                tab: Bar::tab(0),
                to: 1
            })]
        );
        // The daemon moved it: the wide tab is second now, and the pointer,
        // still going right, is over it.
        let moved = Bar::new(&["b", "wide-tab-name", "c"], 60, 1);
        let mut dragged = Mouse::default();
        moved.take(&mut dragged, DOWN, moved.column_of("2 wide"));
        assert_eq!(
            moved.take(&mut dragged, DRAG, moved.column_of("2 wide") + 1),
            []
        );
        // Back left over the narrow tab moves it back.
        assert_eq!(
            moved.take(&mut dragged, DRAG, moved.column_of("1 b")),
            [Action::Send(ToDaemon::MoveTab {
                tab: Bar::tab(1),
                to: 0
            })]
        );
        // The pointer going left over a tab to the right moves nothing.
        let mut back = Mouse::default();
        bar.take(&mut back, DOWN, start);
        bar.take(&mut back, DRAG, over_c + 1);
        assert_eq!(bar.take(&mut back, DRAG, over_c), []);
        assert_eq!(bar.take(&mut back, UP, over_c), []);
        // A daemon before minor 21 cannot move tabs: one note, no request.
        let mut old = Mouse {
            moves_tabs: false,
            ..Mouse::default()
        };
        bar.take(&mut old, DOWN, start);
        assert_eq!(
            bar.take(&mut old, DRAG, over_b),
            [Action::Note(TOO_OLD_TO_MOVE.to_owned())]
        );
        assert_eq!(bar.take(&mut old, DRAG, over_c), []);
        assert_eq!(bar.take(&mut old, UP, over_c), []);
    }

    #[test]
    fn a_zoomed_tab_is_marked_on_the_tab_bar_and_its_pane_on_its_frame() {
        let mut bar = Bar::new(&["edit", "logs"], 60, 1);
        assert!(!bar.drawn().contains(" Z "), "{:?}", bar.drawn());
        bar.zoomed = Some(0);
        assert!(bar.drawn().contains("1 edit Z "), "{:?}", bar.drawn());
        bar.active = 0;
        let frame = bar.row(1);
        assert!(frame.contains("zoomed"), "{frame:?}");
    }
}
