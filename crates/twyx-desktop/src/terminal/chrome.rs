//! The tab bar, the status bar and the key sheet around the tab area.

use gpui::prelude::*;
use gpui::{
    AnyElement, Bounds, Context, Div, FontWeight, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, ScrollWheelEvent, Window, div, point, px, size,
};
use twyx_core::keys::{Mode, SheetSection};
use twyx_core::text::{self, cut};
use twyx_core::theme::{BELL, DESKTOP, ZOOMED};
use twyx_protocol::client::{TABS_MINOR, TOO_OLD_TO_MOVE, ToDaemon, WorkspaceInfo};

use super::Terminal;
use crate::paint::Tones;
use crate::panes::Travel;

/// The longest tab label, in characters.
const TAB_LABEL: usize = 24;

/// The key sheet's distance from the window's edges.
const SHEET_MARGIN: f32 = DESKTOP.unit * 8.0;
/// The narrowest a column of the key sheet gets.
const SHEET_COLUMN: f32 = DESKTOP.unit * 64.0;
/// One line of the key sheet.
const SHEET_ROW: f32 = DESKTOP.unit * 5.5;

/// What the tab bar shows of one tab.
struct TabLabel {
    tab: u64,
    /// Its number and name.
    name: String,
    /// A pane in it rang its bell unseen.
    bell: bool,
    /// A pane in it is zoomed.
    zoomed: bool,
}

/// The wheel travel, in pixels, that goes one tab along the tab bar.
const TAB_WHEEL_STEP: f32 = 48.0;

impl Terminal {
    /// Shows the previous or the next tab, stopping at the ends, as the
    /// wheel over the tab bar does.
    fn step_tab(&mut self, back: bool) {
        let next = {
            let shared = self.shared();
            let Some(workspace) = shared.workspace.as_ref() else {
                return;
            };
            let at = workspace
                .tabs
                .iter()
                .position(|tab| Some(tab.tab) == shared.tab)
                .unwrap_or(0);
            let index = if back {
                at.checked_sub(1)
            } else {
                Some(at + 1)
            };
            index
                .and_then(|index| workspace.tabs.get(index))
                .map(|tab| tab.tab)
                .filter(|tab| Some(*tab) != shared.tab)
        };
        if let Some(tab) = next {
            self.request(ToDaemon::SelectTab { tab });
        }
    }

    /// The pointer moved over the tab at `over` while a tab is dragged: the
    /// dragged tab moves there once the pointer, moving that way, is over
    /// it, so a wide tab dragged past a narrow one does not swap back.
    fn drag_tab(&mut self, over: usize, x: f32) {
        let Some((tab, last, told)) = self.tab_drag else {
            return;
        };
        self.tab_drag = Some((tab, x, told));
        let (from, minor) = {
            let shared = self.shared();
            let from = shared
                .workspace
                .as_ref()
                .and_then(|workspace| workspace.tabs.iter().position(|entry| entry.tab == tab));
            (from, shared.minor)
        };
        let Some(from) = from else {
            return;
        };
        if !((over > from && x > last) || (over < from && x < last)) {
            return;
        }
        if minor < TABS_MINOR {
            if !told {
                self.tab_drag = Some((tab, x, true));
                self.shared().workspaces.message = Some(TOO_OLD_TO_MOVE.to_owned());
            }
            return;
        }
        self.request(ToDaemon::MoveTab { tab, to: over });
    }

    /// A tab's width: its label and marks in the body face, a blank before
    /// each mark, and a pad each side.
    fn tab_width(&self, label: &TabLabel) -> f32 {
        let marks = usize::from(label.bell) + usize::from(label.zoomed);
        let cells = text::width(&label.name) + 2 * marks;
        cells as f32 * f32::from(self.metrics.cell_width) + 4.0 * DESKTOP.pad
    }

    /// The tabs of the workspace, numbered; a click shows one. The pencil
    /// mark under the active tab travels when the tab changes.
    pub(super) fn tab_bar(&mut self, tones: Tones, reduced: bool, cx: &mut Context<Self>) -> Div {
        let (tabs, active, workspace) = {
            let shared = self.shared();
            let tabs: Vec<TabLabel> = shared
                .workspace
                .iter()
                .flat_map(|workspace| &workspace.tabs)
                .enumerate()
                .map(|(number, tab)| {
                    let label = tab.label(|leaf| shared.title(leaf));
                    TabLabel {
                        tab: tab.tab,
                        name: format!("{} {}", number + 1, cut(&label, TAB_LABEL)),
                        bell: tab
                            .layout
                            .panes()
                            .iter()
                            .any(|pane| shared.workspaces.bells.contains(&pane.raw())),
                        zoomed: tab.layout.zoomed.is_some(),
                    }
                })
                .collect();
            let workspace = shared
                .workspace
                .as_ref()
                // Which machine takes the input shows with it.
                .map(|shown| {
                    shared
                        .workspaces
                        .titled(&shared.workspaces.view, &shown.name)
                })
                .unwrap_or_default();
            (tabs, shared.tab, workspace)
        };

        let mut bar = div()
            .relative()
            .h(px(DESKTOP.tab_bar))
            .flex_shrink_0()
            .flex()
            .flex_row()
            .border_b(px(DESKTOP.rule))
            .border_color(tones.rule)
            .on_scroll_wheel(cx.listener(|this, event: &ScrollWheelEvent, _, cx| {
                this.tab_wheel += f32::from(event.delta.pixel_delta(px(DESKTOP.unit * 5.0)).y);
                while this.tab_wheel.abs() >= TAB_WHEEL_STEP {
                    let back = this.tab_wheel > 0.0;
                    this.tab_wheel -= TAB_WHEEL_STEP.copysign(this.tab_wheel);
                    this.step_tab(back);
                }
                cx.stop_propagation();
            }));
        let mut left = 0.0;
        let mut mark = None;
        let blank = self.metrics.cell_width;
        for (index, label) in tabs.into_iter().enumerate() {
            let width = self.tab_width(&label);
            let tab = label.tab;
            let current = Some(tab) == active;
            if current {
                mark = Some((
                    tab,
                    Bounds::new(point(px(left), px(0.0)), size(px(width), px(DESKTOP.mark))),
                ));
            }
            left += width;
            bar = bar.child(
                div()
                    .w(px(width))
                    .h_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(if current { tones.ink } else { tones.graphite })
                    .when(current, |tab| tab.font_weight(FontWeight::SEMIBOLD))
                    .child(label.name)
                    // The marks and their order are the TUI's.
                    .when(label.bell, |tab| {
                        tab.child(
                            div()
                                .pl(blank)
                                .when(!current, |mark| mark.text_color(tones.bell()))
                                .child(BELL.to_string()),
                        )
                    })
                    .when(label.zoomed, |tab| {
                        tab.child(div().pl(blank).child(ZOOMED.to_string()))
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                            this.request(ToDaemon::SelectTab { tab });
                            this.tab_drag = Some((tab, f32::from(event.position.x), false));
                            cx.stop_propagation();
                        }),
                    )
                    .on_mouse_move(cx.listener(move |this, event: &MouseMoveEvent, _, cx| {
                        if event.pressed_button != Some(MouseButton::Left) {
                            this.tab_drag = None;
                            return;
                        }
                        this.drag_tab(index, f32::from(event.position.x));
                        cx.notify();
                    }))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|this, _: &MouseUpEvent, _, _| this.tab_drag = None),
                    ),
            );
        }
        bar = bar.child(
            div()
                .flex_1()
                .flex()
                .items_center()
                .justify_end()
                .pr(px(DESKTOP.pad * 2.0))
                .text_size(px(DESKTOP.size.caption))
                .text_color(tones.graphite)
                .child(workspace),
        );
        let Some((tab, to)) = mark else {
            self.tab_mark = None;
            return bar;
        };
        let travel = self.tab_mark.get_or_insert_with(|| Travel::at(tab, to));
        travel.go(tab, to, reduced);
        let at = travel.now(reduced);
        bar.child(
            div()
                .absolute()
                .bottom(px(-DESKTOP.rule))
                .left(at.origin.x)
                .w(at.size.width)
                .h(px(DESKTOP.mark))
                .bg(tones.accent),
        )
    }

    /// The mode, where the client is, who sizes the panes, and the keys the
    /// mode takes.
    pub(super) fn status_bar(&self, tones: Tones, cx: &mut Context<Self>) -> Div {
        // Fields of the client's own words keep their room; a name in one
        // that may shrink ends with an ellipsis.
        let field = |child: Div| {
            child
                .h_full()
                .min_w(px(0.0))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(DESKTOP.unit))
                .px(px(DESKTOP.pad * 2.0))
                .border_r(px(DESKTOP.rule))
                .border_color(tones.rule)
        };
        let height = px(DESKTOP.status_bar - DESKTOP.rule);
        let hint = |key: String, word: String| {
            div()
                .h(height)
                .flex_shrink_0()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(DESKTOP.unit))
                .child(div().font_weight(FontWeight::SEMIBOLD).child(key))
                .child(div().text_color(tones.graphite).child(word))
        };

        let mode = self.keymap.mode();
        let (location, sized_elsewhere, message, copy, front) = {
            let shared = self.shared();
            let location = shared.workspace.as_ref().map(WorkspaceInfo::location);
            let lease = shared.tab_info().and_then(|tab| tab.lease);
            // Copy mode's search count or note, from the pane it is in.
            let copy = super::focused_pane(&shared)
                .and_then(|pane| shared.views.get(&pane))
                .filter(|_| mode == Mode::Copy)
                .map(|view| view.copy.line())
                .filter(|line| !line.is_empty());
            (
                location,
                lease.is_some_and(|holder| holder != shared.client),
                self.config_error
                    .clone()
                    .or_else(|| shared.workspaces.message.clone())
                    .or_else(|| shared.workspaces.away())
                    // Where a server of the worktree under the cursor is, or
                    // why its machine is not there.
                    .or_else(|| {
                        let workspaces = &shared.workspaces;
                        let row = workspaces.rows.get(workspaces.cursor)?;
                        (mode == Mode::Workspace && !row.note.is_empty()).then(|| row.note.clone())
                    }),
                copy,
                self.front(&shared),
            )
        };
        let moving = matches!(self.drag, Some(super::Drag::Move { .. }));
        let hints = match mode {
            _ if moving => vec![
                ("edge".to_owned(), "split".to_owned()),
                ("middle".to_owned(), "stack".to_owned()),
                (
                    if cfg!(target_os = "macos") {
                        "option"
                    } else {
                        "alt"
                    }
                    .to_owned(),
                    "float".to_owned(),
                ),
            ],
            Mode::Normal => {
                let prefix = self.keymap.prefix.to_string();
                vec![
                    (prefix.clone(), "commands".to_owned()),
                    (format!("{prefix} ?"), "keys".to_owned()),
                ]
            }
            _ => self.keymap.hints(),
        };
        // The first hint is the way out, so it always has its room. Hints
        // that do not fit after it wrap below the bar, out of sight.
        let caption = f32::from(self.metrics.cell_width) * DESKTOP.size.caption / DESKTOP.size.body;
        let first = hints.first().map_or(0.0, |(key, word)| {
            (text::width(key) + text::width(word) + 1) as f32 * caption + 5.0 * DESKTOP.pad
        });

        let mut bar = div()
            .h(px(DESKTOP.status_bar))
            .flex_shrink_0()
            .flex()
            .flex_row()
            .border_t(px(DESKTOP.rule))
            .border_color(tones.rule)
            .text_size(px(DESKTOP.size.caption))
            .child(field(
                div()
                    .text_color(tones.accent)
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(
                        div().truncate().child(
                            front
                                .unwrap_or_else(|| mode.name().to_owned())
                                .to_uppercase(),
                        ),
                    ),
            ));
        match location {
            Some(location) => {
                bar = bar.child(field(
                    div()
                        .child(div().truncate().child(location.name))
                        .when(location.dirty && location.branch.is_empty(), |field| {
                            field.child("*")
                        }),
                ));
                if !location.branch.is_empty() {
                    bar = bar.child(field(
                        div()
                            .child(
                                div()
                                    .truncate()
                                    .text_color(tones.graphite)
                                    .child(location.branch),
                            )
                            .when(location.dirty, |field| field.child("*")),
                    ));
                }
            }
            None => {
                bar = bar.child(field(div().text_color(tones.graphite).child("connecting")));
            }
        }
        if let Some(copy) = copy {
            bar = bar.child(field(div().text_color(tones.graphite).child(copy)));
        }
        if let Some(message) = message {
            bar = bar.child(field(
                div().child(div().truncate().text_color(tones.graphite).child(message)),
            ));
        }
        if sized_elsewhere {
            bar = bar.child(field(
                div()
                    .child(
                        div()
                            .text_color(tones.graphite)
                            .child("sized by another client"),
                    )
                    .child(
                        div()
                            .id("take-control")
                            .text_color(tones.accent)
                            .font_weight(FontWeight::SEMIBOLD)
                            .cursor_pointer()
                            .child("take control")
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _: &MouseDownEvent, _, cx| {
                                    this.request(ToDaemon::TakeLease);
                                    cx.stop_propagation();
                                }),
                            ),
                    ),
            ));
        }
        bar.child(
            div()
                .flex_1()
                .min_w(px(first))
                .h(height)
                .overflow_hidden()
                .flex()
                .flex_row()
                .flex_wrap()
                .content_start()
                .justify_end()
                .gap_x(px(DESKTOP.gap * 2.0))
                .px(px(DESKTOP.pad * 2.0))
                .children(hints.into_iter().map(|(key, word)| hint(key, word))),
        )
    }

    /// The room of the key sheet: its width, and the height its rows get.
    fn key_sheet_room(&self, window: &Window) -> (f32, f32) {
        let size = window.viewport_size();
        let around = 2.0 * SHEET_MARGIN;
        let caption = 2.0 * (SHEET_ROW + DESKTOP.gap);
        let height = f32::from(size.height) - around - caption - 4.0 * DESKTOP.pad;
        // Whole lines, so none shows half.
        let lines = (height / SHEET_ROW).floor().max(1.0);
        (f32::from(size.width) - around, lines * SHEET_ROW)
    }

    /// The sections in as many columns as fit, and the rows of the longest
    /// column. The longest sections are placed first, each in the column that
    /// is shortest so far; sections and columns then read in the usual order.
    fn key_columns(&self, width: f32) -> (Vec<Vec<SheetSection>>, usize) {
        let gap = DESKTOP.gap * 4.0;
        let count = ((width - 4.0 * DESKTOP.pad + gap) / (SHEET_COLUMN + gap)).max(1.0) as usize;
        let mut sections: Vec<(usize, SheetSection)> =
            self.keymap.sheet().into_iter().enumerate().collect();
        sections.sort_by_key(|(_, section)| std::cmp::Reverse(section.rows.len()));
        let mut columns = vec![(0, Vec::new()); count.min(sections.len())];
        for (number, section) in sections {
            if let Some((rows, column)) = columns.iter_mut().min_by_key(|(rows, _)| *rows) {
                // A blank row parts two sections; the title takes one more.
                *rows += section.rows.len() + 1 + usize::from(!column.is_empty());
                column.push((number, section));
            }
        }
        let longest = columns.iter().map(|(rows, _)| *rows).max().unwrap_or(0);
        for (_, column) in &mut columns {
            column.sort_by_key(|(number, _)| *number);
        }
        columns.sort_by_key(|(_, column)| column.first().map(|(number, _)| *number));
        let columns = columns
            .into_iter()
            .map(|(_, column)| column.into_iter().map(|(_, section)| section).collect())
            .collect();
        (columns, longest)
    }

    /// Scrolls the key sheet with the keys that scroll the TUI's.
    pub(super) fn scroll_key_sheet(&mut self, key: &str) {
        let handle = &self.keys_scroll;
        let (at, end) = (handle.offset(), handle.max_offset().y);
        let page = handle.bounds().size.height - px(SHEET_ROW);
        let y = match key {
            "down" | "j" => at.y - px(SHEET_ROW),
            "up" | "k" => at.y + px(SHEET_ROW),
            "pagedown" | "space" => at.y - page,
            "pageup" => at.y + page,
            "home" | "g" => px(0.0),
            "end" => -end,
            _ => return,
        };
        handle.set_offset(point(at.x, y.max(-end).min(px(0.0))));
    }

    /// Every bound key by mode, in columns on a sheet over the panes. The
    /// wheel and the arrows scroll it when it is taller than the window, and
    /// its last line says so while more keys are below.
    pub(super) fn key_sheet(&self, tones: Tones, window: &Window) -> AnyElement {
        let (width, room) = self.key_sheet_room(window);
        let (columns, longest) = self.key_columns(width);
        let content = longest as f32 * SHEET_ROW;
        let scrolled = -f32::from(self.keys_scroll.offset().y);
        let below = content - scrolled.max(0.0) - room > 1.0;
        let caption = |text: &'static str| {
            div()
                .h(px(SHEET_ROW))
                .flex_shrink_0()
                .text_size(px(DESKTOP.size.caption))
                .text_color(tones.graphite)
                .child(text)
        };
        let line = || div().h(px(SHEET_ROW)).flex_shrink_0().flex().flex_row();
        let sheet = |section: SheetSection, first: bool| {
            let title = line()
                .gap(px(DESKTOP.gap))
                .text_size(px(DESKTOP.size.caption))
                .text_color(tones.graphite)
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(section.mode.to_uppercase()),
                )
                .children(section.opens);
            div()
                .when(!first, |part| part.pt(px(SHEET_ROW)))
                .flex()
                .flex_col()
                .child(title)
                .children(section.rows.into_iter().map(|(keys, what)| {
                    line()
                        .gap(px(DESKTOP.gap))
                        .child(
                            div()
                                .w(px(SHEET_COLUMN * 0.35))
                                .flex_shrink_0()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(keys),
                        )
                        .child(div().flex_1().min_w(px(0.0)).truncate().child(what))
                }))
        };
        div()
            .absolute()
            .top(px(SHEET_MARGIN))
            .left(px(SHEET_MARGIN))
            .w(px(width))
            .p(px(DESKTOP.pad * 2.0))
            .bg(tones.paper)
            .text_color(tones.ink)
            .border(px(DESKTOP.rule))
            .border_color(tones.graphite)
            .flex()
            .flex_col()
            .gap(px(DESKTOP.gap))
            .child(caption("esc close"))
            .child(
                div()
                    .id("key-sheet")
                    .h(px(content.min(room)))
                    .overflow_y_scroll()
                    .track_scroll(&self.keys_scroll)
                    .flex()
                    .flex_row()
                    .items_start()
                    .gap(px(DESKTOP.gap * 4.0))
                    .children(columns.into_iter().map(|column| {
                        div().flex_1().min_w(px(0.0)).flex().flex_col().children(
                            column
                                .into_iter()
                                .enumerate()
                                .map(|(number, section)| sheet(section, number == 0)),
                        )
                    })),
            )
            .when(content > room, |sheet| {
                sheet.child(caption(if below {
                    "↓ more keys below"
                } else {
                    "↑ more keys above"
                }))
            })
            .into_any_element()
    }
}
