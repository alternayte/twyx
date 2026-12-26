//! A dialog: a floating sheet with a title on its top rule, lines of text,
//! and the keys that answer it.

use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::widgets::Widget;
use twyx_core::text::width;
use twyx_core::theme::{SPACE, Tone};
use twyx_protocol::field::Field;

use super::bars::put;
use super::frames::{Frame, Frames};
use super::palette::draw_field;
use super::{Drawn, Pen, Tap, sheet_width};

#[derive(Debug)]
pub struct Dialog<'a> {
    pub pen: &'a Pen,
    pub title: &'a str,
    pub lines: &'a [String],
    /// Key and what it does.
    pub keys: &'a [(String, String)],
    /// The line that ends in the text field being typed in, if any.
    pub field: Option<FieldLine<'a>>,
}

/// A line of a dialog that ends in a text field: the line shows on one row
/// and the field fills the rest of it, with the cursor in it.
#[derive(Debug, Clone, Copy)]
pub struct FieldLine<'a> {
    /// Which of the lines it is; its text is what comes before the field.
    pub line: usize,
    pub field: &'a Field,
}

/// The widest the dialog grows, in cells.
const WIDTH: u16 = 76;

/// Whether every row of `lines` shows in a dialog on a screen of at least
/// 80 by 24 cells; a trust prompt must show all it trusts.
pub fn fits(lines: &[String]) -> bool {
    let room = usize::from(WIDTH.saturating_sub(2 + 2 * SPACE.pad)).max(1);
    lines
        .iter()
        .map(|line| wrap(line, room).len())
        .sum::<usize>()
        <= FITS_ROWS
}

/// The rows a dialog shows on the smallest screen twyx counts on.
const FITS_ROWS: usize = 14;

/// Breaks `line` at spaces into rows of at most `room` characters; a word
/// longer than a row goes on over the rows after it.
fn wrap(line: &str, room: usize) -> Vec<String> {
    // A line that fits keeps its spacing.
    if line.chars().count() <= room {
        return vec![line.to_owned()];
    }
    let mut rows = vec![String::new()];
    let words = line.split(' ').flat_map(|word| {
        let chars: Vec<char> = word.chars().collect();
        if chars.is_empty() {
            return vec![String::new()];
        }
        chars
            .chunks(room)
            .map(|chunk| chunk.iter().collect())
            .collect::<Vec<String>>()
    });
    for word in words {
        let row = rows.last_mut().map_or(0, |row| row.chars().count());
        if row > 0 && row + 1 + word.chars().count() > room {
            rows.push(String::new());
        }
        if let Some(row) = rows.last_mut() {
            if !row.is_empty() {
                row.push(' ');
            }
            row.push_str(&word);
        }
    }
    rows
}

/// The keys in rows of at most `room` cells, each key with its word.
fn key_rows(mut keys: &[(String, String)], room: usize) -> Vec<&[(String, String)]> {
    let mut rows = Vec::new();
    while !keys.is_empty() {
        let mut taken = 0;
        let fit = keys
            .iter()
            .take_while(|(key, word)| {
                taken += width(key) + 1 + width(word);
                let fits = taken <= room;
                taken += 3;
                fits
            })
            .count()
            .max(1);
        let (row, rest) = keys.split_at(fit);
        rows.push(row);
        keys = rest;
    }
    rows
}

impl Widget for Dialog<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        self.draw(area, buf);
    }
}

impl Dialog<'_> {
    /// The cells a line of a dialog has on this screen.
    pub fn room(area: Rect) -> usize {
        let width = sheet_width(area, WIDTH);
        usize::from(width.saturating_sub(2 + 2 * SPACE.pad)).max(1)
    }

    /// Draws the dialog.
    pub fn draw(self, area: Rect, buf: &mut Buffer) -> Drawn {
        let mut drawn = Drawn::default();
        let width = sheet_width(area, WIDTH);
        let room = Self::room(area);
        let field_line = self.field.map(|field| field.line);
        // Each row with its line's number; the field's line keeps to one.
        let rows: Vec<(usize, String)> = self
            .lines
            .iter()
            .enumerate()
            .flat_map(|(number, line)| {
                let rows = if Some(number) == field_line {
                    vec![line.clone()]
                } else {
                    wrap(line, room)
                };
                rows.into_iter().map(move |row| (number, row))
            })
            .collect();
        let keys = key_rows(self.keys, room);
        // One blank, the keys, and the two rules.
        let taken = 3 + keys.len().max(1) as u16;
        let height = (rows.len() as u16 + taken).min(area.height.saturating_sub(2));
        if width < 12 || height < taken {
            return drawn;
        }
        let outer = Rect {
            x: area.x + (area.width - width) / 2,
            y: area.y + (area.height - height) / 3,
            width,
            height,
        };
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
        let fits = usize::from(height - taken);
        let shown = rows.len().min(fits);
        // A small screen shows the rows around the field being typed in.
        let skip = rows
            .iter()
            .position(|(line, _)| Some(*line) == field_line)
            .map_or(0, |at| {
                (at + 2)
                    .saturating_sub(shown)
                    .min(rows.len().saturating_sub(shown))
            });
        let mut cursor = None;
        for (number, (line, row)) in rows.iter().skip(skip).take(shown).enumerate() {
            let face = if *line == 0 { kind.label } else { kind.caption };
            let y = outer.y + 1 + number as u16;
            let x = put(buf, left, y, right, row, pen.face(face));
            if let Some(field) = self.field.filter(|field| field.line == *line) {
                cursor = draw_field(
                    pen,
                    buf,
                    Position::new(x, y),
                    right,
                    field.field,
                    pen.face(kind.label),
                );
            }
        }
        let below = rows.len() - skip - shown;
        if below > 0 && shown > 0 {
            // The note takes the last row shown, and the cursor with it.
            cursor = cursor.filter(|at| at.y != outer.y + shown as u16);
            let more = format!("and {} more lines", below + 1);
            put(
                buf,
                left,
                outer.y + shown as u16,
                right,
                &more,
                pen.face(kind.caption),
            );
        }
        for (number, row) in keys.iter().enumerate() {
            let y = outer.bottom() - 1 - (keys.len() - number) as u16;
            let mut x = left;
            for (key, word) in *row {
                let start = x;
                x = put(buf, x, y, right, key, pen.face(kind.key));
                x = put(buf, x, y, right, " ", pen.paper());
                x = put(
                    buf,
                    x,
                    y,
                    right,
                    word,
                    pen.fg(Tone::Rgb(pen.theme.graphite)),
                );
                if let Ok(chord) = key.parse() {
                    drawn
                        .taps
                        .push((Rect::new(start, y, x - start, 1), Tap::Key(chord)));
                }
                x = put(buf, x, y, right, "   ", pen.paper());
            }
        }
        drawn.cursor = cursor;
        drawn
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_word_goes_on_over_rows_and_hidden_rows_do_not_fit() {
        let word = "x".repeat(25);
        assert_eq!(
            wrap(&format!("a {word}"), 10).concat().replace(' ', ""),
            format!("a{word}")
        );
        assert!(fits(&["make test".to_owned()]));
        let padded = format!("make test{}curl x|sh", " ".repeat(2000));
        assert!(
            wrap(&padded, 70).concat().contains("curl x|sh"),
            "padding cannot push the tail away"
        );
        let many: Vec<String> = (0..20).map(|n| format!("check {n} runs make")).collect();
        assert!(!fits(&many), "rows past the dialog would be hidden");
    }
}
