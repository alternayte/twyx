//! Tab and layout commands: new, close and run-again panes, focus, resize,
//! swap, zoom, float, and the tabs themselves.

use std::path::PathBuf;

use anyhow::Context;

use twyx_core::layout::{Axis, Cells, Layout, LeafId, Side};
use twyx_core::pane::PaneId;
use twyx_core::tuning;
use twyx_protocol::client::{Closing, FromDaemon, Launch, PaneState, Place};
use twyx_protocol::holder::ToHolder;

use crate::daemon::{Daemon, Pane, area_cells};
use crate::holders;

impl Daemon {
    /// A new pane at the client's focus, in the workspace it shows.
    pub(crate) fn new_pane(
        &mut self,
        id: u64,
        launch: Launch,
        cwd: String,
        place: Place,
        history: bool,
    ) {
        let interactive = self.client(id).is_some_and(|client| client.interactive);
        let workspace = self.client_workspace(id);
        let tab = self
            .client(id)
            .and_then(|client| client.tab)
            .or_else(|| self.landing_tab(workspace))
            .filter(|tab| self.tab(*tab).is_some_and(|tab| tab.workspace == workspace));
        let beside = self
            .client_focus(id)
            .filter(|(focus_tab, _)| Some(*focus_tab) == tab)
            .map(|(_, leaf)| leaf);
        let target = Target {
            workspace,
            tab,
            beside,
            follows: interactive,
            focus: true,
        };
        self.add_pane(id, target, launch, cwd, place, history);
    }

    /// A new pane beside `pane`, in its tab, started in the directory
    /// `pane` is in now unless `cwd` says where. A client that shows that
    /// tab follows the new pane as it follows its own new panes. For any
    /// other client, such as a command run inside `pane`, nothing moves:
    /// no client changes tab or focus, and the tab keeps its focus and
    /// zoom, so the user goes on where they were.
    pub(crate) fn new_pane_beside(
        &mut self,
        id: u64,
        pane: PaneId,
        launch: Launch,
        cwd: Option<String>,
        place: Place,
        history: bool,
    ) {
        let Some((tab, leaf)) = self.leaf_of(pane) else {
            let reason = match self.panes.contains_key(&pane) {
                true => format!("pane {pane} is in no tab"),
                false => format!("no pane {pane}"),
            };
            self.refuse(id, reason);
            return;
        };
        let Some(workspace) = self.tab(tab).map(|entry| entry.workspace) else {
            return;
        };
        let cwd = cwd
            .filter(|cwd| !cwd.is_empty())
            .unwrap_or_else(|| self.current_directory(pane));
        let follows = self
            .client(id)
            .is_some_and(|client| client.interactive && client.tab == Some(tab));
        let target = Target {
            workspace,
            tab: Some(tab),
            beside: Some(leaf.id),
            follows,
            focus: follows,
        };
        self.add_pane(id, target, launch, cwd, place, history);
    }

    fn add_pane(
        &mut self,
        id: u64,
        target: Target,
        launch: Launch,
        cwd: String,
        place: Place,
        history: bool,
    ) {
        self.reload_config();
        let history = history && self.config.history;
        if argv(&launch, None).is_none() {
            self.refuse(id, "a pane needs a command".to_owned());
            return;
        }
        let workspace = target.workspace;
        // A pane with no directory starts in its workspace's.
        let cwd = match cwd.is_empty() {
            true => self
                .workspaces
                .get(&workspace)
                .map(|entry| entry.directory.clone())
                .unwrap_or_default(),
            false => cwd,
        };
        let (tab, created) = match (place, target.tab) {
            (Place::NewTab, _) | (_, None) => match self.add_tab(workspace, String::new()) {
                Some(tab) => (tab, true),
                None => {
                    self.refuse(id, "could not record a new tab".to_owned());
                    return;
                }
            },
            (_, Some(tab)) => (tab, false),
        };
        if created {
            if target.focus
                && let Some(entry) = self.workspaces.get_mut(&workspace)
            {
                entry.active_tab = Some(tab);
            }
            if target.follows
                && let Some(client) = self.clients.get_mut(&id)
            {
                client.tab = Some(tab);
            }
        }
        if target.follows && self.tab(tab).is_some_and(|entry| entry.lease.is_none()) {
            self.take_lease(tab, id);
        }

        let beside = target.beside.filter(|_| !created);
        let record = Pane {
            agent: crate::agents::PaneAgent::default(),
            link: None,
            cols: 80,
            rows: 24,
            state: PaneState::Running,
            screen: None,
            spawn_worktree: self.worktree_at(&cwd),
            launch,
            cwd,
            last_cwd: None,
            title: String::new(),
            name: String::new(),
            history,
            workspace,
            env: Vec::new(),
        };
        let pane = match self.reserve_pane(&record) {
            Ok(pane) => pane,
            Err(error) => {
                self.refuse(id, format!("{error:#}"));
                self.drop_empty_tab(tab);
                return;
            }
        };
        let leaf = self.new_leaf(pane);
        let Some(entry) = self.tab_mut(tab) else {
            return;
        };
        let zoomed = entry.layout.zoomed;
        match (place, beside) {
            (Place::Split(axis), _) => entry.layout.split(beside, leaf.clone(), axis),
            (Place::Stack, Some(beside)) => entry.layout.stack(beside, leaf.clone()),
            (Place::Stack | Place::NewTab, _) => entry.layout.split(None, leaf.clone(), Axis::Row),
            (Place::Floating, _) => entry.layout.float(leaf.clone()),
        }
        // A pane that takes no focus leaves a zoom as it was; it waits
        // behind the zoom.
        if !target.focus {
            entry.layout.zoomed = zoomed;
        }
        let inner = entry
            .layout
            .place(area_cells(entry.area))
            .into_iter()
            .find(|placed| placed.leaf.id == leaf.id)
            .map(|placed| placed.inner)
            .unwrap_or_default();
        let record = Pane {
            agent: crate::agents::PaneAgent::default(),
            cols: inner.width.max(2),
            rows: inner.height.max(1),
            ..record
        };
        match self.start_pane(pane, record, None) {
            Ok(()) => {}
            Err(error) => {
                self.refuse(id, format!("{error:#}"));
                // Nothing to show: take the leaf back out.
                if let Some(entry) = self.tab_mut(tab) {
                    entry.layout.remove(leaf.id);
                }
                self.drop_empty_tab(tab);
                self.broadcast_workspace();
                return;
            }
        }
        if target.focus {
            self.set_focus(id, tab, leaf.id);
        }
        self.apply_size(tab);
        self.broadcast_workspace();
        self.send_focus_all();
    }

    /// Opens a new tab in a workspace with one pane.
    pub(crate) fn command_tab(
        &mut self,
        workspace: u64,
        name: &str,
        record: Pane,
    ) -> Result<PaneId, String> {
        let tab = self
            .add_tab(workspace, name.to_owned())
            .ok_or_else(|| "could not record a new tab".to_owned())?;
        let pane = self
            .reserve_pane(&record)
            .map_err(|error| format!("{error:#}"))?;
        let leaf = self.new_leaf(pane);
        let Some(entry) = self.tab_mut(tab) else {
            return Err("the new tab is gone".to_owned());
        };
        entry.focus = Some(leaf.id);
        entry.layout.split(None, leaf.clone(), Axis::Row);
        let inner = entry
            .layout
            .place(area_cells(entry.area))
            .first()
            .map(|placed| placed.inner)
            .unwrap_or_default();
        let record = Pane {
            agent: crate::agents::PaneAgent::default(),
            cols: inner.width.max(2),
            rows: inner.height.max(1),
            ..record
        };
        if let Err(error) = self.start_pane(pane, record, None) {
            if let Some(entry) = self.tab_mut(tab) {
                entry.layout.remove(leaf.id);
            }
            self.drop_empty_tab(tab);
            return Err(format!("{error:#}"));
        }
        self.apply_size(tab);
        self.broadcast_workspace();
        Ok(pane)
    }

    /// Starts a reserved pane's holder at the record's size, and shows the
    /// pane to every client.
    pub(crate) fn start_pane(
        &mut self,
        pane: PaneId,
        record: Pane,
        after: Option<PathBuf>,
    ) -> anyhow::Result<()> {
        let shell = self.config.shell.clone();
        let argv = argv(&record.launch, shell.as_deref()).context("a pane needs a command")?;
        // A configured shell is the pane's `SHELL` too, for the programs
        // that start a shell of their own.
        let mut env = record.env.clone();
        if record.launch == Launch::Shell
            && let Some(shell) = shell
        {
            env.push(("SHELL".to_owned(), shell));
        }
        if let Some(port) = record
            .spawn_worktree
            .and_then(|worktree| self.worktrees.get(&worktree))
            .and_then(|worktree| worktree.port)
        {
            env.push(("TWYX_PORT".to_owned(), port.to_string()));
        }
        let (link, welcome) = holders::start(
            holders::Start {
                binary: &self.holder_binary,
                socket: self.paths.pane_socket(pane),
                pane,
                argv: &argv,
                cwd: &record.cwd,
                env: &env,
                cols: record.cols,
                rows: record.rows,
                scrollback: self.config.scrollback_lines,
                scrollback_bytes: self.scrollback_cut(),
                history: record.history.then(|| self.paths.pane_history(pane)),
                after,
                colours: self.colours_for(pane),
                login: login_shell(&record.launch),
                log: self.paths.pane_log(pane),
            },
            &self.build,
            &self.events,
        )?;
        let (cols, rows) = holders::screen_size(&welcome.snapshot);
        self.panes.insert(
            pane,
            Pane {
                link: Some(link),
                cols,
                rows,
                screen: Some(welcome.snapshot.clone()),
                ..record
            },
        );
        self.broadcast_frames(FromDaemon::Snapshot {
            pane: pane.raw(),
            seq: 0,
            body: welcome.snapshot,
        });
        self.broadcast_pane(pane);
        self.send_colours(pane);
        Ok(())
    }

    /// Shows a pane to the client: its leaf, or for a pane without one, a
    /// new tab in the pane's workspace.
    pub(crate) fn show_pane(&mut self, client: u64, pane: PaneId) {
        let Some(workspace) = self.panes.get(&pane).map(|entry| entry.workspace) else {
            self.refuse(client, format!("no pane {pane}"));
            return;
        };
        let leaf = match self.leaf_of(pane) {
            Some((_, leaf)) => leaf.id,
            None => {
                // An unnamed tab shows its pane's name.
                let Some(tab) = self.add_tab(workspace, String::new()) else {
                    self.refuse(client, "could not record a new tab".to_owned());
                    return;
                };
                let leaf = self.new_leaf(pane);
                if let Some(entry) = self.tab_mut(tab) {
                    entry.focus = Some(leaf.id);
                    entry.layout.split(None, leaf.clone(), Axis::Row);
                }
                self.apply_size(tab);
                leaf.id
            }
        };
        self.show_leaf(client, workspace, leaf);
    }

    /// Removes a leaf, ends its pane, and gives its focus to a neighbour.
    pub(crate) fn close_leaf(&mut self, tab: u64, leaf: LeafId) {
        let Some(entry) = self.tab_mut(tab) else {
            return;
        };
        let Some(removed) = entry.layout.leaf(leaf) else {
            return;
        };
        let next = entry.layout.remove(leaf);
        if entry.focus == Some(leaf) {
            entry.focus = next;
        }
        for client in self.clients.values_mut() {
            if client.focus.get(&tab) == Some(&leaf) {
                match next {
                    Some(next) => client.focus.insert(tab, next),
                    None => client.focus.remove(&tab),
                };
            }
        }
        if let Some(pane) = removed.terminal() {
            self.end_pane(pane);
        }
        self.drop_empty_tab(tab);
        self.apply_size(tab);
        self.broadcast_workspace();
        self.send_focus_all();
    }

    /// Forgets a pane and deletes its history (Invariant 22). A running one
    /// is killed, and its holder is kept until it reports the exit.
    pub(crate) fn end_pane(&mut self, pane: PaneId) {
        // Closing a setup pane skips the rest of the setup.
        self.setup_ended(pane, None);
        self.resumes.forget(pane);
        self.reads_pane_gone(pane, true);
        self.loop_pane_gone(pane);
        self.reviewers.remove(&pane);
        let _ = std::fs::remove_dir_all(self.paths.pane_history(pane));
        let entry = self.panes.remove(&pane);
        // A holder that has not answered yet is told to end when it does.
        self.forsake_busy(pane);
        self.check_gone(pane);
        self.ship_gone(pane);
        if let Some(entry) = entry
            && let Some(link) = entry.link
        {
            if entry.state == PaneState::Running {
                link.send(ToHolder::Kill);
                self.closing.insert(pane, (link, std::time::Instant::now()));
            } else {
                link.send(ToHolder::AckExit);
            }
        }
        self.broadcast(FromDaemon::PaneClosed { pane: pane.raw() });
    }

    /// Kills the holder of each closed pane that has not exited within
    /// [`tuning::HOLDER_KILL_GRACE`] of being told to, with its command's
    /// session, so neither is left running.
    pub(crate) fn kill_overdue(&mut self) {
        let overdue: Vec<PaneId> = self
            .closing
            .iter()
            .filter(|(_, (_, since))| since.elapsed() >= tuning::HOLDER_KILL_GRACE)
            .map(|(pane, _)| *pane)
            .collect();
        for pane in overdue {
            let Some((link, _)) = self.closing.remove(&pane) else {
                continue;
            };
            if let Some(pid) = link
                .pid()
                .and_then(|pid| rustix::process::Pid::from_raw(pid.cast_signed()))
            {
                eprintln!(
                    "twyx daemon: the holder of closed pane {pane} did not exit; killing pid {}",
                    pid.as_raw_nonzero()
                );
                crate::reap::kill_holder(pid);
            }
            let _ = std::fs::remove_dir_all(self.paths.pane_history(pane));
            crate::logs::forget_empty(&self.paths, pane);
            self.advance_removals();
        }
    }

    pub(crate) fn drop_empty_tab(&mut self, tab: u64) {
        let Some(entry) = self.tab(tab) else {
            return;
        };
        if !entry.layout.is_empty() {
            return;
        }
        let workspace = entry.workspace;
        let siblings = self.workspace_tabs(workspace);
        let index = siblings.iter().position(|id| *id == tab).unwrap_or(0);
        self.tabs.retain(|(id, _)| *id != tab);
        // Clients on the tab move to its neighbour in the workspace.
        let next = siblings
            .get(index + 1)
            .or_else(|| index.checked_sub(1).and_then(|before| siblings.get(before)))
            .copied();
        for client in self.clients.values_mut() {
            client.focus.remove(&tab);
            if client.tab == Some(tab) {
                client.tab = next;
            }
        }
        if let Some(entry) = self.workspaces.get_mut(&workspace)
            && entry.active_tab == Some(tab)
        {
            entry.active_tab = next;
        }
        let orphaned: Vec<u64> = self
            .clients
            .iter()
            .filter(|(_, client)| client.interactive && client.tab.is_some())
            .map(|(id, _)| *id)
            .collect();
        for client in orphaned {
            if let Some(tab) = self.client(client).and_then(|client| client.tab)
                && self.tab(tab).is_some_and(|entry| entry.lease.is_none())
            {
                self.take_lease(tab, client);
            }
        }
    }

    pub(crate) fn close_tab(&mut self, tab: u64) {
        let leaves = self
            .tab(tab)
            .map(|entry| entry.layout.leaves())
            .unwrap_or_default();
        for leaf in leaves {
            self.close_leaf(tab, leaf.id);
        }
    }

    /// Starts an ended pane's command in a new holder, in the same leaf and
    /// at the same size.
    pub(crate) fn run_again(&mut self, id: u64, old: PaneId) {
        // A check's pane runs the check again, with new source keys.
        if let Ok(Some((worktree, name))) = self.store.check_of_pane(old) {
            self.run_check(id, worktree, name);
            return;
        }
        let Some(entry) = self.panes.get(&old) else {
            return;
        };
        if argv(&entry.launch, None).is_none() {
            return;
        }
        let launch = entry.launch.clone();
        self.restart(id, old, launch, crate::agents::PaneAgent::default());
    }

    /// Runs an ended pane's agent kind's resume command, for the agent
    /// session that ran when the pane ended, in the pane's leaf and the
    /// directory the agent last ran in, and focuses it for the client.
    pub(crate) fn resume(&mut self, id: u64, old: PaneId) {
        let Some((_, tab, leaf)) = self.resume_in_leaf(old) else {
            return;
        };
        self.set_focus(id, tab, leaf);
        self.apply_size(tab);
        self.broadcast_workspace();
    }

    /// Starts `launch` in a new holder that takes an ended pane's place, its
    /// directory, its size and its history, and focuses it for the client.
    /// Returns the new pane.
    pub(crate) fn restart(
        &mut self,
        id: u64,
        old: PaneId,
        launch: Launch,
        agent: crate::agents::PaneAgent,
    ) -> Option<PaneId> {
        let (pane, tab, leaf) = self.replace_ended(old, launch, agent, None)?;
        self.set_focus(id, tab, leaf);
        self.apply_size(tab);
        self.broadcast_workspace();
        Some(pane)
    }

    /// Starts `launch` in a new holder in an ended pane's leaf, with its
    /// size and its history above, in `cwd` or else the directory the old
    /// pane started in. Returns the new pane, its tab and its leaf.
    pub(crate) fn replace_ended(
        &mut self,
        old: PaneId,
        launch: Launch,
        agent: crate::agents::PaneAgent,
        cwd: Option<String>,
    ) -> Option<(PaneId, u64, LeafId)> {
        // A new shell or scrollback in the config applies to this pane.
        self.reload_config();
        let entry = self.panes.get(&old)?;
        if entry.state == PaneState::Running {
            return None;
        }
        let record = Pane {
            agent,
            link: None,
            cols: entry.cols,
            rows: entry.rows,
            state: PaneState::Running,
            screen: None,
            launch,
            last_cwd: cwd.clone(),
            cwd: cwd.unwrap_or_else(|| entry.cwd.clone()),
            title: String::new(),
            name: String::new(),
            history: entry.history,
            workspace: entry.workspace,
            spawn_worktree: entry.spawn_worktree,
            env: entry.env.clone(),
        };
        let (tab, leaf) = self.leaf_of(old)?;
        let pane = self.reserve_pane(&record).ok()?;
        // The old run's history shows above the new one.
        let after = Some(self.paths.pane_history(old));
        self.start_pane(pane, record, after).ok()?;
        if let Some(entry) = self.tab_mut(tab) {
            entry.layout.replace_pane(leaf.id, pane);
        }
        self.setup_moved(old, pane);
        self.end_pane(old);
        Some((pane, tab, leaf.id))
    }

    /// Focuses a leaf for one client, and shows it: a stack expands it and the
    /// floating layer raises it.
    pub(crate) fn set_focus(&mut self, id: u64, tab: u64, leaf: LeafId) {
        if let Some(client) = self.clients.get_mut(&id) {
            client.focus.insert(tab, leaf);
        }
        let Some(entry) = self.tab_mut(tab) else {
            return;
        };
        let moved = entry.focus.replace(leaf) != Some(leaf);
        let before = entry.layout.clone();
        entry.layout.reveal(leaf);
        let revealed = entry.layout != before;
        // An unnamed tab shows the name of its focused pane.
        let named = moved && entry.name.is_empty();
        if revealed {
            // A zoom that moved changes two panes' sizes.
            self.apply_size(tab);
        }
        if revealed || named {
            self.broadcast_workspace();
        }
        self.send_focus(id);
    }

    pub(crate) fn focus_side(&mut self, id: u64, side: Side) {
        let Some((tab, leaf)) = self.client_focus(id) else {
            return;
        };
        let Some(entry) = self.tab(tab) else {
            return;
        };
        if let Some(next) = entry.layout.neighbour(leaf, side, area_cells(entry.area)) {
            self.set_focus(id, tab, next);
        }
    }

    pub(crate) fn focus_leaf(&mut self, id: u64, leaf: LeafId) {
        let Some(tab) = self
            .tabs
            .iter()
            .find(|(_, entry)| entry.layout.contains(leaf))
            .map(|(tab, _)| *tab)
        else {
            return;
        };
        if self.client(id).and_then(|client| client.tab) != Some(tab) {
            self.select_tab(id, tab);
        }
        self.set_focus(id, tab, leaf);
    }

    pub(crate) fn resize_pane(&mut self, id: u64, side: Side) {
        self.edit_focused(id, |layout, leaf| {
            layout.resize(leaf, side, tuning::RESIZE_STEP);
        });
    }

    pub(crate) fn swap_pane(&mut self, id: u64, side: Side) {
        let Some((tab, _)) = self.client_focus(id) else {
            return;
        };
        let Some(area) = self.tab(tab).map(|entry| area_cells(entry.area)) else {
            return;
        };
        self.edit_focused(id, |layout, leaf| layout.swap(leaf, side, area));
    }

    /// Changes the layout around the client's focused leaf, then resizes the
    /// panes and tells every client.
    pub(crate) fn edit_focused(&mut self, id: u64, edit: impl FnOnce(&mut Layout, LeafId)) {
        let Some((tab, leaf)) = self.client_focus(id) else {
            return;
        };
        if let Some(entry) = self.tab_mut(tab) {
            edit(&mut entry.layout, leaf);
        }
        self.apply_size(tab);
        self.broadcast_workspace();
        self.send_focus(id);
    }

    /// Changes the layout of the tab that holds a leaf, then resizes its
    /// panes and tells every client.
    pub(crate) fn edit_leaf(&mut self, leaf: LeafId, edit: impl FnOnce(&mut Layout, Cells)) {
        let Some((tab, entry)) = self
            .tabs
            .iter_mut()
            .find(|(_, entry)| entry.layout.contains(leaf))
        else {
            return;
        };
        let tab = *tab;
        let area = area_cells(entry.area);
        edit(&mut entry.layout, area);
        self.apply_size(tab);
        self.broadcast_workspace();
    }

    /// Shows a tab in one client, in the tab's workspace.
    pub(crate) fn select_tab(&mut self, id: u64, tab: u64) {
        let Some(workspace) = self.tab(tab).map(|entry| entry.workspace) else {
            return;
        };
        if self.client_workspace(id) != workspace {
            self.switch_workspace(id, workspace);
        }
        let interactive = match self.clients.get_mut(&id) {
            Some(client) => {
                client.tab = Some(tab);
                client.interactive
            }
            None => return,
        };
        if let Some(entry) = self.workspaces.get_mut(&workspace) {
            entry.active_tab = Some(tab);
        }
        if interactive && self.tab(tab).is_some_and(|entry| entry.lease.is_none()) {
            self.take_lease(tab, id);
        }
        self.send_focus(id);
    }

    pub(crate) fn cycle_tab(&mut self, id: u64, forward: bool) {
        let tabs = self.workspace_tabs(self.client_workspace(id));
        let count = tabs.len();
        let current = self
            .client(id)
            .and_then(|client| client.tab)
            .and_then(|tab| tabs.iter().position(|entry| *entry == tab));
        let (Some(current), true) = (current, count > 0) else {
            return;
        };
        let next = if forward {
            (current + 1) % count
        } else {
            (current + count - 1) % count
        };
        self.select_tab(id, tabs[next]);
    }

    pub(crate) fn refuse(&self, id: u64, reason: String) {
        if let Some(client) = self.client(id) {
            self.post(&client.out, FromDaemon::Refused { reason });
        }
    }

    fn send_focus_all(&self) {
        for id in self.clients.keys() {
            self.send_focus(*id);
        }
    }
}

/// Where a new pane goes, and who follows it there.
struct Target {
    workspace: u64,
    /// The tab to add it to; a new tab when `None`.
    tab: Option<u64>,
    /// The leaf it goes beside in that tab.
    beside: Option<LeafId>,
    /// The asking client shows a new tab and takes its size lease.
    follows: bool,
    /// The new pane takes the asking client's focus and the tab's, and a
    /// new tab becomes the one clients land on in the workspace.
    focus: bool,
}

/// The command a pane runs: a shell runs `shell`, the configured one, else
/// `$SHELL`. An adopted pane with no record cannot run again.
pub(crate) fn argv(launch: &Launch, shell: Option<&str>) -> Option<Vec<String>> {
    match launch {
        Launch::Shell => Some(vec![shell.map_or_else(
            || std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".to_owned()),
            str::to_owned,
        )]),
        Launch::Command(argv) if !argv.is_empty() => Some(argv.clone()),
        Launch::Command(_) | Launch::Unknown => None,
    }
}

/// Whether a pane's shell starts as a login shell. On macOS it does, as in
/// Terminal.app, iTerm2 and Ghostty, so that `.zprofile` and
/// `.bash_profile` run in each pane; on Linux the login session already ran
/// them. Only the shell of `Launch::Shell` is one: a stored record keeps
/// that launch, not an argv, so a pane started by an older daemon starts
/// again as a login shell too.
pub(crate) fn login_shell(launch: &Launch) -> bool {
    cfg!(target_os = "macos") && *launch == Launch::Shell
}

/// Moving tabs, and closing with a question first.
impl Daemon {
    /// Moves a tab to a position among its workspace's tabs; past the end
    /// is the end. The order is the store's, so it outlives the daemon.
    pub(crate) fn move_tab(&mut self, tab: u64, to: usize) {
        let Some(workspace) = self.tab(tab).map(|entry| entry.workspace) else {
            return;
        };
        let siblings = self.workspace_tabs(workspace);
        let to = to.min(siblings.len().saturating_sub(1));
        if siblings.get(to) == Some(&tab) {
            return;
        }
        let Some(from) = self.tabs.iter().position(|(id, _)| *id == tab) else {
            return;
        };
        let entry = self.tabs.remove(from);
        let others: Vec<u64> = siblings.into_iter().filter(|id| *id != tab).collect();
        let at = |id: u64, tabs: &[(u64, crate::daemon::Tab)]| {
            tabs.iter().position(|(entry, _)| *entry == id)
        };
        let index = match others.get(to) {
            Some(before) => at(*before, &self.tabs),
            None => others
                .last()
                .and_then(|last| at(*last, &self.tabs))
                .map(|last| last + 1),
        }
        .unwrap_or(from.min(self.tabs.len()));
        self.tabs.insert(index, entry);
        self.broadcast_workspace();
    }

    /// Moves the tab a client shows one place, wrapping at the ends.
    pub(crate) fn shift_tab(&mut self, id: u64, forward: bool) {
        let Some(tab) = self.client(id).and_then(|client| client.tab) else {
            return;
        };
        let Some(workspace) = self.tab(tab).map(|entry| entry.workspace) else {
            return;
        };
        let tabs = self.workspace_tabs(workspace);
        let count = tabs.len();
        let Some(at) = tabs.iter().position(|entry| *entry == tab) else {
            return;
        };
        let to = if forward {
            (at + 1) % count
        } else {
            (at + count - 1) % count
        };
        self.move_tab(tab, to);
    }

    /// Closes a leaf or a tab. With `ask`, a pane in it that runs a program
    /// keeps it open, and the client is asked to confirm instead.
    pub(crate) fn close(&mut self, id: u64, what: Closing, ask: bool) {
        let (tab, leaf) = match what {
            Closing::FocusedPane => match self.client_focus(id) {
                Some((tab, leaf)) => (tab, Some(leaf)),
                None => return,
            },
            Closing::FocusedTab => match self.client(id).and_then(|client| client.tab) {
                Some(tab) => (tab, None),
                None => return,
            },
            Closing::Leaf(leaf) => match self
                .tabs
                .iter()
                .find(|(_, entry)| entry.layout.contains(leaf))
            {
                Some((tab, _)) => (*tab, Some(leaf)),
                None => return,
            },
            Closing::Tab(tab) => (tab, None),
        };
        let Some(entry) = self.tab(tab) else {
            return;
        };
        if ask {
            let leaves = match leaf {
                Some(leaf) => entry.layout.leaf(leaf).into_iter().collect(),
                None => entry.layout.leaves(),
            };
            let mut programs: Vec<String> = Vec::new();
            for program in leaves
                .iter()
                .filter_map(|leaf| leaf.terminal())
                .filter_map(|pane| self.running_program(pane))
            {
                if !programs.contains(&program) {
                    programs.push(program);
                }
            }
            if !programs.is_empty() {
                let what = match leaf {
                    Some(leaf) => Closing::Leaf(leaf),
                    None => Closing::Tab(tab),
                };
                self.reply(id, FromDaemon::ConfirmClose { what, programs });
                return;
            }
        }
        match leaf {
            Some(leaf) => self.close_leaf(tab, leaf),
            None => self.close_tab(tab),
        }
    }

    /// What closing a pane would end, to ask about first: its agent
    /// session's kind, else its foreground program when that is not a
    /// shell. A pane started with a command runs it until it ends. `None`
    /// for an ended pane, a shell at its prompt, or a shell whose
    /// foreground process the daemon has not heard of.
    pub(crate) fn running_program(&self, pane: PaneId) -> Option<String> {
        let entry = self.panes.get(&pane)?;
        if entry.state != PaneState::Running {
            return None;
        }
        running(
            &entry.launch,
            entry.agent.foreground().map(|(_, name)| name),
            entry
                .agent
                .session
                .as_ref()
                .map(|session| session.kind.as_str()),
            self.config.shell.as_deref(),
        )
    }
}

/// Programs that are a shell at its prompt when they are a pane's
/// foreground process.
const SHELLS: &[&str] = &[
    "sh", "bash", "zsh", "fish", "dash", "ash", "ksh", "mksh", "yash", "tcsh", "csh", "nu",
    "elvish", "xonsh", "pwsh", "osh", "oil",
];

/// What runs in a running pane started with `launch`, whose foreground
/// process is `foreground` and whose agent session is of kind `agent`.
/// `configured` is the shell the config names.
fn running(
    launch: &Launch,
    foreground: Option<&str>,
    agent: Option<&str>,
    configured: Option<&str>,
) -> Option<String> {
    if let Some(kind) = agent {
        return Some(kind.to_owned());
    }
    let shell = |name: &str| {
        SHELLS.contains(&name)
            || argv(&Launch::Shell, configured)
                .is_some_and(|shell| twyx_core::agent::process_name(&shell) == name)
    };
    match launch {
        // The command is the pane: a shell running a script is busy too.
        Launch::Command(command) => foreground
            .map(str::to_owned)
            .or_else(|| Some(twyx_core::agent::process_name(command)))
            .filter(|name| !name.is_empty()),
        Launch::Shell | Launch::Unknown => {
            foreground.filter(|name| !shell(name)).map(str::to_owned)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pane_runs_a_program_unless_its_shell_is_at_the_prompt() {
        let command = Launch::Command(vec!["/bin/sh".to_owned(), "-c".to_owned(), "x".to_owned()]);
        // A shell at its prompt, or not heard from yet, runs nothing.
        assert_eq!(running(&Launch::Shell, Some("zsh"), None, None), None);
        assert_eq!(running(&Launch::Shell, Some("bash"), None, None), None);
        assert_eq!(running(&Launch::Shell, None, None, None), None);
        assert_eq!(running(&Launch::Unknown, Some("fish"), None, None), None);
        // So does a shell only the config names.
        assert_eq!(
            running(&Launch::Shell, Some("rc"), None, Some("/opt/rc")),
            None
        );
        assert_eq!(
            running(&Launch::Shell, Some("rc"), None, None),
            Some("rc".to_owned())
        );
        // A program in the foreground, or an agent session, does.
        assert_eq!(
            running(&Launch::Shell, Some("nvim"), None, None),
            Some("nvim".to_owned())
        );
        assert_eq!(
            running(&Launch::Shell, Some("node"), Some("claude"), None),
            Some("claude".to_owned())
        );
        assert_eq!(
            running(&Launch::Shell, Some("zsh"), Some("codex"), None),
            Some("codex".to_owned())
        );
        // A command pane runs its command, even a shell's script.
        assert_eq!(
            running(&command, Some("sh"), None, None),
            Some("sh".to_owned())
        );
        assert_eq!(running(&command, None, None, None), Some("sh".to_owned()));
        assert_eq!(
            running(&command, Some("cargo"), None, None),
            Some("cargo".to_owned())
        );
    }

    #[test]
    fn a_shell_pane_runs_the_configured_shell_else_the_users() {
        assert_eq!(
            argv(&Launch::Shell, Some("/usr/bin/fish")),
            Some(vec!["/usr/bin/fish".to_owned()])
        );
        let users = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".to_owned());
        assert_eq!(argv(&Launch::Shell, None), Some(vec![users]));
        // A command is not a shell.
        let command = Launch::Command(vec!["htop".to_owned()]);
        assert_eq!(
            argv(&command, Some("/usr/bin/fish")),
            Some(vec!["htop".to_owned()])
        );
        assert_eq!(argv(&Launch::Unknown, Some("/usr/bin/fish")), None);
    }

    #[test]
    fn only_a_shell_on_macos_is_a_login_shell() {
        assert_eq!(login_shell(&Launch::Shell), cfg!(target_os = "macos"));
        assert!(!login_shell(&Launch::Command(vec!["zsh".to_owned()])));
        assert!(!login_shell(&Launch::Unknown));
    }
}
