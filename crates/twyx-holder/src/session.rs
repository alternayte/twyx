//! Session detachment and the scrollback budget.

use twyx_core::tuning;

/// Leaves the daemon's session so the pane survives the daemon.
///
/// A process that is already a group leader cannot start a session; that only
/// happens when a person runs a holder by hand, and then isolation is moot.
pub fn detach() {
    let _ = rustix::process::setsid();
}

/// The scrollback line limit for a pane `cols` wide.
///
/// The engine keeps the pane inside `budget_bytes` itself. The line limit is
/// `PANE_SCROLLBACK_LINES`, or less where the budget holds fewer lines of
/// plain text, so a narrow pane stops at the line limit and a wide one at
/// the budget.
pub fn lines(budget_bytes: usize, cols: u16) -> u32 {
    let per_line = usize::from(cols.max(1)) * tuning::SCROLLBACK_CELL_BYTES;
    let lines = budget_bytes / per_line.max(1);
    u32::try_from(lines)
        .unwrap_or(u32::MAX)
        .min(tuning::PANE_SCROLLBACK_LINES)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invariant_17_the_scrollback_budget_bounds_the_lines_a_pane_keeps() {
        for cols in [2_u16, 80, 200, 500] {
            let limit = lines(tuning::PANE_SCROLLBACK_BYTES, cols);
            let plain = usize::from(cols) * tuning::SCROLLBACK_CELL_BYTES * limit as usize;
            assert!(plain <= tuning::PANE_SCROLLBACK_BYTES, "cols {cols}");
            assert!(limit <= tuning::PANE_SCROLLBACK_LINES, "cols {cols}");
        }
        // A pane of usual width keeps as many lines as Zellij does.
        assert_eq!(
            lines(tuning::PANE_SCROLLBACK_BYTES, 120),
            tuning::PANE_SCROLLBACK_LINES
        );
    }
}
