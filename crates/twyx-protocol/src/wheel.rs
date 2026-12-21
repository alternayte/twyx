//! What the mouse wheel does over a pane, the same in both clients.
//!
//! The wheel acts on the pane under the pointer, focused or not, and moves
//! no focus. A program that asked for the mouse gets the wheel itself; on
//! the alternate screen a program gets arrow keys, unless it turned
//! alternate scroll off; anywhere else the wheel scrolls the pane's viewport
//! through its history, with no mode to leave.

use crate::client::ToDaemon;
use crate::grid::MouseMode;
use crate::holder::CopyAction;
use crate::input::{InputEvent, KeyCode, KeyEvent, Modifiers};
use crate::view::View;

/// What the wheel does over a pane.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wheel {
    Nothing,
    /// The program asked for the mouse: it gets the wheel as mouse reports.
    Report,
    /// Alternate scroll: the program gets arrow keys.
    Arrows,
    /// The pane's holder scrolls: its viewport, or the cursor of copy mode
    /// the user opened in the pane.
    Scroll,
    /// Copy mode, which is open in the pane, scrolls: the way of a daemon or
    /// a holder that scrolls no viewport.
    Copy,
    /// As [`Wheel::Copy`], and the client opens copy mode first.
    OpenCopy,
}

/// The pane under the pointer, as the client knows it.
#[derive(Debug, Clone, Copy)]
pub struct Over<'a> {
    pub pane: u64,
    pub view: &'a View,
    /// Whether the pane's program runs, so it has a holder.
    pub running: bool,
    pub focused: bool,
    /// Whether the client is in copy mode.
    pub copying: bool,
    /// Whether the daemon scrolls and sends input to a pane that does not
    /// have the focus: client protocol minor 18 or later.
    pub targets: bool,
}

impl Over<'_> {
    /// What the wheel up, or down, does here.
    pub fn wheel(&self, up: bool) -> Wheel {
        let view = self.view;
        // The old way, copy mode, for a daemon from before minor 18 or a
        // holder from before minor 7 that outlived an upgrade: neither
        // scrolls a viewport without it, and copy mode reaches only the
        // focused pane.
        let old = !self.targets || !view.viewport.scrolls;
        if old && !self.focused {
            return Wheel::Nothing;
        }
        // Copy mode the user opened scrolls its own cursor. A holder that
        // scrolls does that for a Scroll to its pane, so a wheel over
        // another pane never moves the one in copy mode.
        if self.focused && self.copying {
            return if old { Wheel::Copy } else { Wheel::Scroll };
        }
        // A pane whose holder is gone takes no input and has no history to
        // scroll.
        if !self.running {
            return Wheel::Nothing;
        }
        if view.modes.mouse != MouseMode::Off {
            return Wheel::Report;
        }
        if view.modes.alt_screen {
            // Alternate scroll (DECSET 1007), on unless the program turned
            // it off: arrow keys, as a terminal sends them.
            return if view.viewport.alternate_scroll {
                Wheel::Arrows
            } else {
                Wheel::Nothing
            };
        }
        if old {
            // Copy mode shows in the status bar and closes with its keys;
            // only up into a history there is.
            return if up && view.viewport.up < view.scrollback {
                Wheel::OpenCopy
            } else {
                Wheel::Nothing
            };
        }
        // The holder knows where the viewport is and stops it at either
        // end; down at the live screen moves nothing there. The viewport
        // here is only as new as the pane's last frame, and a burst of
        // notches, up then down, comes before the next one.
        Wheel::Scroll
    }

    /// Whether a sideways wheel, which trackpads mix into vertical swipes,
    /// reaches the program: only one that asked for the mouse gets it.
    pub fn sideways(&self) -> bool {
        self.running && self.view.modes.mouse != MouseMode::Off && (self.focused || self.targets)
    }

    /// An input event for this pane.
    pub fn input(&self, event: InputEvent) -> ToDaemon {
        if self.focused {
            ToDaemon::Input(event)
        } else {
            ToDaemon::InputTo {
                pane: self.pane,
                event,
            }
        }
    }

    /// What to send for `lines` of the wheel, up when negative. The mouse
    /// reports of [`Wheel::Report`] are the client's to make.
    pub fn scroll(&self, wheel: Wheel, lines: i32) -> Vec<ToDaemon> {
        match wheel {
            Wheel::Nothing | Wheel::Report => Vec::new(),
            Wheel::Arrows => {
                let code = if lines < 0 {
                    KeyCode::Up
                } else {
                    KeyCode::Down
                };
                (0..lines.unsigned_abs())
                    .map(|_| self.input(InputEvent::Key(KeyEvent::press(code, Modifiers::empty()))))
                    .collect()
            }
            Wheel::Scroll => vec![ToDaemon::Scroll {
                pane: self.pane,
                lines,
            }],
            Wheel::Copy | Wheel::OpenCopy => vec![ToDaemon::Copy(CopyAction::Scroll(lines))],
        }
    }
}

/// How far one wheel event of a window system turned.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Turn {
    /// Notches of a wheel; a fine wheel turns parts of one.
    Notches(f32),
    /// Lines under the fingers on a trackpad: its pixels over the height of
    /// a line.
    Lines(f32),
}

impl Turn {
    /// Whether it turned towards positive: up, or left.
    pub fn is_up(self) -> bool {
        let (Self::Notches(by) | Self::Lines(by)) = self;
        by > 0.0
    }

    /// The turn in steps of which a notch is `notch`. A trackpad's line is
    /// one step whatever a notch is, so the text stays under the fingers.
    fn steps(self, notch: u16) -> f32 {
        match self {
            Self::Notches(by) => by * f32::from(notch.max(1)),
            Self::Lines(by) => by,
        }
    }
}

/// Which way a wheel turns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Axis {
    Vertical,
    Sideways,
}

/// The wheel's turn that is not yet a whole step, kept until it is one.
#[derive(Debug, Clone, Copy, Default)]
pub struct Travel {
    /// The pane it turned over.
    pane: Option<u64>,
    vertical: f32,
    sideways: f32,
}

/// Sums of a fine wheel's parts fall this short of a whole step: three
/// thirds of a notch are a notch.
const SLACK: f32 = 1e-3;

impl Travel {
    /// Forgets the part of a step, as a new swipe starts.
    pub fn restart(&mut self) {
        *self = Self::default();
    }

    /// The whole steps a turn over a pane completes, of which a notch is
    /// `notch`; positive as the turn is. What is left counts for the next
    /// turn over the same pane.
    pub fn take(&mut self, pane: u64, axis: Axis, turn: Turn, notch: u16) -> i32 {
        if self.pane != Some(pane) {
            *self = Self {
                pane: Some(pane),
                ..Self::default()
            };
        }
        let rest = match axis {
            Axis::Vertical => &mut self.vertical,
            Axis::Sideways => &mut self.sideways,
        };
        let sum = *rest + turn.steps(notch);
        if !sum.is_finite() {
            *rest = 0.0;
            return 0;
        }
        let whole = (sum + SLACK.copysign(sum)).trunc();
        *rest = sum - whole;
        whole as i32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A shell's screen with 100 lines of history, from a holder that
    /// scrolls.
    fn shell() -> View {
        let mut view = View::new(8, 2);
        view.scrollback = 100;
        view.viewport.scrolls = true;
        view
    }

    fn over(view: &View) -> Over<'_> {
        Over {
            pane: 7,
            view,
            running: true,
            focused: false,
            copying: false,
            targets: true,
        }
    }

    #[test]
    fn a_shell_scrolls_whether_focused_or_not_and_opens_no_mode() {
        let view = shell();
        for focused in [false, true] {
            let over = Over {
                focused,
                ..over(&view)
            };
            assert_eq!(over.wheel(true), Wheel::Scroll);
            assert_eq!(over.wheel(false), Wheel::Scroll);
            assert_eq!(
                over.scroll(Wheel::Scroll, -5),
                [ToDaemon::Scroll { pane: 7, lines: -5 }]
            );
        }
    }

    #[test]
    fn a_program_gets_reports_or_arrows_as_it_asked() {
        let mut view = shell();
        view.modes.alt_screen = true;
        assert_eq!(over(&view).wheel(true), Wheel::Arrows);
        assert!(!over(&view).sideways());
        view.viewport.alternate_scroll = false;
        assert_eq!(over(&view).wheel(true), Wheel::Nothing);
        view.modes.mouse = MouseMode::Click;
        assert_eq!(over(&view).wheel(false), Wheel::Report);
        assert!(over(&view).sideways());
    }

    #[test]
    fn arrows_go_to_the_pane_under_the_pointer_a_key_a_line() {
        let view = shell();
        let key = |code| InputEvent::Key(KeyEvent::press(code, Modifiers::empty()));
        assert_eq!(
            over(&view).scroll(Wheel::Arrows, -2),
            vec![
                ToDaemon::InputTo {
                    pane: 7,
                    event: key(KeyCode::Up),
                };
                2
            ]
        );
        let focused = Over {
            focused: true,
            ..over(&view)
        };
        assert_eq!(
            focused.scroll(Wheel::Arrows, 1),
            [ToDaemon::Input(key(KeyCode::Down))]
        );
    }

    #[test]
    fn an_older_daemon_or_holder_scrolls_the_focused_pane_in_copy_mode() {
        let mut old_holder = shell();
        old_holder.viewport.scrolls = false;
        let new_holder = shell();
        for (view, targets) in [(&old_holder, true), (&new_holder, false)] {
            let unfocused = Over {
                targets,
                ..over(view)
            };
            assert_eq!(unfocused.wheel(true), Wheel::Nothing);
            let focused = Over {
                focused: true,
                ..unfocused
            };
            assert_eq!(focused.wheel(true), Wheel::OpenCopy);
            assert_eq!(focused.wheel(false), Wheel::Nothing);
            let copying = Over {
                copying: true,
                ..focused
            };
            assert_eq!(copying.wheel(false), Wheel::Copy);
        }
        old_holder.scrollback = 0;
        let focused = Over {
            focused: true,
            ..over(&old_holder)
        };
        assert_eq!(focused.wheel(true), Wheel::Nothing, "no history to show");
    }

    #[test]
    fn copy_mode_scrolls_its_own_pane_and_an_ended_pane_nothing() {
        let mut view = shell();
        view.modes.mouse = MouseMode::Click;
        let copying = Over {
            focused: true,
            copying: true,
            ..over(&view)
        };
        assert_eq!(copying.wheel(true), Wheel::Scroll);
        let ended = Over {
            running: false,
            ..over(&view)
        };
        assert_eq!(ended.wheel(true), Wheel::Nothing);
        assert!(!ended.sideways());
    }

    fn vertical(travel: &mut Travel, pane: u64, turn: Turn, notch: u16) -> i32 {
        travel.take(pane, Axis::Vertical, turn, notch)
    }

    #[test]
    fn a_notch_is_the_lines_the_config_gives() {
        let mut travel = Travel::default();
        assert_eq!(vertical(&mut travel, 1, Turn::Notches(1.0), 3), 3);
        assert_eq!(vertical(&mut travel, 1, Turn::Notches(-2.0), 5), -10);
        assert_eq!(vertical(&mut travel, 1, Turn::Notches(1.0), 0), 1);
    }

    #[test]
    fn a_trackpads_pixels_add_up_to_whole_lines_and_lose_none() {
        let mut travel = Travel::default();
        let swipe = |travel: &mut Travel, by: f32| -> Vec<i32> {
            (0..5)
                .map(|_| vertical(travel, 1, Turn::Lines(by), 10))
                .collect()
        };
        assert_eq!(swipe(&mut travel, 0.4), [0, 0, 1, 0, 1]);
        // Back the way it came, it ends where it started.
        assert_eq!(swipe(&mut travel, -0.4).iter().sum::<i32>(), -2);
        assert_eq!(vertical(&mut travel, 1, Turn::Lines(7.5), 10), 7);
    }

    #[test]
    fn the_parts_of_a_fine_wheel_make_a_notch() {
        let mut travel = Travel::default();
        let lines: i32 = (0..30)
            .map(|_| vertical(&mut travel, 1, Turn::Notches(1.0 / 30.0), 3))
            .sum();
        assert_eq!(lines, 3);
        // A notch a hair short of one is all of its lines.
        travel.restart();
        assert_eq!(vertical(&mut travel, 1, Turn::Notches(0.999_999), 3), 3);
    }

    #[test]
    fn part_of_a_line_counts_only_for_its_pane_axis_and_swipe() {
        let mut travel = Travel::default();
        let most = Turn::Lines(0.9);
        assert_eq!(vertical(&mut travel, 1, most, 3), 0);
        assert_eq!(vertical(&mut travel, 2, most, 3), 0);
        assert_eq!(travel.take(2, Axis::Sideways, most, 3), 0);
        assert_eq!(vertical(&mut travel, 2, most, 3), 1);
        assert_eq!(travel.take(2, Axis::Sideways, most, 3), 1);
        travel.restart();
        assert_eq!(vertical(&mut travel, 2, most, 3), 0);
        assert_eq!(vertical(&mut travel, 2, Turn::Lines(f32::NAN), 3), 0);
        assert_eq!(vertical(&mut travel, 2, Turn::Lines(1.0), 3), 1);
    }
}
