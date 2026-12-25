//! How far back a view is, as both clients write it on a pane's frame.

use std::time::Duration;

use twyx_core::layout::Cells;
use twyx_core::theme::SPACE;

/// How often a drag past a pane's edge scrolls its history.
pub const EDGE_SCROLL: Duration = Duration::from_millis(50);

/// The lines one step of that scrolls, up when negative: more the further
/// past the edge the pointer is.
pub fn edge_lines(past: i32) -> i32 {
    past.clamp(-4, 4)
}

/// How far back a view is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Position {
    /// Lines between the view and the live screen.
    pub back: u32,
    /// Lines there are above the live screen.
    pub kept: u32,
    /// Lines that came since the view left the live screen.
    pub new: u32,
    pub rows: u16,
}

impl Position {
    /// The position as it is written at the right of the bottom rule of a
    /// frame, if it fits there.
    pub fn label(&self, outer: Cells) -> Option<Label> {
        let text = format!("{} / {}", self.back, self.kept);
        let new = (self.new > 0).then(|| format!("{} new", self.new));
        let width = |text: &str| text.chars().count() as u16;
        let plain = width(&text) + 2 * SPACE.pad;
        // One rule cell stays between the text and the corner.
        let room = outer.width.saturating_sub(4);
        if outer.height < 3 || plain > room {
            return None;
        }
        let new = new.filter(|new| plain + 2 * SPACE.gap + width(new) <= room);
        let width = plain + new.as_deref().map_or(0, |new| 2 * SPACE.gap + width(new));
        Some(Label {
            cells: Cells {
                x: outer.right() - 2 - width,
                y: outer.bottom() - 1,
                width,
                height: 1,
            },
            new_at: new.map(|new| (plain - SPACE.pad + 2 * SPACE.gap, new)),
            text,
        })
    }

    /// Where the thumb starts on a track, and its length, which is `least`
    /// or more.
    pub fn thumb(&self, track: u32, least: u32) -> (u32, u32) {
        let rows = u64::from(self.rows);
        let track = u64::from(track);
        let least = u64::from(least).min(track);
        let (kept, back) = (u64::from(self.kept), u64::from(self.back));
        let length = (rows * track / (kept + rows).max(1)).max(least);
        let room = track - length.min(track);
        let start = ((kept - back.min(kept)) * room + kept / 2) / kept.max(1);
        (start as u32, length as u32)
    }
}

/// A position as it is written on a frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Label {
    /// The cells it takes, one blank at each end.
    pub cells: Cells,
    /// `lines back / lines kept`.
    pub text: String,
    /// `N new`, once there is something new, and the column it starts at.
    pub new_at: Option<(u16, String)>,
}
