//! The sidebar down the left edge: the spaces section (projects, their
//! worktrees and workspaces, and the plain panes of each) and the agents
//! section, from the rows both clients share, then the newest inbox items.
//! A click shows what a row or an item stands for.

use std::collections::HashMap;
use std::time::Instant;

use gpui::prelude::*;
use gpui::{Context, Div, FontWeight, Hsla, MouseButton, MouseDownEvent, div, px};
use twyx_core::keys::{Command, Mode};
use twyx_core::theme::{AgentState, BELL, DESKTOP, Motion};
use twyx_protocol::client::InboxItem;
use twyx_protocol::lists;
use twyx_protocol::sidebar::{Kind, Row};

use super::Terminal;
use crate::paint::Tones;

/// A row's mark on its way from one state to another: the old mark fades
/// out under the new one.
#[derive(Debug, Clone, Copy)]
pub(super) struct Fade {
    from: Option<AgentState>,
    to: Option<AgentState>,
    /// How far the new mark has come in, from 0.0 to 1.0.
    progress: f32,
}

/// The last mark of each row and when it changed, by the row's target.
pub(super) type Fades = HashMap<String, (Option<AgentState>, Option<AgentState>, Instant)>;

fn fade_key(row: &Row) -> String {
    format!("{:?}{:?}{:?}", row.machine, row.kind, row.target)
}

/// The mark cell of a row: the new mark over the fading old one. A row with
/// no mark shows the bell of a pane that rang unseen.
fn mark_cell(fade: Fade, bell: bool, tones: Tones) -> Div {
    let glyph = |glyph: String, colour: Hsla, opacity: f32| {
        div()
            .absolute()
            .left(px(0.0))
            .top(px(0.0))
            .opacity(opacity)
            .text_color(colour)
            .child(glyph)
    };
    let mark = |state: Option<AgentState>, opacity: f32| match state {
        Some(state) => glyph(state.glyph().to_string(), tones.agent(state), opacity),
        None => glyph(String::new(), tones.graphite, opacity),
    };
    let mut cell = div()
        .relative()
        .w(px(DESKTOP.pad * 2.0))
        .h(px(DESKTOP.size.body + DESKTOP.unit))
        .flex_shrink_0();
    if fade.progress < 1.0 && fade.from != fade.to {
        cell = cell.child(mark(fade.from, 1.0 - fade.progress));
    }
    if fade.to.is_none() && bell {
        return cell.child(glyph(BELL.to_string(), tones.bell(), 1.0));
    }
    cell.child(mark(fade.to, fade.progress))
}

/// The most inbox items the sidebar shows; the inbox list has them all.
const INBOX_ITEMS: usize = 5;

impl Terminal {
    /// The sidebar's rows. The selected row sits on a tinted bar: the
    /// workspace mode cursor while the mode is open, else the client's own
    /// workspace. The focused pane is lettered in the accent.
    pub(super) fn sidebar(&mut self, tones: Tones, reduced: bool, cx: &mut Context<Self>) -> Div {
        let frame = div()
            .w(px(DESKTOP.sidebar))
            .h_full()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .bg(tones.paper)
            .border_r(px(DESKTOP.rule))
            .border_color(tones.rule)
            .child(self.sidebar_views(tones, cx));
        if self.files_view {
            return frame.child(self.files_view(tones, cx));
        }
        let (rows, selected, inbox) = {
            let shared = self.shared();
            let workspaces = &shared.workspaces;
            let cursor = (self.keymap.mode() == Mode::Workspace).then_some(workspaces.cursor);
            let selected = cursor.or_else(|| {
                workspaces
                    .rows
                    .iter()
                    .position(|row| row.current && row.kind != Kind::Pane)
            });
            (workspaces.rows.clone(), selected, workspaces.inbox.clone())
        };
        let mut list = div()
            .id("sidebar-rows")
            .flex_1()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .pb(px(DESKTOP.pad));
        let keys: std::collections::HashSet<String> = rows.iter().map(fade_key).collect();
        self.fades.retain(|key, _| keys.contains(key));
        for (index, row) in rows.into_iter().enumerate() {
            let fade = self.fade(&row, reduced);
            list =
                list.child(self.sidebar_row(index, row, selected == Some(index), fade, tones, cx));
        }
        list = list.child(
            div()
                .flex()
                .items_center()
                .h(px(DESKTOP.unit * 6.0))
                .px(px(DESKTOP.pad * 2.0))
                .text_size(px(DESKTOP.size.caption))
                .text_color(tones.graphite)
                .cursor_pointer()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _: &MouseDownEvent, _, cx| {
                        this.run(Command::OpenProject, cx);
                        cx.stop_propagation();
                    }),
                )
                .child("+ open project"),
        );
        if !inbox.is_empty() {
            let unread = inbox.iter().filter(|item| !item.read).count();
            list = list.child(
                div()
                    .px(px(DESKTOP.pad * 2.0))
                    .pt(px(DESKTOP.gap * 2.0))
                    .pb(px(DESKTOP.gap))
                    .text_size(px(DESKTOP.size.caption))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(tones.graphite)
                    .child(if unread == 0 {
                        "INBOX".to_owned()
                    } else {
                        format!("INBOX · {unread}")
                    }),
            );
            let now = lists::now_ms();
            for item in inbox.into_iter().take(INBOX_ITEMS) {
                list = list.child(self.inbox_card(item, now, tones, cx));
            }
        }
        frame.child(list)
    }

    /// The two views of the sidebar, the shown one lettered in ink; a
    /// click shows the other.
    fn sidebar_views(&self, tones: Tones, cx: &mut Context<Self>) -> Div {
        let view = |label: &'static str, shown: bool, cx: &mut Context<Self>| {
            div()
                .h_full()
                .flex()
                .items_center()
                .px(px(DESKTOP.pad))
                .cursor_pointer()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(if shown { tones.ink } else { tones.graphite })
                .when(shown, |view| {
                    view.border_b(px(DESKTOP.mark)).border_color(tones.accent)
                })
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _: &MouseDownEvent, _, cx| {
                        if !shown {
                            this.toggle_files();
                        }
                        cx.notify();
                        cx.stop_propagation();
                    }),
                )
                .child(label)
        };
        div()
            .h(px(DESKTOP.tab_bar))
            .flex_shrink_0()
            .flex()
            .flex_row()
            .px(px(DESKTOP.pad))
            .text_size(px(DESKTOP.size.caption))
            .border_b(px(DESKTOP.rule))
            .border_color(tones.rule)
            .child(view("SPACES", !self.files_view, cx))
            .child(view("FILES", self.files_view, cx))
    }

    fn sidebar_row(
        &self,
        index: usize,
        row: Row,
        selected: bool,
        fade: Fade,
        tones: Tones,
        cx: &mut Context<Self>,
    ) -> Div {
        if row.kind == Kind::Heading {
            return div()
                .px(px(DESKTOP.pad * 2.0))
                .pt(px(if row.label.is_empty() {
                    0.0
                } else {
                    DESKTOP.gap * 2.0
                }))
                .pb(px(DESKTOP.gap))
                .text_size(px(DESKTOP.size.caption))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(tones.graphite)
                .child(row.label.to_uppercase());
        }
        if row.kind == Kind::Machine {
            return div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(DESKTOP.gap))
                .px(px(DESKTOP.pad * 2.0))
                .pt(px(DESKTOP.gap * 2.0))
                .pb(px(DESKTOP.gap))
                .text_size(px(DESKTOP.size.caption))
                .text_color(tones.graphite)
                .when(selected, |line| line.bg(tones.selection))
                .cursor_pointer()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _: &MouseDownEvent, _, cx| {
                        this.open_row(index, cx);
                        cx.stop_propagation();
                    }),
                )
                .child(
                    div()
                        .min_w(px(0.0))
                        .truncate()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(row.label.to_uppercase()),
                )
                .child(div().flex_shrink_0().child(row.word));
        }
        let focused_pane = row.current && row.kind == Kind::Pane;
        // A branch named like its worktree says nothing new.
        let detail = if row.detail == row.label {
            String::new()
        } else {
            row.detail.clone()
        };
        // An agent session's name and state stand together; its workspace
        // takes the room they leave.
        let agent = !row.word.is_empty();
        let label_colour = if focused_pane {
            tones.accent
        } else if row.kind == Kind::Pane || row.offline {
            // An old row must not look like a present one.
            tones.graphite
        } else {
            tones.ink
        };
        div()
            .relative()
            .flex()
            .flex_row()
            .items_center()
            .h(px(DESKTOP.unit * 6.0))
            .pl(px(
                DESKTOP.pad * 2.0 + f32::from(row.depth) * DESKTOP.pad * 2.0
            ))
            .pr(px(DESKTOP.pad * 2.0))
            .when(selected, |line| {
                line.bg(tones.selection).child(
                    div()
                        .absolute()
                        .left(px(0.0))
                        .top(px(0.0))
                        .bottom(px(0.0))
                        .w(px(DESKTOP.mark))
                        .bg(tones.accent),
                )
            })
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _: &MouseDownEvent, _, cx| {
                    this.open_row(index, cx);
                    cx.stop_propagation();
                }),
            )
            .child(mark_cell(fade, row.bell, tones))
            .child(
                div()
                    .when(!agent, |label| label.flex_1())
                    .min_w(px(0.0))
                    .truncate()
                    .text_color(label_colour)
                    .when(
                        focused_pane || row.kind == Kind::Project || selected,
                        |label| label.font_weight(FontWeight::SEMIBOLD),
                    )
                    .when(row.kind == Kind::Pane, |label| {
                        label.text_size(px(DESKTOP.size.caption))
                    })
                    .child(row.label),
            )
            .when(agent, |line| {
                line.child(
                    div()
                        .flex_shrink_0()
                        .pl(px(DESKTOP.gap))
                        .text_size(px(DESKTOP.size.caption))
                        .text_color(tones.graphite)
                        .child(row.word),
                )
            })
            .when(!detail.is_empty(), |line| {
                line.child(
                    div()
                        .min_w(px(0.0))
                        .when(agent, |detail| detail.flex_1().text_right())
                        .truncate()
                        .pl(px(DESKTOP.gap))
                        .text_size(px(DESKTOP.size.caption))
                        .text_color(tones.graphite)
                        .child(detail),
                )
            })
            .when(row.dirty, |line| {
                line.child(
                    div()
                        .flex_shrink_0()
                        .pl(px(DESKTOP.unit / 2.0))
                        .text_size(px(DESKTOP.size.caption))
                        .text_color(tones.graphite)
                        .child("*"),
                )
            })
    }

    /// Where a row's mark is between its last state and this one.
    fn fade(&mut self, row: &Row, reduced: bool) -> Fade {
        let key = fade_key(row);
        let now = Instant::now();
        let entry = self.fades.entry(key).or_insert((row.mark, row.mark, now));
        if entry.1 != row.mark {
            *entry = (entry.1, row.mark, now);
        }
        let motion = if reduced {
            DESKTOP.motion.reduced()
        } else {
            DESKTOP.motion
        };
        let progress = Motion::ease(motion.fade, entry.2.elapsed());
        if progress < 1.0 {
            self.fading = true;
        }
        Fade {
            from: entry.0,
            to: entry.1,
            progress,
        }
    }

    /// One inbox item: its mark, title and age, then its state and place.
    fn inbox_card(&self, item: InboxItem, now: u64, tones: Tones, cx: &mut Context<Self>) -> Div {
        let caption = |text: String| {
            div()
                .truncate()
                .text_size(px(DESKTOP.size.caption))
                .text_color(tones.graphite)
                .child(text)
        };
        let (choice, machine) = (lists::open(&item), item.machine.clone());
        div()
            .mx(px(DESKTOP.pad))
            .mb(px(DESKTOP.unit))
            .px(px(DESKTOP.pad))
            .py(px(DESKTOP.unit * 1.5))
            .border(px(DESKTOP.rule))
            .border_color(tones.rule)
            .flex()
            .flex_col()
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _: &MouseDownEvent, _, cx| {
                    this.inbox(&machine, choice);
                    cx.notify();
                    cx.stop_propagation();
                }),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(DESKTOP.gap))
                    .child(
                        div()
                            .flex_shrink_0()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(item.mark.map_or(tones.graphite, |mark| tones.agent(mark)))
                            .child(
                                item.mark
                                    .map_or("·".to_owned(), |mark| mark.glyph().to_string()),
                            ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .truncate()
                            .when(!item.read, |title| title.font_weight(FontWeight::SEMIBOLD))
                            .child(lists::summary(&item)),
                    )
                    .child(caption(lists::age(now.saturating_sub(item.created_ms)))),
            )
            .child(caption(format!(
                "{}{}",
                lists::state(&item),
                lists::place(&item)
            )))
    }

    /// Shows what a sidebar row stands for, and puts the cursor on it.
    pub(super) fn open_row(&mut self, index: usize, cx: &mut Context<Self>) {
        self.keymap.reset();
        let effect = {
            let mut shared = self.shared();
            shared.workspaces.cursor = index;
            shared.workspaces.open(index)
        };
        self.apply(effect);
        cx.notify();
    }
}
