//! The command palette: a floating sheet over the panes, with a query line,
//! one rule, and the entries.

use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::widgets::Widget;
use twyx_core::palette::fitted;
use twyx_core::text::{cut_path, width};
use twyx_core::theme::{Face, RULES, SPACE};
use twyx_protocol::field::Field;

use super::bars::put;
use super::frames::{Frame, Frames};
use super::{Drawn, Pen, Tap, hint_taps, sheet_width};

#[derive(Debug, Clone)]
pub struct Entry<'a> {
    pub text: &'a str,
    /// What the entry is: command, project, worktree, pane, agent session.
    pub kind: &'a str,
    /// The character positions of `text` that match the query.
    pub matched: &'a [usize],
    /// Whether `text` is a path, which keeps its end when it does not fit.
    pub path: bool,
}

/// What the top line of the palette shows.
#[derive(Debug, Clone, Copy)]
pub enum Query<'a> {
    /// A text field, with the cursor in it.
    Field(&'a Field),
    /// Text to read, such as a list's keys.
    Hint(&'a str),
}

#[derive(Debug)]
pub struct Palette<'a> {
    pub pen: &'a Pen,
    /// The name on the top rule: what the palette is for.
    pub title: &'a str,
    pub query: Query<'a>,
    pub entries: &'a [Entry<'a>],
    pub selected: usize,
}

/// The widest the palette grows, in cells.
const WIDTH: u16 = 72;

impl Palette<'_> {
    /// The cells the query line has on a sheet in `area`, after its marker.
    pub fn line(area: Rect) -> usize {
        usize::from(sheet_width(area, WIDTH).saturating_sub(2 + 2 * SPACE.pad + 2))
    }

    /// Where the palette sits in `area`: centred, a third of the way down.
    pub fn place(&self, area: Rect) -> Rect {
        let width = sheet_width(area, WIDTH);
        // The query line alone needs no rule under it.
        let height = if self.entries.is_empty() {
            3
        } else {
            u16::try_from(self.entries.len())
                .unwrap_or(u16::MAX)
                .saturating_add(4)
        }
        .min(area.height.saturating_sub(2));
        Rect {
            x: area.x + (area.width - width) / 2,
            y: area.y + (area.height - height) / 3,
            width,
            height,
        }
    }
}

impl Widget for Palette<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        self.draw(area, buf);
    }
}

impl Palette<'_> {
    /// Draws the palette, its entries scrolled so that the selected one is
    /// in view.
    pub fn draw(self, area: Rect, buf: &mut Buffer) -> Drawn {
        let outer = self.place(area);
        let mut drawn = Drawn::default();
        if outer.width < 8 || outer.height < 3 {
            return drawn;
        }
        let pen = self.pen;
        let kind = pen.theme.type_;
        for y in outer.top()..outer.bottom() {
            for x in outer.left()..outer.right() {
                buf[(x, y)].reset();
                buf[(x, y)].set_char(' ').set_style(pen.paper());
            }
        }
        Frames {
            pen,
            frames: &[Frame {
                outer,
                title: self.title,
                badge: "",
                open: false,
            }],
            focused: Some(0),
        }
        .render(outer, buf);

        let left = outer.x + 1 + SPACE.pad;
        let right = outer.right() - 1 - SPACE.pad;
        let y = outer.y + 1;
        let x = put(buf, left, y, right, "› ", pen.accent());
        drawn.cursor = match self.query {
            Query::Hint(text) => {
                drawn.taps = hint_taps(text, Position::new(x, y));
                put(buf, x, y, right, text, pen.face(kind.label));
                None
            }
            Query::Field(field) => draw_field(
                pen,
                buf,
                Position::new(x, y),
                right,
                field,
                pen.face(kind.label),
            ),
        };

        if self.entries.is_empty() || outer.height < 4 {
            return drawn;
        }
        let rule = outer.y + 2;
        buf[(outer.x, rule)]
            .set_char(RULES.tee_right)
            .set_style(pen.accent());
        buf[(outer.right() - 1, rule)]
            .set_char(RULES.tee_left)
            .set_style(pen.accent());
        for x in outer.x + 1..outer.right() - 1 {
            buf[(x, rule)]
                .set_char(RULES.horizontal)
                .set_style(pen.rule());
        }

        let rows = usize::from(outer.height.saturating_sub(4));
        let skip = (self.selected + 1).saturating_sub(rows.max(1));
        for (line, (number, entry)) in self
            .entries
            .iter()
            .enumerate()
            .skip(skip)
            .take(rows)
            .enumerate()
        {
            let y = outer.y + 3 + line as u16;
            drawn
                .taps
                .push((Rect::new(outer.x, y, outer.width, 1), Tap::Row(number)));
            let selected = number == self.selected;
            let marker = if selected { "› " } else { "  " };
            let mut x = put(buf, left, y, right, marker, pen.accent());
            // The kind can be the path of a found line; the text keeps half.
            let caption = cut_path(entry.kind, usize::from(right.saturating_sub(x)) / 2);
            let kind_width = width(&caption) as u16;
            let text_limit = right.saturating_sub(kind_width + 2 * SPACE.gap);
            let room = usize::from(text_limit.saturating_sub(x));
            let (text, matched) = fitted(entry.text, entry.matched, entry.path, room);
            let base = if selected { kind.title } else { kind.label };
            for (position, ch) in text.chars().enumerate() {
                let face = if matched.contains(&position) {
                    Face {
                        bold: base.bold,
                        ..kind.matched
                    }
                } else {
                    base
                };
                x = put(buf, x, y, text_limit, &ch.to_string(), pen.face(face));
            }
            if x + 2 * SPACE.gap <= right.saturating_sub(kind_width) {
                put(
                    buf,
                    right - kind_width,
                    y,
                    right,
                    &caption,
                    pen.face(kind.caption),
                );
            }
        }
        drawn
    }
}

/// Draws the part of `field` that fits from `at` to `limit`, a selected
/// value on the selection's colour, and gives the cell of its cursor.
pub(crate) fn draw_field(
    pen: &Pen,
    buf: &mut Buffer,
    at: Position,
    limit: u16,
    field: &Field,
    style: ratatui::style::Style,
) -> Option<Position> {
    let room = limit.checked_sub(at.x).filter(|room| *room > 0)?;
    let view = field.view(usize::from(room), |text| {
        ratatui::text::Span::raw(text).width()
    });
    let style = if view.selected {
        style.bg(pen.rgb(pen.theme.selection))
    } else {
        style
    };
    put(buf, at.x, at.y, limit, view.shown, style);
    let col = at.x.saturating_add(u16::try_from(view.cursor).ok()?);
    (col < limit).then_some(Position::new(col, at.y))
}
