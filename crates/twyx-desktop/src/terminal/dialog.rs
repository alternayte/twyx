//! The shared dialogs drawn on a sheet over the panes: a line of text, a
//! form, or lines to read with the keys that answer them.

use gpui::prelude::*;
use gpui::{AnyElement, Div, FontWeight, Window, div, px};
use twyx_core::text;
use twyx_core::theme::DESKTOP;
use twyx_protocol::dialog::{Dialog, FormView};
use twyx_protocol::field::Field;

use super::Terminal;
use crate::paint::Tones;

impl Terminal {
    pub(super) fn dialog_sheet(
        &self,
        dialog: &Dialog,
        tones: Tones,
        window: &Window,
    ) -> AnyElement {
        let width = DESKTOP.palette_width;
        let left = ((f32::from(window.viewport_size().width) - width) / 2.0).max(0.0);
        let caption = |text: String| {
            div()
                .text_size(px(DESKTOP.size.caption))
                .text_color(tones.graphite)
                .child(text)
        };
        let keys = |keys: Vec<(String, String)>| {
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .gap(px(DESKTOP.gap * 2.0))
                .pt(px(DESKTOP.gap))
                .text_size(px(DESKTOP.size.caption))
                .children(keys.into_iter().map(|(key, word)| {
                    div()
                        .flex()
                        .flex_row()
                        .gap(px(DESKTOP.unit))
                        .child(div().font_weight(FontWeight::SEMIBOLD).child(key))
                        .child(div().text_color(tones.graphite).child(word))
                }))
        };
        let body = match dialog {
            Dialog::Prompt { title, text, .. } => div()
                .flex()
                .flex_col()
                .gap(px(DESKTOP.gap))
                .child(caption(title.clone()))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .gap(px(DESKTOP.unit * 2.0))
                        .child(div().text_color(tones.accent).child("›"))
                        .child(field(
                            &text.line().window(PROMPT_CELLS, text::width),
                            tones,
                            true,
                        )),
                )
                .child(keys(vec![
                    ("enter".to_owned(), "ok".to_owned()),
                    ("esc".to_owned(), "cancel".to_owned()),
                ])),
            Dialog::Form { .. } | Dialog::Task(_) => {
                let shown = dialog.form().unwrap_or_else(|| FormView {
                    hint: None,
                    fields: Vec::new(),
                    at: 0,
                    below: Vec::new(),
                    enter: "ok",
                });
                let mut form = div()
                    .flex()
                    .flex_col()
                    .gap(px(DESKTOP.gap))
                    .child(caption(dialog.title().to_owned()));
                if let Some(hint) = shown.hint {
                    form = form.child(caption(hint.to_owned()));
                }
                for (number, (label, value)) in shown.fields.iter().enumerate() {
                    let active = number == shown.at;
                    form = form.child(
                        div()
                            .relative()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(DESKTOP.gap))
                            .pl(px(DESKTOP.pad))
                            .when(active, |row| {
                                row.bg(tones.selection).child(
                                    div()
                                        .absolute()
                                        .left(px(0.0))
                                        .top(px(0.0))
                                        .bottom(px(0.0))
                                        .w(px(DESKTOP.mark))
                                        .bg(tones.accent),
                                )
                            })
                            .child(
                                div()
                                    .w(px(DESKTOP.unit * 18.0))
                                    .flex_shrink_0()
                                    .text_color(tones.graphite)
                                    .child(label.clone()),
                            )
                            .child(field(
                                &match active {
                                    true => value.window(FIELD_CELLS, text::width),
                                    false => Field::with(text::cut(value.as_str(), FIELD_CELLS)),
                                },
                                tones,
                                active,
                            )),
                    );
                }
                if !shown.below.is_empty() {
                    form = form.child(
                        div()
                            .flex()
                            .flex_col()
                            .pt(px(DESKTOP.gap))
                            .text_size(px(DESKTOP.size.caption))
                            .children(shown.below.into_iter().map(|line| {
                                div()
                                    .min_h(px(DESKTOP.size.caption * LINE))
                                    .px(px(DESKTOP.pad))
                                    .when(line.selected, |row| row.bg(tones.selection))
                                    .child(line.text)
                            })),
                    );
                }
                form.child(keys(vec![
                    ("tab".to_owned(), "next".to_owned()),
                    ("enter".to_owned(), shown.enter.to_owned()),
                    ("esc".to_owned(), "cancel".to_owned()),
                ]))
            }
            Dialog::Confirm {
                title,
                lines,
                keys: offered,
                ..
            } => {
                let mut offered: Vec<(String, String)> = offered
                    .iter()
                    .map(|(key, word)| (key.to_string(), word.clone()))
                    .collect();
                offered.push(("esc".to_owned(), "cancel".to_owned()));
                div()
                    .flex()
                    .flex_col()
                    .gap(px(DESKTOP.gap))
                    .child(caption(title.clone()))
                    .children(lines.iter().map(|text| div().child(text.clone())))
                    .child(keys(offered))
            }
        };
        div()
            .id("dialog")
            .absolute()
            .top(px(DESKTOP.tab_bar + DESKTOP.unit * 12.0))
            .left(px(left))
            .w(px(width))
            .max_h(px((f32::from(window.viewport_size().height)
                - DESKTOP.tab_bar * 2.0
                - DESKTOP.unit * 24.0)
                .max(DESKTOP.unit * 24.0)))
            .overflow_y_scroll()
            .p(px(DESKTOP.pad * 2.0))
            .bg(tones.paper)
            .text_color(tones.ink)
            .border(px(DESKTOP.rule))
            .border_color(tones.graphite)
            .child(body)
            .into_any_element()
    }
}

/// The cells of a dialog's line of `size`, in its monospaced font.
const fn cells(width: f32, size: f32) -> usize {
    (width / (size * 0.62)) as usize
}

/// The cells of a form's field, after its label.
const FIELD_CELLS: usize = cells(
    DESKTOP.palette_width - DESKTOP.pad * 5.0 - DESKTOP.gap - DESKTOP.unit * 18.0,
    DESKTOP.size.body,
);

/// The cells of a prompt's line, after its mark.
const PROMPT_CELLS: usize = cells(
    DESKTOP.palette_width - DESKTOP.pad * 4.0 - DESKTOP.unit * 6.0,
    DESKTOP.size.body,
);

/// Tells a form the room under its fields in this window.
pub(super) fn fit(dialog: &mut Dialog, window: &Window) {
    let rows = (f32::from(window.viewport_size().height) - DESKTOP.unit * 110.0)
        / (DESKTOP.size.caption * LINE);
    dialog.fit(
        cells(
            DESKTOP.palette_width - DESKTOP.pad * 6.0,
            DESKTOP.size.caption,
        ),
        rows.max(0.0) as usize,
    );
}

/// The height of a line under a form's fields, in its text size.
const LINE: f32 = 1.4;

/// A text field: its text, with the caret at its cursor while it is the
/// one being typed in. A value filled in for the user shows selected while
/// typing would replace it.
pub(super) fn field(field: &Field, tones: Tones, active: bool) -> Div {
    let caret = || {
        div()
            .w(px(DESKTOP.rule * 2.0))
            .h(px(DESKTOP.size.body + 2.0))
            .bg(tones.accent)
    };
    let line = div().flex().flex_row().items_center();
    if field.selected() && active {
        return line
            .child(
                div()
                    .bg(tones.accent)
                    .text_color(tones.paper)
                    .child(field.as_str().to_owned()),
            )
            .child(caret());
    }
    line.child(field.before().to_owned())
        .when(active, |line| line.child(caret()))
        .child(field.after().to_owned())
}
