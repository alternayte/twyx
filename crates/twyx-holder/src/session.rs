//! Session detachment and the scrollback budget.

use twyx_core::tuning;

/// Leaves the daemon's session so the pane survives the daemon.
///
/// A process that is already a group leader cannot start a session; that only
/// happens when a person runs a holder by hand, and then isolation is moot.
pub fn detach() {
    let _ = rustix::process::setsid();
}

/// The scrollback byte budget of a pane that keeps `lines` lines:
/// `PANE_SCROLLBACK_BYTES` for up to `PANE_SCROLLBACK_LINES` lines, and as
/// much more as more lines take.
pub fn budget(lines: u32) -> usize {
    let per_line = tuning::PANE_SCROLLBACK_BYTES / tuning::PANE_SCROLLBACK_LINES as usize;
    tuning::PANE_SCROLLBACK_BYTES.max(lines as usize * per_line)
}

/// The scrollback line limit for a pane `cols` wide that may keep up to
/// `lines` lines: `lines`, or less where its budget holds fewer lines of
/// plain text that wide.
pub fn lines_for(lines: u32, cols: u16) -> u32 {
    let per_line = usize::from(cols.max(1)) * tuning::SCROLLBACK_CELL_BYTES;
    let fits = budget(lines) / per_line.max(1);
    u32::try_from(fits).unwrap_or(u32::MAX).min(lines)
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

    #[test]
    fn a_configured_scrollback_grows_the_budget_with_its_lines() {
        // The default keeps what it kept before the setting.
        for cols in [2_u16, 80, 120, 200, 500] {
            assert_eq!(
                lines_for(tuning::PANE_SCROLLBACK_LINES, cols),
                lines(tuning::PANE_SCROLLBACK_BYTES, cols),
                "cols {cols}"
            );
        }
        assert_eq!(
            budget(tuning::PANE_SCROLLBACK_LINES),
            tuning::PANE_SCROLLBACK_BYTES
        );
        // Fewer lines never shrink the budget below the default.
        assert_eq!(budget(100), tuning::PANE_SCROLLBACK_BYTES);
        assert_eq!(lines_for(100, 120), 100);
        assert_eq!(lines_for(0, 120), 0);
        // More lines take more bytes, and a pane of usual width keeps them.
        assert!(budget(50_000) > tuning::PANE_SCROLLBACK_BYTES);
        assert_eq!(lines_for(50_000, 120), 50_000);
        for cols in [2_u16, 120, 500] {
            let limit = lines_for(100_000, cols);
            let plain = usize::from(cols) * tuning::SCROLLBACK_CELL_BYTES * limit as usize;
            assert!(plain <= budget(100_000), "cols {cols}");
        }
    }
}
