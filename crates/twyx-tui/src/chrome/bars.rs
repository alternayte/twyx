//! The tab bar, the status bar and the hint bar.
//!
//! The active tab is a filled chip in the accent. The status bar is the
//! sheet's title block: fields kept apart by rules.
//! The hint bar is lettered over the bottom rule of the panes, so it comes and
//! goes without resizing a pane. A bar that runs out of room drops whole
//! fields.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::Span;
use ratatui::widgets::Widget;
use twyx_core::text::cut;
use twyx_core::theme::{AgentState, BELL, RULES, SPACE, Tone, ZOOMED};

use super::Pen;

/// Writes `text` from `x` and stops at `limit`. Returns the next free column.
pub(crate) fn put(buf: &mut Buffer, x: u16, y: u16, limit: u16, text: &str, style: Style) -> u16 {
    if x >= limit {
        return x;
    }
    buf.set_stringn(x, y, text, usize::from(limit - x), style).0
}

fn blank(count: u16) -> String {
    " ".repeat(usize::from(count))
}

/// The rule between two fields, with its spacing.
fn separator() -> String {
    format!("{}{}{}", blank(SPACE.gap), RULES.vertical, blank(SPACE.gap))
}

/// Styled runs that are kept or dropped together.
type Field = Vec<(String, Style)>;

fn width(field: &Field) -> u16 {
    field
        .iter()
        .map(|(text, _)| Span::raw(text.as_str()).width() as u16)
        .sum()
}

fn draw(buf: &mut Buffer, mut x: u16, y: u16, limit: u16, field: &Field) -> u16 {
    for (text, style) in field {
        x = put(buf, x, y, limit, text, *style);
    }
    x
}

/// Joins fields with `between`, keeping each field only while it fits in
/// `room` whole. The first field is always kept, cut if it must be.
fn fit(fields: Vec<Field>, between: &Field, room: u16) -> Field {
    let mut line = Field::new();
    let mut used = 0;
    for (number, field) in fields.into_iter().enumerate() {
        let joint = if number == 0 { 0 } else { width(between) };
        if number > 0 && used + joint + width(&field) > room {
            break;
        }
        if number > 0 {
            line.extend(between.iter().cloned());
        }
        used += joint + width(&field);
        line.extend(field);
    }
    line
}

#[derive(Debug, Clone)]
pub struct Tab<'a> {
    pub name: &'a str,
    /// The most urgent agent state in the tab, if it holds an agent session.
    pub agent: Option<AgentState>,
    /// A pane of the tab is zoomed.
    pub zoomed: bool,
    /// A pane in the tab rang its bell unseen.
    pub bell: bool,
}

/// A place on the tab bar that a click can land on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Slot {
    /// The tab at this index.
    Tab(usize),
    /// How many tabs are hidden left of the shown ones.
    Before(usize),
    /// How many tabs are hidden right of the shown ones.
    After(usize),
}

/// One slot of the tab bar: its first column and its width.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Placed {
    pub slot: Slot,
    pub x: u16,
    pub width: u16,
}

impl Placed {
    pub fn holds(&self, column: u16) -> bool {
        column >= self.x && column - self.x < self.width
    }
}

/// What a part of a tab's text is, which says its colour in a tab that is
/// not active.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Part {
    Text,
    Agent,
    Bell,
}

/// A tab's text: its number and name, the agent glyph, the bell and the
/// zoom mark.
fn tab_text(number: usize, tab: &Tab<'_>) -> Vec<(String, Part)> {
    let name = cut(tab.name, TAB_NAME);
    let mut text = vec![(format!(" {} {name}", number + 1), Part::Text)];
    if let Some(state) = tab.agent {
        text.push((format!(" {}", state.glyph()), Part::Agent));
    }
    if tab.bell {
        text.push((format!(" {BELL}"), Part::Bell));
    }
    if tab.zoomed {
        text.push((format!(" {ZOOMED}"), Part::Text));
    }
    text.push((" ".to_owned(), Part::Text));
    text
}

fn text_width(text: &[(String, Part)]) -> u16 {
    text.iter()
        .map(|(text, _)| Span::raw(text.as_str()).width() as u16)
        .sum()
}

/// The count of these hidden tabs, as `+3`, and the bell when one of them
/// rang.
fn more(hidden: &[Tab<'_>]) -> Vec<(String, Part)> {
    let mut text = vec![(format!("+{}", hidden.len()), Part::Text)];
    if hidden.iter().any(|tab| tab.bell) {
        text.push((format!(" {BELL}"), Part::Bell));
    }
    text
}

/// Where each slot of the tab bar goes in `area`, as [`TabBar`] draws it
/// and as a click finds it. The active tab is always shown. The others are
/// added to its right, then to its left, while they fit; the hidden ones
/// are counted at each end. A tab that does not fit alone is cut.
pub fn slots(tabs: &[Tab<'_>], active: usize, area: Rect) -> Vec<Placed> {
    if tabs.is_empty() || area.width == 0 {
        return Vec::new();
    }
    let widths: Vec<u16> = tabs
        .iter()
        .enumerate()
        .map(|(number, tab)| text_width(&tab_text(number, tab)))
        .collect();
    let room = area.width.saturating_sub(2 * SPACE.pad);
    let arrange = |first: usize, last: usize| {
        let mut line: Vec<(Slot, u16)> = (first..=last)
            .map(|index| (Slot::Tab(index), widths[index]))
            .collect();
        if first > 0 {
            line.insert(0, (Slot::Before(first), text_width(&more(&tabs[..first]))));
        }
        if last + 1 < widths.len() {
            let hidden = widths.len() - last - 1;
            line.push((Slot::After(hidden), text_width(&more(&tabs[last + 1..]))));
        }
        line
    };
    let total = |line: &[(Slot, u16)]| {
        line.iter().map(|(_, width)| width).sum::<u16>()
            + (line.len() as u16).saturating_sub(1) * SPACE.gap
    };
    let active = active.min(widths.len() - 1);
    let (mut first, mut last) = (active, active);
    while last + 1 < widths.len() && total(&arrange(first, last + 1)) <= room {
        last += 1;
    }
    while first > 0 && total(&arrange(first - 1, last)) <= room {
        first -= 1;
    }
    let mut line = arrange(first, last);
    if total(&line) > room {
        line = vec![(Slot::Tab(active), widths[active])];
    }
    let mut x = area.x + SPACE.pad;
    let mut placed = Vec::new();
    for (slot, width) in line {
        if x >= area.right() {
            break;
        }
        let width = width.min(area.right() - x);
        placed.push(Placed { slot, x, width });
        x = x.saturating_add(width + SPACE.gap);
    }
    placed
}

/// The longest name on a tab, in cells.
const TAB_NAME: usize = 24;

#[derive(Debug)]
pub struct TabBar<'a> {
    pub pen: &'a Pen,
    pub tabs: &'a [Tab<'a>],
    pub active: usize,
    /// The workspace, lettered at the right end while there is room.
    pub workspace: &'a str,
}

impl Widget for TabBar<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        let pen = self.pen;
        let kind = pen.theme.type_;
        buf.set_style(area, pen.paper());
        // The active tab is a filled chip in the accent; the others are
        // lettered in grey with the same padding, so nothing moves.
        let chip = pen
            .paper()
            .bg(pen.rgb(pen.theme.accent))
            .fg(pen.rgb(pen.theme.paper))
            .add_modifier(Modifier::BOLD);
        if self.tabs.is_empty() {
            return;
        }
        let field = |number: usize| -> Field {
            let tab = &self.tabs[number];
            let active = number == self.active;
            let style = |part: Part| match part {
                _ if active => chip,
                Part::Text => pen.face(kind.caption),
                Part::Agent => tab
                    .agent
                    .map_or(pen.paper(), |state| pen.fg(pen.theme.agent(state))),
                Part::Bell => pen.fg(Tone::Rgb(pen.theme.needs_approval)),
            };
            tab_text(number, tab)
                .into_iter()
                .map(|(text, part)| (text, style(part)))
                .collect()
        };
        let hidden = |tabs: &[Tab<'_>]| -> Field {
            more(tabs)
                .into_iter()
                .map(|(text, part)| match part {
                    Part::Bell => (text, pen.fg(Tone::Rgb(pen.theme.needs_approval))),
                    Part::Text | Part::Agent => (text, pen.face(kind.caption)),
                })
                .collect()
        };
        let mut x = area.x;
        for placed in slots(self.tabs, self.active, area) {
            let field = match placed.slot {
                Slot::Tab(number) => field(number),
                Slot::Before(count) => hidden(&self.tabs[..count]),
                Slot::After(count) => hidden(&self.tabs[self.tabs.len() - count..]),
            };
            x = draw(buf, placed.x, area.y, placed.x + placed.width, &field);
        }

        let workspace = vec![(self.workspace.to_owned(), pen.face(kind.caption))];
        let start = area.right().saturating_sub(width(&workspace) + SPACE.pad);
        if start >= x + 2 * SPACE.gap && start > area.x {
            draw(buf, start, area.y, area.right(), &workspace);
        }
    }
}

/// The room the mode, or the name of a dialog, has before the prefix's.
const MODE: usize = 12;

#[derive(Debug)]
pub struct StatusBar<'a> {
    pub pen: &'a Pen,
    pub mode: &'a str,
    pub worktree: &'a str,
    pub branch: &'a str,
    pub dirty: bool,
    /// A notice for the user, after the branch.
    pub note: &'a str,
    /// How many agent sessions are in each state.
    pub roll_up: &'a [(AgentState, usize)],
    /// The key that opens command mode, always shown at the right end.
    pub prefix: &'a str,
}

impl Widget for StatusBar<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        let pen = self.pen;
        let kind = pen.theme.type_;
        buf.set_style(area, pen.paper());
        let key = (self.prefix.to_owned(), pen.face(kind.key));
        let word = (
            " commands".to_owned(),
            pen.fg(Tone::Rgb(pen.theme.graphite)),
        );
        // On a screen too narrow for both, the mode comes before the word
        // and then before the key.
        let mode = self.mode.to_uppercase();
        let beside = width(&vec![(cut(&mode, MODE), pen.paper())]) + 2 * SPACE.pad + SPACE.gap;
        let prefix = [vec![key.clone(), word], vec![key]]
            .into_iter()
            .find(|prefix| width(prefix) + beside <= area.width)
            .unwrap_or_default();
        let end = area.right().saturating_sub(SPACE.pad);
        let start = end.saturating_sub(width(&prefix)).max(area.x);
        draw(buf, start, area.y, end, &prefix);
        // Everything else ends before the prefix.
        let area = Rect {
            width: (start - area.x).saturating_sub(SPACE.gap),
            ..area
        };
        let room = area.width.saturating_sub(2 * SPACE.pad);

        let mut worktree = vec![(self.worktree.to_owned(), pen.face(kind.label))];
        let mut branch = vec![(self.branch.to_owned(), pen.face(kind.caption))];
        if self.dirty {
            let last = if self.branch.is_empty() {
                &mut worktree
            } else {
                &mut branch
            };
            last.push(("*".to_owned(), pen.face(kind.label)));
        }
        let mode = cut(&mode, usize::from(room));
        let fields: Vec<Field> = vec![vec![(mode, pen.face(kind.mode))], worktree, branch]
            .into_iter()
            .filter(|field| width(field) > 0)
            .collect();
        let between = vec![(separator(), pen.rule())];
        let mut left = fit(fields.clone(), &between, room);
        // The branch and then the worktree make way for a notice, which
        // shows for a moment and may be the only word of what happened.
        let note = width(&vec![(self.note.to_owned(), pen.paper())]);
        for kept in (1..fields.len()).rev() {
            if self.note.is_empty() || width(&left) + width(&between) + note <= room {
                break;
            }
            left = fit(fields[..kept].to_vec(), &between, room);
        }
        // A notice longer than the room is cut, not dropped: it may be the
        // only word of a config error.
        let free =
            usize::from(room).saturating_sub(width(&left) as usize + width(&between) as usize);
        if !self.note.is_empty() && free > 1 {
            left.extend(between);
            left.push((cut(self.note, free), pen.face(kind.caption)));
        }
        let x = draw(buf, area.x + SPACE.pad, area.y, area.right(), &left);

        let roll_up: Vec<Field> = self
            .roll_up
            .iter()
            .filter(|(_, count)| *count > 0)
            .map(|(state, count)| {
                vec![(
                    format!("{} {count}", state.glyph()),
                    pen.fg(pen.theme.agent(*state)),
                )]
            })
            .collect();
        // The roll-up is shown whole or not at all, so no count is misread.
        let mut line = Field::new();
        for (number, field) in roll_up.into_iter().enumerate() {
            if number > 0 {
                line.push((blank(2 * SPACE.gap), pen.paper()));
            }
            line.extend(field);
        }
        let free = area
            .right()
            .saturating_sub(SPACE.pad)
            .saturating_sub(x + 2 * SPACE.gap);
        if line.is_empty() || width(&line) > free {
            return;
        }
        let start = area.right() - SPACE.pad - width(&line);
        draw(buf, start, area.y, area.right(), &line);
    }
}

/// The keys of the mode the prefix opened, lettered over one rule row.
#[derive(Debug)]
pub struct HintBar<'a> {
    pub pen: &'a Pen,
    pub hints: &'a [(&'a str, &'a str)],
}

impl Widget for HintBar<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        let pen = self.pen;
        let kind = pen.theme.type_;
        // One rule cell stays at each end, as on a pane title, and the text
        // is padded by one blank on each side.
        let room = area.width.saturating_sub(4 + 2 * SPACE.pad);
        let fields: Vec<Field> = self
            .hints
            .iter()
            .map(|(key, word)| {
                if key.is_empty() {
                    return vec![((*word).to_owned(), pen.fg(Tone::Rgb(pen.theme.graphite)))];
                }
                vec![
                    ((*key).to_owned(), pen.face(kind.key)),
                    (" ".to_owned(), pen.paper()),
                    ((*word).to_owned(), pen.fg(Tone::Rgb(pen.theme.graphite))),
                ]
            })
            .collect();
        let line = fit(fields, &vec![(blank(2 * SPACE.gap), pen.paper())], room);
        if line.is_empty() || width(&line) > room {
            return;
        }
        let mut x = area.x + 2;
        x = put(buf, x, area.y, area.right(), &blank(SPACE.pad), pen.paper());
        x = draw(buf, x, area.y, area.right(), &line);
        put(buf, x, area.y, area.right(), &blank(SPACE.pad), pen.paper());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_count_of_hidden_tabs_carries_the_bell_of_one_of_them() {
        let tab = |bell| Tab {
            name: "a long tab name",
            agent: None,
            zoomed: false,
            bell,
        };
        let pen = Pen::on_paper(
            twyx_core::theme::Theme::sheet(twyx_core::theme::Variant::Dark),
            crate::chrome::Depth::Truecolor,
        );
        let area = Rect::new(0, 0, 30, 1);
        let bar = |bells: [bool; 3]| {
            let tabs = bells.map(tab);
            let mut buf = Buffer::empty(area);
            TabBar {
                pen: &pen,
                tabs: &tabs,
                active: 1,
                workspace: "",
            }
            .render(area, &mut buf);
            let text: String = buf.content.iter().map(|cell| cell.symbol()).collect();
            // What a click finds is what is drawn.
            let placed = slots(&tabs, 1, area);
            (text, placed.first().map(|slot| slot.width))
        };
        let (quiet, _) = bar([false; 3]);
        assert!(quiet.contains("+1"), "{quiet:?}");
        assert!(!quiet.contains(BELL), "{quiet:?}");
        let (before, width) = bar([true, false, false]);
        assert!(before.contains(&format!("+1 {BELL}")), "{before:?}");
        assert_eq!(width, Some(4));
        let (after, _) = bar([false, false, true]);
        assert!(
            after.trim_end().ends_with(&format!("+1 {BELL}")),
            "{after:?}"
        );
    }
}
