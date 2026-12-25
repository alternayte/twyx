//! Where one client was before, for `last-pane`, `last-tab` and
//! `last-workspace`: the pane each tab had the focus on, the tab each
//! workspace showed, and the workspace. Each client keeps its own, from the
//! focus the daemon tells it.

use std::collections::HashMap;

use twyx_core::layout::LeafId;

use crate::client::{ToDaemon, WorkspaceInfo};

#[derive(Debug, Default)]
pub struct Recent {
    /// The workspace, tab and leaf shown now.
    now: Option<(u64, u64, LeafId)>,
    /// Per tab, the leaf that had the focus before the one that has it.
    panes: HashMap<u64, LeafId>,
    /// Per workspace, the tab it showed before the one it shows.
    tabs: HashMap<u64, u64>,
    /// The workspace shown before this one.
    workspace: Option<u64>,
}

impl Recent {
    /// Takes the client's workspace and focus as they are now. A focus that
    /// is not in the workspace, as for a moment while the client switches
    /// workspace, changes nothing.
    pub fn observe(&mut self, shown: Option<&WorkspaceInfo>, focus: Option<LeafId>) {
        let (Some(shown), Some(leaf)) = (shown, focus) else {
            return;
        };
        let Some(tab) = shown.tabs.iter().find(|tab| tab.layout.contains(leaf)) else {
            return;
        };
        let now = (shown.workspace, tab.tab, leaf);
        match self.now.replace(now) {
            Some(before) if before == now => {}
            Some((workspace, _, _)) if workspace != now.0 => self.workspace = Some(workspace),
            Some((workspace, tab, _)) if tab != now.1 => {
                self.tabs.insert(workspace, tab);
            }
            Some((_, tab, leaf)) => {
                self.panes.insert(tab, leaf);
            }
            None => {}
        }
    }

    /// Focuses the leaf the shown tab had the focus on before, while it is
    /// still there.
    pub fn last_pane(&self, shown: Option<&WorkspaceInfo>) -> Option<ToDaemon> {
        let (_, tab, _) = self.now?;
        let leaf = *self.panes.get(&tab)?;
        shown?
            .tabs
            .iter()
            .find(|entry| entry.tab == tab)?
            .layout
            .contains(leaf)
            .then_some(ToDaemon::FocusLeaf { leaf })
    }

    /// Shows the tab the workspace showed before, while it is still there.
    pub fn last_tab(&self, shown: Option<&WorkspaceInfo>) -> Option<ToDaemon> {
        let (workspace, _, _) = self.now?;
        let shown = shown.filter(|shown| shown.workspace == workspace)?;
        let tab = *self.tabs.get(&workspace)?;
        shown
            .tabs
            .iter()
            .any(|entry| entry.tab == tab)
            .then_some(ToDaemon::SelectTab { tab })
    }

    /// The workspace shown before this one.
    pub fn last_workspace(&self) -> Option<u64> {
        self.workspace
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::TabInfo;
    use twyx_core::layout::{Layout, Leaf};
    use twyx_core::pane::PaneId;

    fn tab(tab: u64, leaves: &[u64]) -> TabInfo {
        let mut layout = Layout::default();
        for leaf in leaves {
            layout.split(
                None,
                Leaf::pane(LeafId(*leaf), PaneId::from_raw(*leaf)),
                twyx_core::layout::Axis::Row,
            );
        }
        TabInfo {
            tab,
            name: String::new(),
            layout,
            focus: None,
            lease: None,
            cols: 80,
            rows: 24,
        }
    }

    fn workspace(workspace: u64, tabs: Vec<TabInfo>) -> WorkspaceInfo {
        WorkspaceInfo {
            workspace,
            name: String::new(),
            directory: String::new(),
            worktree: None,
            tabs,
        }
    }

    #[test]
    fn last_pane_switches_between_the_two_last_focused_panes_of_a_tab() {
        let shown = workspace(1, vec![tab(10, &[1, 2, 3]), tab(20, &[4])]);
        let mut recent = Recent::default();
        assert_eq!(recent.last_pane(Some(&shown)), None);
        recent.observe(Some(&shown), Some(LeafId(1)));
        assert_eq!(recent.last_pane(Some(&shown)), None, "no pane before");
        recent.observe(Some(&shown), Some(LeafId(2)));
        recent.observe(Some(&shown), Some(LeafId(2)));
        assert_eq!(
            recent.last_pane(Some(&shown)),
            Some(ToDaemon::FocusLeaf { leaf: LeafId(1) })
        );
        // Going back is a focus change too, so pressed again it goes back.
        recent.observe(Some(&shown), Some(LeafId(1)));
        assert_eq!(
            recent.last_pane(Some(&shown)),
            Some(ToDaemon::FocusLeaf { leaf: LeafId(2) })
        );
        // Another tab has its own; coming back finds this tab's again.
        recent.observe(Some(&shown), Some(LeafId(4)));
        assert_eq!(recent.last_pane(Some(&shown)), None);
        recent.observe(Some(&shown), Some(LeafId(1)));
        assert_eq!(
            recent.last_pane(Some(&shown)),
            Some(ToDaemon::FocusLeaf { leaf: LeafId(2) })
        );
        // A pane closed since is not gone back to.
        let closed = workspace(1, vec![tab(10, &[1, 3]), tab(20, &[4])]);
        assert_eq!(recent.last_pane(Some(&closed)), None);
    }

    #[test]
    fn last_tab_switches_between_the_two_last_shown_tabs_of_a_workspace() {
        let shown = workspace(1, vec![tab(10, &[1]), tab(20, &[2]), tab(30, &[3])]);
        let mut recent = Recent::default();
        recent.observe(Some(&shown), Some(LeafId(1)));
        assert_eq!(recent.last_tab(Some(&shown)), None);
        recent.observe(Some(&shown), Some(LeafId(3)));
        assert_eq!(
            recent.last_tab(Some(&shown)),
            Some(ToDaemon::SelectTab { tab: 10 })
        );
        recent.observe(Some(&shown), Some(LeafId(1)));
        assert_eq!(
            recent.last_tab(Some(&shown)),
            Some(ToDaemon::SelectTab { tab: 30 })
        );
        // A tab closed since is not gone back to.
        let closed = workspace(1, vec![tab(10, &[1]), tab(20, &[2])]);
        assert_eq!(recent.last_tab(Some(&closed)), None);
    }

    #[test]
    fn last_workspace_is_the_one_shown_before_and_a_passing_focus_counts_for_nothing() {
        let first = workspace(1, vec![tab(10, &[1]), tab(11, &[5])]);
        let second = workspace(2, vec![tab(20, &[2])]);
        let mut recent = Recent::default();
        recent.observe(Some(&first), Some(LeafId(1)));
        // For a moment the client has the new workspace and the old focus.
        recent.observe(Some(&second), Some(LeafId(1)));
        assert_eq!(recent.last_workspace(), None);
        recent.observe(Some(&second), Some(LeafId(2)));
        assert_eq!(recent.last_workspace(), Some(1));
        // Switching workspace is no tab change in either workspace.
        assert_eq!(recent.last_tab(Some(&second)), None);
        recent.observe(Some(&first), Some(LeafId(5)));
        assert_eq!(recent.last_workspace(), Some(2));
        assert_eq!(recent.last_tab(Some(&first)), None);
        assert_eq!(recent.last_pane(Some(&first)), None);
    }
}
