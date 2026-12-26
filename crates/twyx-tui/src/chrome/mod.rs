//! Chrome widgets: tab bar, pane frames, status bar, hint bar, palette,
//! key sheet.
//!
//! Every colour and glyph comes from the theme tokens in `twyx_core::theme`.
//! Only the active tab chip, the sidebar's selection bar and a value
//! selected in a text field fill a background, besides a sheet twyx paints
//! itself.

pub mod bars;
pub mod dialog;
pub mod frames;
pub mod keys;
pub mod palette;
pub mod sidebar;

use ratatui::layout::{Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use twyx_core::keys::Chord;
use twyx_core::theme::{Face, Rgb, Sheet, Theme, Tone};
use twyx_core::tuning::ONE_PANE_COLS;

/// How many colours the outer terminal shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Depth {
    Truecolor,
    Palette256,
}

/// The theme, resolved to the colours of one outer terminal.
#[derive(Debug, Clone, Copy)]
pub struct Pen {
    pub theme: Theme,
    depth: Depth,
    /// The sheet twyx paints, or `None` to draw on the user's own paper.
    sheet: Option<&'static Sheet>,
}

impl Pen {
    /// Draws on the user's own paper and ink.
    pub fn on_paper(theme: Theme, depth: Depth) -> Self {
        Self {
            theme,
            depth,
            sheet: None,
        }
    }

    /// Paints the reference sheet of the theme's variant.
    pub fn painted(theme: Theme, depth: Depth) -> Self {
        Self {
            theme,
            depth,
            sheet: Some(Sheet::of(theme.variant)),
        }
    }

    pub fn rgb(&self, rgb: Rgb) -> Color {
        match self.depth {
            Depth::Truecolor => Color::Rgb(rgb.r, rgb.g, rgb.b),
            Depth::Palette256 => Color::Indexed(rgb.to_palette()),
        }
    }

    pub fn tone(&self, tone: Tone) -> Color {
        match (tone, self.sheet) {
            (Tone::Ink, None) => Color::Reset,
            (Tone::Ink, Some(sheet)) => self.rgb(sheet.ink),
            (Tone::Rgb(rgb), _) => self.rgb(rgb),
        }
    }

    /// One of the sixteen terminal colours: the user's own, or the sheet's.
    pub fn ansi(&self, index: u8) -> Color {
        match self.sheet {
            None => Color::Indexed(index),
            Some(sheet) => self.rgb(sheet.ansi[usize::from(index & 15)]),
        }
    }

    /// The base style of every cell: the paper, when twyx paints it.
    pub fn paper(&self) -> Style {
        match self.sheet {
            None => Style::new(),
            Some(sheet) => Style::new()
                .bg(self.rgb(sheet.paper))
                .fg(self.rgb(sheet.ink)),
        }
    }

    pub fn face(&self, face: Face) -> Style {
        let style = self.paper().fg(self.tone(face.tone));
        if face.bold {
            style.add_modifier(Modifier::BOLD)
        } else {
            style
        }
    }

    pub fn fg(&self, tone: Tone) -> Style {
        self.paper().fg(self.tone(tone))
    }

    pub fn rule(&self) -> Style {
        self.fg(Tone::Rgb(self.theme.rule))
    }

    pub fn accent(&self) -> Style {
        self.fg(Tone::Rgb(self.theme.accent))
    }
}

/// How wide a floating sheet is in `area`: at most `most` cells, and the
/// whole of a narrow screen.
pub(crate) fn sheet_width(area: Rect, most: u16) -> u16 {
    if area.width < ONE_PANE_COLS {
        area.width
    } else {
        area.width.saturating_sub(4).min(most)
    }
}

/// What a click on a part of a sheet does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tap {
    /// Chooses this row of the sheet's list.
    Row(usize),
    /// Presses the key written there.
    Key(Chord),
}

/// What drawing a sheet leaves to know: where the cursor of its text field
/// is, and where a click does something.
#[derive(Debug, Default)]
pub struct Drawn {
    pub cursor: Option<Position>,
    pub taps: Vec<(Rect, Tap)>,
}

impl Drawn {
    /// What a click at `at` does.
    pub fn tap(&self, at: Position) -> Option<Tap> {
        self.taps
            .iter()
            .find(|(area, _)| area.contains(at))
            .map(|(_, tap)| *tap)
    }
}

/// Where the keys of a line such as `esc close  enter open` are, when it
/// starts at `at`: each with the word that says what it does.
pub(crate) fn hint_taps(hints: &str, at: Position) -> Vec<(Rect, Tap)> {
    let mut x = at.x;
    let mut taps = Vec::new();
    for hint in hints.split("  ") {
        let cells = twyx_core::text::width(hint) as u16;
        let key = hint.split(' ').next().unwrap_or_default();
        if let Ok(chord) = key.parse::<Chord>() {
            taps.push((Rect::new(x, at.y, cells, 1), Tap::Key(chord)));
        }
        x = x.saturating_add(cells + 2);
    }
    taps
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_key_a_list_names_can_be_tapped() {
        use twyx_protocol::lists;
        for hints in [
            lists::INBOX_KEYS,
            lists::checks_keys(true),
            "esc close  P push the base",
        ] {
            let taps = hint_taps(hints, Position::new(3, 0));
            assert_eq!(taps.len(), hints.split("  ").count(), "{hints}");
        }
        let taps = hint_taps("esc close  x dismiss", Position::new(3, 0));
        let x: Chord = "x".parse().expect("a key");
        assert_eq!(taps[1], (Rect::new(14, 0, 9, 1), Tap::Key(x)));
    }
}
