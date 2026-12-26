//! Where one client was before, for `last-pane`, `last-tab` and
//! `last-workspace`: the pane each tab had the focus on, the tab each
//! workspace showed, and the workspace. Each client keeps its own, from the
//! focus the daemon tells it.

use std::collections::HashMap;

use twyx_core::layout::LeafId;

use crate::client::{ToDaemon, WorkspaceInfo};

/// A workspace or a tab, on its machine: two daemons use the same numbers.
type On = (Option<String>, u64);

#[derive(Debug, Default)]
pub struct Recent {
    /// The workspace, tab and leaf shown now.
    now: Option<(On, u64, LeafId)>,
    /// Per tab, the leaf that had the focus before the one that has it.
    panes: HashMap<On, LeafId>,
    /// Per workspace, the tab it showed before the one it shows.
    tabs: HashMap<On, u64>,
    /// The workspace shown before this one.
    workspace: Option<On>,
}

impl Recent {
    /// Takes the client's machine, workspace and focus as they are now. A
    /// focus that is not in the workspace, as for a moment while the client
    /// switches workspace, changes nothing.
    pub fn observe(
        &mut self,
        machine: &Option<String>,
        shown: Option<&WorkspaceInfo>,
        focus: Option<LeafId>,
    ) {
        let (Some(shown), Some(leaf)) = (shown, focus) else {
            return;
        };
        let Some(tab) = shown.tabs.iter().find(|tab| tab.layout.contains(leaf)) else {
            return;
        };
        let now = ((machine.clone(), shown.workspace), tab.tab, leaf);
        let before = self.now.replace(now.clone());
        match before {
            Some(before) if before == now => {}
            Some((workspace, _, _)) if workspace != now.0 => self.workspace = Some(workspace),
            Some((workspace, tab, _)) if tab != now.1 => {
                self.tabs.insert(workspace, tab);
            }
            Some((_, tab, leaf)) => {
                self.panes.insert((machine.clone(), tab), leaf);
            }
            None => {}
        }
    }

    /// Focuses the leaf the shown tab had the focus on before, while it is
    /// still there.
    pub fn last_pane(&self, shown: Option<&WorkspaceInfo>) -> Option<ToDaemon> {
        let ((machine, _), tab, _) = self.now.as_ref()?;
        let leaf = *self.panes.get(&(machine.clone(), *tab))?;
        shown?
            .tabs
            .iter()
            .find(|entry| entry.tab == *tab)?
            .layout
            .contains(leaf)
            .then_some(ToDaemon::FocusLeaf { leaf })
    }

    /// Shows the tab the workspace showed before, while it is still there.
    pub fn last_tab(&self, shown: Option<&WorkspaceInfo>) -> Option<ToDaemon> {
        let (workspace, _, _) = self.now.as_ref()?;
        let shown = shown.filter(|shown| shown.workspace == workspace.1)?;
        let tab = *self.tabs.get(workspace)?;
        shown
            .tabs
            .iter()
            .any(|entry| entry.tab == tab)
            .then_some(ToDaemon::SelectTab { tab })
    }

    /// The workspace shown before this one, on its machine.
    pub fn last_workspace(&self) -> Option<&(Option<String>, u64)> {
        self.workspace.as_ref()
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
        recent.observe(&None, Some(&shown), Some(LeafId(1)));
        assert_eq!(recent.last_pane(Some(&shown)), None, "no pane before");
        recent.observe(&None, Some(&shown), Some(LeafId(2)));
        recent.observe(&None, Some(&shown), Some(LeafId(2)));
        assert_eq!(
            recent.last_pane(Some(&shown)),
            Some(ToDaemon::FocusLeaf { leaf: LeafId(1) })
        );
        // Going back is a focus change too, so pressed again it goes back.
        recent.observe(&None, Some(&shown), Some(LeafId(1)));
        assert_eq!(
            recent.last_pane(Some(&shown)),
            Some(ToDaemon::FocusLeaf { leaf: LeafId(2) })
        );
        // Another tab has its own; coming back finds this tab's again.
        recent.observe(&None, Some(&shown), Some(LeafId(4)));
        assert_eq!(recent.last_pane(Some(&shown)), None);
        recent.observe(&None, Some(&shown), Some(LeafId(1)));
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
        recent.observe(&None, Some(&shown), Some(LeafId(1)));
        assert_eq!(recent.last_tab(Some(&shown)), None);
        recent.observe(&None, Some(&shown), Some(LeafId(3)));
        assert_eq!(
            recent.last_tab(Some(&shown)),
            Some(ToDaemon::SelectTab { tab: 10 })
        );
        recent.observe(&None, Some(&shown), Some(LeafId(1)));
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
        recent.observe(&None, Some(&first), Some(LeafId(1)));
        // For a moment the client has the new workspace and the old focus.
        recent.observe(&None, Some(&second), Some(LeafId(1)));
        assert_eq!(recent.last_workspace(), None);
        recent.observe(&None, Some(&second), Some(LeafId(2)));
        assert_eq!(recent.last_workspace(), Some(&(None, 1)));
        // Switching workspace is no tab change in either workspace.
        assert_eq!(recent.last_tab(Some(&second)), None);
        recent.observe(&None, Some(&first), Some(LeafId(5)));
        assert_eq!(recent.last_workspace(), Some(&(None, 2)));
        assert_eq!(recent.last_tab(Some(&first)), None);
        assert_eq!(recent.last_pane(Some(&first)), None);
    }
}
