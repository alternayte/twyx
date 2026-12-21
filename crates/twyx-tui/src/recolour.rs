//! Follows the outer terminal's colours while the client runs.
//!
//! A terminal with mode 2031 says when it switches between light and dark;
//! the client then asks for its paper and ink again. A terminal without it
//! is asked again when it gets the focus back, now and then, until it sends
//! a scheme report. The answers come through the reader, so asking never
//! holds up input.

use std::time::{Duration, Instant};

use twyx_core::theme::Rgb;

use crate::reader::Report;

/// What the client does about a report.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Next {
    /// Ask the terminal for its colours.
    Ask,
    /// The terminal's colours, as it answered: its paper, and its ink when
    /// it answered that too.
    Colours {
        paper: Rgb,
        ink: Option<Rgb>,
    },
    Nothing,
}

/// When to ask the terminal for its colours, and their answers in hand.
#[derive(Debug, Clone)]
pub struct Recolour {
    /// The terminal sent a scheme report, so it reports every switch.
    reports: bool,
    /// When the client last asked.
    asked: Option<Instant>,
    /// The ink of an answer whose paper has yet to come. The queries ask
    /// for the ink first, so the paper ends each answer.
    ink: Option<Rgb>,
    /// The shortest time between two asks on a focus change.
    gap: Duration,
}

impl Recolour {
    pub fn new(gap: Duration) -> Self {
        Self {
            reports: false,
            asked: None,
            ink: None,
            gap,
        }
    }

    /// What a report from the reader asks of the client.
    pub fn report(&mut self, report: Report, now: Instant) -> Next {
        match report {
            Report::Scheme { .. } => {
                self.reports = true;
                self.asked = Some(now);
                Next::Ask
            }
            Report::Ink(ink) => {
                self.ink = Some(ink);
                Next::Nothing
            }
            Report::Paper(paper) => Next::Colours {
                paper,
                ink: self.ink.take(),
            },
        }
    }

    /// Whether to ask the terminal for its colours as it gets the focus
    /// back: only a terminal that sent no scheme report, and not again
    /// within the gap.
    pub fn focus_gained(&mut self, now: Instant) -> bool {
        if self.reports
            || self
                .asked
                .is_some_and(|asked| now.duration_since(asked) < self.gap)
        {
            return false;
        }
        self.asked = Some(now);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GAP: Duration = Duration::from_secs(2);

    fn rgb(r: u8, g: u8, b: u8) -> Rgb {
        Rgb { r, g, b }
    }

    #[test]
    fn a_scheme_report_asks_and_the_answers_give_the_colours() {
        let mut recolour = Recolour::new(GAP);
        let now = Instant::now();
        assert_eq!(
            recolour.report(Report::Scheme { dark: false }, now),
            Next::Ask
        );
        assert_eq!(
            recolour.report(Report::Ink(rgb(0x20, 0x20, 0x20)), now),
            Next::Nothing
        );
        assert_eq!(
            recolour.report(Report::Paper(rgb(0xfa, 0xfa, 0xf8)), now),
            Next::Colours {
                paper: rgb(0xfa, 0xfa, 0xf8),
                ink: Some(rgb(0x20, 0x20, 0x20)),
            }
        );
        // A terminal that answers the paper alone keeps its ink.
        assert_eq!(
            recolour.report(Report::Paper(rgb(0x10, 0x10, 0x10)), now),
            Next::Colours {
                paper: rgb(0x10, 0x10, 0x10),
                ink: None,
            }
        );
    }

    #[test]
    fn focus_asks_now_and_then_until_the_terminal_reports_its_scheme() {
        let mut recolour = Recolour::new(GAP);
        let start = Instant::now();
        assert!(recolour.focus_gained(start));
        assert!(!recolour.focus_gained(start + Duration::from_millis(500)));
        assert!(recolour.focus_gained(start + GAP));
        recolour.report(Report::Scheme { dark: true }, start + GAP);
        assert!(!recolour.focus_gained(start + 10 * GAP));
    }
}
