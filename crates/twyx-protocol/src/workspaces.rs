//! The sidebar and the workspace actions both clients share: the overview
//! the daemon keeps current, the workspace mode cursor, and the requests,
//! dialogs and answers of the worktree actions.

use std::collections::{BTreeSet, HashMap};

use twyx_core::keys::Command;
use twyx_core::layout::LeafId;

use crate::client::{
    ChecksInfo, Fix, FromDaemon, InboxItem, LandingInfo, Overview, PaneInfo, RemovalPlan, ToDaemon,
    WorkspaceInfo,
};
use crate::dialog::{Dialog, Purpose};
use crate::elsewhere::Known;
use crate::field::Field;
use crate::landing::{self, LandingKey};
use crate::lists::{CheckKey, InboxKey};
use crate::palette::Choice;
use crate::sidebar::{self, Kind, Row, Target};
use crate::task::TaskForm;

/// What a command or an answer asks of the client.
#[derive(Debug, Default, PartialEq)]
pub struct Effect {
    /// Put this machine in view first; `None` in it is the client's own.
    pub view: Option<Option<String>>,
    pub requests: Vec<ToDaemon>,
    pub dialog: Option<Dialog>,
    /// Open the workspace switcher.
    pub switcher: bool,
    /// Leave workspace mode.
    pub leave: bool,
    /// The sidebar docked or undocked: the tab area changed.
    pub resized: bool,
    /// Close the open list.
    pub close: bool,
    /// Open the landing view of this worktree.
    pub landing: Option<u64>,
    /// The worktree whose setup the requests ask for, on the machine that
    /// comes into view.
    pub setup: Option<u64>,
}

/// A workspace on its machine: two daemons use the same numbers.
type On = (Option<String>, u64);

/// What a worktree action applies to.
struct Subject {
    machine: Option<String>,
    project: Option<u64>,
    worktree: Option<u64>,
}

#[derive(Debug, Default)]
pub struct Workspaces {
    pub overview: Option<Overview>,
    /// The machine in view, by its name in the config; `None` is the one the
    /// client runs on. The overview and the bells are its own.
    pub view: Option<String>,
    /// This machine, and the others the client shows.
    pub(crate) home: Known,
    pub(crate) others: Vec<Known>,
    /// What `twyx attach <machine>:<name>` asked for, until the machine
    /// says what it has.
    pub wanted: Option<(String, String)>,
    pub(crate) sidebar_shown: bool,
    pub(crate) focused: bool,
    /// When the user last gave the client input, and when the daemons were
    /// last told so.
    pub(crate) touched: Option<std::time::Instant>,
    pub(crate) touch_told: Option<std::time::Instant>,
    /// The inbox of every machine, newest first.
    pub inbox: Vec<InboxItem>,
    /// The panes that rang their bell unseen, as the daemon last sent them.
    pub bells: BTreeSet<u64>,
    /// Whether the sidebar stays beside the panes.
    pub docked: bool,
    /// The workspace mode cursor, as a row index.
    pub cursor: usize,
    pub rows: Vec<Row>,
    /// The outcome of the last action, for the status bar.
    pub message: Option<String>,
    /// A worktree this client asked for, to show once it exists.
    switch_to_new: bool,
    /// The worktree this client asked to set up.
    setup_for: Option<u64>,
    /// The checks of the worktree the checks overlay last asked for.
    pub checks: Option<ChecksInfo>,
    /// The landing the landing view last got, and the worktree it is open
    /// for.
    pub landing: Option<LandingInfo>,
    landing_for: Option<u64>,
    /// The files of the workspace the client last asked about.
    pub files: crate::files::FileTree,
    /// Whether the client's dialog shows these lines in full; every line
    /// fits when it is not set. A trust prompt that cannot show its whole
    /// file offers no key to trust it.
    pub fits: Option<fn(&[String]) -> bool>,
    /// Where this client was before, for the last pane, tab and workspace.
    pub recent: crate::recent::Recent,
}

impl Workspaces {
    /// A client's workspaces: its sidebar docked or not at first, and its
    /// dialog's rule for what it shows in full.
    pub fn new(docked: bool, fits: Option<fn(&[String]) -> bool>) -> Self {
        Self {
            docked,
            fits,
            focused: true,
            touched: None,
            touch_told: None,
            home: Known::here(),
            ..Self::default()
        }
    }

    /// Builds the rows again from the overviews. Whether they changed, as
    /// they also do with time.
    pub fn refresh(
        &mut self,
        shown: Option<&WorkspaceInfo>,
        focus: Option<LeafId>,
        panes: &HashMap<u64, PaneInfo>,
    ) -> bool {
        self.recent.observe(&self.view, shown, focus);
        let mut rows = Vec::new();
        for known in self.every() {
            let name = known.name();
            let in_view = name == self.view;
            let (overview, bells) = if in_view {
                (self.overview.as_ref(), &self.bells)
            } else {
                (known.overview.as_ref(), &known.bells)
            };
            let mut group = overview.map_or_else(Vec::new, |overview| {
                let title = |pane: u64| match panes.get(&pane).filter(|_| in_view) {
                    Some(pane) => pane.name.clone(),
                    None => overview
                        .workspaces
                        .iter()
                        .flat_map(|workspace| &workspace.panes)
                        .find(|each| each.pane == pane)
                        .map(|each| each.name.clone())
                        .unwrap_or_default(),
                };
                let mut rows = sidebar::rows(
                    overview,
                    shown.filter(|_| in_view).map(|shown| shown.workspace),
                    focus.filter(|_| in_view),
                    title,
                );
                sidebar::ring(&mut rows, overview, bells);
                rows
            });
            if !self.others.is_empty() {
                // The machine's name stands where its spaces' heading was.
                let own = known.row();
                match group.first_mut() {
                    Some(heading) => *heading = own,
                    None => group.push(own),
                }
                for row in &mut group {
                    row.machine.clone_from(&name);
                    if known.is_down() {
                        // An old state must not look like a present one.
                        row.offline = true;
                        row.mark = None;
                        row.bell = false;
                        if row.kind != Kind::Machine {
                            row.word.clear();
                        }
                    }
                }
                if !rows.is_empty() {
                    rows.push(sidebar::blank());
                }
            }
            rows.extend(group);
        }
        let changed = rows != self.rows;
        self.rows = rows;
        if self.rows.is_empty() {
            return changed;
        }
        self.cursor = self.cursor.min(self.rows.len().saturating_sub(1));
        if self
            .rows
            .get(self.cursor)
            .is_some_and(|row| row.kind == Kind::Heading)
        {
            self.cursor = self.step(self.cursor, true).unwrap_or(self.cursor);
        }
        changed
    }

    /// The next row the cursor can stand on, past headings.
    fn step(&self, from: usize, down: bool) -> Option<usize> {
        let choosable = |index: &usize| self.rows[*index].kind != Kind::Heading;
        if down {
            (from + 1..self.rows.len()).find(choosable)
        } else {
            (0..from).rev().find(choosable)
        }
    }

    /// Puts the cursor on the client's own workspace.
    pub fn focus_current(&mut self) {
        if let Some(index) = self
            .rows
            .iter()
            .position(|row| row.current && row.kind != Kind::Pane)
            .or_else(|| self.rows.iter().position(|row| row.current))
        {
            self.cursor = index;
        }
    }

    /// Shows a row's workspace, worktree, pane or machine.
    pub fn open(&mut self, index: usize) -> Effect {
        match self.rows.get(index) {
            Some(Row {
                target: Some(target),
                machine,
                ..
            }) => self.show_target(machine.clone(), target.clone()),
            _ => Effect::default(),
        }
    }

    /// The workspaces in sidebar order, each on its machine, and whether it
    /// is out of reach.
    fn order(&self) -> Vec<(On, bool)> {
        let mut order: Vec<(On, bool)> = Vec::new();
        for row in &self.rows {
            if let Some(Target::Workspace(workspace)) = row.target
                && row.kind != Kind::Pane
            {
                let on = (row.machine.clone(), workspace);
                if order.iter().all(|(seen, _)| *seen != on) {
                    order.push((on, row.offline));
                }
            }
        }
        order
    }

    /// What a worktree action applies to: the cursor's row in workspace
    /// mode, else the shown workspace.
    fn subject(&self, in_mode: bool, shown: Option<&WorkspaceInfo>) -> Subject {
        if in_mode && let Some(row) = self.rows.get(self.cursor) {
            return Subject {
                machine: row.machine.clone(),
                project: row.project,
                worktree: row.worktree,
            };
        }
        let worktree = shown.and_then(|shown| shown.worktree.as_ref());
        Subject {
            machine: self.view.clone(),
            project: worktree.map(|worktree| worktree.project).or_else(|| {
                let id = shown?.workspace;
                self.overview
                    .as_ref()?
                    .workspaces
                    .iter()
                    .find(|summary| summary.workspace == id)?
                    .project
            }),
            worktree: worktree.map(|worktree| worktree.worktree),
        }
    }

    fn git_project(&self, machine: &Option<String>, project: u64) -> bool {
        self.overview_on(machine).is_some_and(|overview| {
            overview
                .projects
                .iter()
                .any(|entry| entry.project == project && entry.git)
        })
    }

    /// The worktree whose setup was asked for on the machine that just came
    /// into view.
    pub fn sets_up(&mut self, worktree: Option<u64>) {
        self.setup_for = worktree.or(self.setup_for);
    }

    /// Runs one workspace command.
    pub fn command(
        &mut self,
        command: Command,
        in_mode: bool,
        shown: Option<&WorkspaceInfo>,
    ) -> Effect {
        let mut effect = Effect::default();
        match command {
            Command::ToggleSidebar => {
                self.docked = !self.docked;
                effect.resized = true;
            }
            Command::Switcher => {
                effect.switcher = true;
                effect.leave = true;
            }
            Command::SidebarUp | Command::SidebarDown => {
                let down = command == Command::SidebarDown;
                self.cursor = self.step(self.cursor, down).unwrap_or(self.cursor);
            }
            Command::SidebarOpen => {
                effect = self.open(self.cursor);
                effect.leave = true;
            }
            Command::NextWorkspace | Command::PreviousWorkspace => {
                let order: Vec<On> = self
                    .order()
                    .into_iter()
                    .filter(|(_, offline)| !offline)
                    .map(|(on, _)| on)
                    .collect();
                let at = shown
                    .and_then(|shown| {
                        order.iter().position(|(machine, id)| {
                            *machine == self.view && *id == shown.workspace
                        })
                    })
                    .unwrap_or(0);
                let next = if command == Command::NextWorkspace {
                    (at + 1) % order.len().max(1)
                } else {
                    (at + order.len().max(1) - 1) % order.len().max(1)
                };
                if let Some(on) = order.get(next) {
                    effect = self.show(on.clone());
                }
            }
            Command::GoToWorkspace(number) => {
                match self.order().get(usize::from(number).saturating_sub(1)) {
                    Some((on, _)) => effect = self.show(on.clone()),
                    None => self.message = Some(format!("no workspace {number}")),
                }
                effect.leave = true;
            }
            Command::LastWorkspace => {
                let order = self.order();
                match self
                    .recent
                    .last_workspace()
                    .filter(|last| order.iter().any(|(on, _)| on == *last))
                    .cloned()
                {
                    Some(on) => effect = self.show(on),
                    None => self.message = Some("no workspace to go back to".to_owned()),
                }
                effect.leave = true;
            }
            Command::LastPane => match self.recent.last_pane(shown) {
                Some(request) => effect.requests.push(request),
                None => self.message = Some("no pane to go back to".to_owned()),
            },
            Command::LastTab => match self.recent.last_tab(shown) {
                Some(request) => effect.requests.push(request),
                None => self.message = Some("no tab to go back to".to_owned()),
            },
            Command::NewWorktree => {
                let on = self.subject(in_mode, shown);
                match on.project {
                    Some(project) if self.git_project(&on.machine, project) => {
                        effect = self.at(
                            on.machine,
                            Effect {
                                dialog: Some(Dialog::Prompt {
                                    title: "new worktree: branch".to_owned(),
                                    text: Field::new(),
                                    purpose: Purpose::NewWorktree { project },
                                }),
                                ..Effect::default()
                            },
                        );
                    }
                    _ => self.message = Some("not in a Git repository".to_owned()),
                }
            }
            Command::OpenProject => {
                effect.dialog = Some(Dialog::Prompt {
                    title: self.view.as_ref().map_or_else(
                        || "open project".to_owned(),
                        |machine| format!("open project on {machine}"),
                    ),
                    text: Field::with("~/"),
                    purpose: Purpose::OpenProject {
                        completes: self.view.is_none(),
                    },
                });
                effect.leave = true;
            }
            Command::RemoveWorktree | Command::SetupWorktree => {
                let on = self.subject(in_mode, shown);
                match on.worktree {
                    Some(worktree) => {
                        let setup = command == Command::SetupWorktree;
                        effect = self.at(
                            on.machine,
                            Effect {
                                requests: vec![if setup {
                                    ToDaemon::Setup { worktree }
                                } else {
                                    ToDaemon::PlanRemoval { worktree }
                                }],
                                setup: setup.then_some(worktree),
                                ..Effect::default()
                            },
                        );
                        // A turn to another machine forgets what this one
                        // was asked, so the client says this after it.
                        if effect.view.is_none() {
                            self.setup_for = effect.setup.take().or(self.setup_for);
                        }
                    }
                    None => self.message = Some("no worktree here".to_owned()),
                }
            }
            _ => {}
        }
        effect
    }

    /// Shows a workspace, and moves the cursor to it: the worktree's row
    /// rather than its project's.
    fn show(&mut self, (machine, workspace): On) -> Effect {
        let target = Some(Target::Workspace(workspace));
        let row = |kinds: &[Kind]| {
            self.rows.iter().position(|row| {
                row.target == target && row.machine == machine && kinds.contains(&row.kind)
            })
        };
        if let Some(index) =
            row(&[Kind::Worktree, Kind::Workspace]).or_else(|| row(&[Kind::Project]))
        {
            self.cursor = index;
        }
        self.show_target(machine, Target::Workspace(workspace))
    }

    /// Does what a palette entry stands for; a command runs in the client
    /// instead.
    pub fn choose(&mut self, choice: Choice) -> Effect {
        let requests = choice.request().into_iter().collect();
        let effect = Effect {
            requests,
            ..Effect::default()
        };
        match choice {
            Choice::On { machine, .. } => self.at(machine, effect),
            _ => effect,
        }
    }

    /// Drops what the client asked the machine that was in view.
    pub(crate) fn forget_asked(&mut self) {
        self.switch_to_new = false;
        self.setup_for = None;
        self.checks = None;
        self.landing = None;
        self.landing_for = None;
        self.files = Default::default();
        self.message = None;
    }

    /// Takes a prompt's text.
    pub fn prompted(&mut self, purpose: Purpose, text: String) -> Effect {
        let mut effect = Effect::default();
        if let Purpose::Note {
            worktree,
            path,
            lines,
        } = &purpose
        {
            effect.requests.push(ToDaemon::AddNote {
                worktree: *worktree,
                path: path.clone(),
                lines: *lines,
                body: text.clone(),
            });
        }
        if let Purpose::EditNote { note } = purpose {
            effect.requests.push(ToDaemon::DecideNote {
                note,
                decision: crate::client::NoteDecision::Edit(text.clone()),
            });
        }
        if let Purpose::RenameTab { tab } = purpose {
            effect.requests.push(ToDaemon::RenameTab {
                tab,
                name: text.clone(),
            });
        }
        if let Purpose::CopySearch { down } = purpose {
            let action = if down {
                crate::holder::CopyAction::SearchDown(text.clone())
            } else {
                crate::holder::CopyAction::Search(text.clone())
            };
            effect.requests.push(ToDaemon::Copy(action));
        }
        if let Purpose::Commit { worktree } = purpose {
            effect.requests.push(ToDaemon::Commit {
                worktree,
                message: text.clone(),
            });
        }
        if let Purpose::OpenProject { .. } = purpose {
            // Its machine's daemon knows the home directory there.
            effect.requests.push(ToDaemon::Open {
                path: text.clone(),
                switch: true,
            });
        }
        if let Purpose::LoopAnswer { id } = purpose {
            effect.requests.push(ToDaemon::ContinueLoop {
                id,
                answer: Some(text.clone()),
            });
        }
        if let Purpose::NewWorktree { project } = purpose {
            self.switch_to_new = true;
            self.message = Some(format!("creating {text}"));
            effect.requests.push(ToDaemon::NewWorktree {
                project,
                branch: text,
                start: None,
            });
        }
        effect
    }

    /// Takes a confirmation's key.
    pub fn confirmed(&mut self, purpose: Purpose, key: char) -> Effect {
        let mut effect = Effect::default();
        match purpose {
            Purpose::RemoveWorktree { plan } => {
                effect.requests.push(ToDaemon::RemoveWorktree {
                    plan,
                    delete_branch: key == 'd',
                });
            }
            Purpose::TrustSetup { worktree, hash } => {
                effect
                    .requests
                    .push(ToDaemon::TrustSetup { worktree, hash });
            }
            Purpose::Resume { this, all } => {
                effect.requests.push(ToDaemon::Resume {
                    panes: if key == 'a' { all } else { vec![this] },
                });
            }
            Purpose::SendNotes { worktree, panes } => {
                if let Some(pane) = key
                    .to_digit(10)
                    .and_then(|digit| panes.get((digit as usize).checked_sub(1)?))
                {
                    effect.requests.push(ToDaemon::SendNotes {
                        worktree,
                        pane: *pane,
                    });
                }
            }
            Purpose::Push { worktree } => effect.requests.push(ToDaemon::Push { worktree }),
            Purpose::SendText { text, panes } => {
                if let Some(pane) = key
                    .to_digit(10)
                    .and_then(|digit| panes.get((digit as usize).checked_sub(1)?))
                {
                    effect
                        .requests
                        .push(ToDaemon::SendText { pane: *pane, text });
                }
            }
            Purpose::Land {
                worktree,
                head,
                pull,
            } => {
                effect.requests.push(ToDaemon::Land {
                    worktree,
                    head,
                    pull,
                });
                if pull.is_none() {
                    // Its progress shows there.
                    effect.landing = Some(worktree);
                }
            }
            Purpose::Landed { worktree } => effect.requests.push(if key == 'p' {
                ToDaemon::PushBase { worktree }
            } else {
                ToDaemon::PlanRemoval { worktree }
            }),
            Purpose::TrustChecks { worktree, hash } => {
                effect
                    .requests
                    .push(ToDaemon::TrustChecks { worktree, hash });
            }
            Purpose::Reconnect { machine } => {
                return self.ssh_pane(&machine, crate::machines::sign_in);
            }
            Purpose::InstallOn { machine } => {
                return self.ssh_pane(&machine, crate::machines::install);
            }
            Purpose::Close { what } => {
                if key == 'y' {
                    effect.requests.push(ToDaemon::Close { what, ask: false });
                }
            }
            Purpose::NewWorktree { .. }
            | Purpose::Commit { .. }
            | Purpose::PullRequest { .. }
            | Purpose::FixUntilReady { .. }
            | Purpose::Integrations
            | Purpose::RenameTab { .. }
            | Purpose::CopySearch { .. }
            | Purpose::OpenLink { .. }
            | Purpose::OpenProject { .. }
            | Purpose::NewTask { .. }
            | Purpose::NewLoop { .. }
            | Purpose::LoopAnswer { .. }
            | Purpose::Note { .. }
            | Purpose::EditNote { .. }
            | Purpose::Reviewer { .. } => {}
        }
        effect
    }

    /// Takes an answer from the daemon.
    pub fn answer(&mut self, message: &FromDaemon) -> Effect {
        let mut effect = Effect::default();
        match message {
            FromDaemon::Overview(overview) => self.overview = Some(overview.clone()),
            FromDaemon::Inbox(items) => self.take_inbox(&self.view.clone(), items.clone()),
            FromDaemon::ReviewerStarted { agent, .. } => {
                self.message = Some(format!(
                    "{agent} reviews in a tab of its own; its findings show here"
                ));
            }
            FromDaemon::Bells { panes } => self.bells = panes.iter().copied().collect(),
            FromDaemon::Delivered { result, .. } => {
                self.message = Some(match result {
                    Ok(()) => "sent to the agent".to_owned(),
                    Err(reason) => format!("on the clipboard: {reason}"),
                });
            }
            FromDaemon::LoopStarted { id, note, .. } => {
                self.message = Some(match note {
                    Some(note) => format!("loop {id} started; {note}"),
                    None => format!("loop {id} started"),
                });
            }
            FromDaemon::TaskStarted { branch, note, .. } => {
                self.message = Some(match note {
                    Some(note) => format!("started {branch}; {note}"),
                    None => format!("started {branch}"),
                });
            }
            FromDaemon::WorktreeAdded {
                worktree,
                workspace,
                setup,
            } => {
                let mut text = format!("created {}", worktree.name);
                if setup.untrusted {
                    text.push_str("; its setup file is not trusted (ctrl-g w u)");
                }
                if let Some(error) = setup.errors.first() {
                    text = format!("{text}; setup: {error}");
                }
                self.message = Some(text);
                if std::mem::take(&mut self.switch_to_new) {
                    effect.requests.push(ToDaemon::SwitchWorkspace {
                        workspace: *workspace,
                    });
                }
            }
            FromDaemon::RemovalPlan(plan) => effect.dialog = Some(removal(plan)),
            FromDaemon::ConfirmClose { what, programs } => {
                effect.dialog = Some(Dialog::confirm_close(*what, programs));
            }
            FromDaemon::WorktreeRemoved { branch, .. } => {
                self.message = Some(match branch {
                    Some(Ok(branch)) => format!("removed the worktree and the branch {branch}"),
                    Some(Err(error)) => format!("removed the worktree; {error}"),
                    None => "removed the worktree".to_owned(),
                });
            }
            FromDaemon::SetupFile(info) => {
                match (info, self.setup_for) {
                    (Some(info), _) if !info.trusted => {
                        let mut lines = vec![format!("{} in the worktree", info.path)];
                        lines.push(format!("sha256 {}", info.hash));
                        if let Some(error) = &info.error {
                            lines.push(error.clone());
                        }
                        lines.extend(
                            info.shared
                                .iter()
                                .map(|path| format!("links {path} from the main worktree")),
                        );
                        lines.extend(
                            info.commands
                                .iter()
                                .map(|command| format!("runs {command}")),
                        );
                        lines.push("Trust covers this file as it is now, not the scripts its commands run.".to_owned());
                        effect.dialog = Some(Dialog::Confirm {
                            title: "trust the setup file".to_owned(),
                            keys: self.trust_keys(&lines, "trust and set up"),
                            lines: self.shown_lines(lines, "twyx worktree setup"),
                            purpose: Purpose::TrustSetup {
                                worktree: info.worktree,
                                hash: info.hash.clone(),
                            },
                        });
                    }
                    (_, Some(worktree)) => effect.requests.push(ToDaemon::RunSetup { worktree }),
                    (_, None) => {}
                }
            }
            FromDaemon::SetupTrusted { worktree } => {
                effect.requests.push(ToDaemon::RunSetup {
                    worktree: *worktree,
                });
            }
            FromDaemon::SetupDone { report, .. } => {
                self.setup_for = None;
                let mut parts = Vec::new();
                if !report.copied.is_empty() {
                    parts.push(format!("copied {}", report.copied.len()));
                }
                if !report.linked.is_empty() {
                    parts.push(format!("linked {}", report.linked.len()));
                }
                if report.pane.is_some() {
                    parts.push("setup runs in the setup tab".to_owned());
                }
                parts.extend(report.errors.iter().cloned());
                self.message = Some(if parts.is_empty() {
                    "nothing to set up".to_owned()
                } else {
                    parts.join("; ")
                });
            }
            FromDaemon::Shipped(report) => self.message = Some(shipped(report)),
            FromDaemon::Landing(info) => self.landing = Some((**info).clone()),
            FromDaemon::LandingMoved { worktree } if self.landing_for == Some(*worktree) => {
                effect.requests.push(ToDaemon::Landing {
                    worktree: *worktree,
                    read: false,
                });
            }
            FromDaemon::Landed {
                worktree,
                base,
                commit,
                push,
            } => {
                let at = twyx_core::landing::short(commit);
                self.message = Some(format!("{base} is at {at}"));
                // Only over the view that waits for it: a prompt that
                // appears by itself would take the keys meant for a pane.
                if self.landing_for == Some(*worktree) {
                    effect.dialog = Some(landing::landed(*worktree, base, at, push.as_deref()));
                    self.landing_for = None;
                }
            }
            FromDaemon::Checks(info) => self.checks = Some(info.clone()),
            FromDaemon::Files(list) => self.files.answer(list.clone()),
            FromDaemon::CheckStarted { worktree, name, .. } => {
                self.message = Some(format!("check {name} runs; ctrl-g e and o show it"));
                effect.requests.push(ToDaemon::Checks {
                    worktree: *worktree,
                });
            }
            FromDaemon::CheckEnded(run) => {
                if let Some(outcome) = run.outcome {
                    let mut text = format!("check {}: {}", run.name, outcome.name());
                    if outcome == twyx_core::check::Outcome::Pass {
                        text = format!("{text}. {}", twyx_core::check::EVIDENCE);
                    }
                    self.message = Some(text);
                }
                if self
                    .checks
                    .as_ref()
                    .is_some_and(|info| info.worktree == run.worktree)
                {
                    effect.requests.push(ToDaemon::Checks {
                        worktree: run.worktree,
                    });
                }
            }
            FromDaemon::Refused { reason } => {
                self.switch_to_new = false;
                self.message = Some(reason.clone());
            }
            _ => {}
        }
        effect
    }

    /// The new task form for the shown workspace's repository.
    pub fn new_task(
        &mut self,
        shown: Option<&WorkspaceInfo>,
        default_agent: Option<&str>,
    ) -> Effect {
        let mut effect = Effect::default();
        match shown {
            Some(shown) if shown.worktree.is_some() => {
                effect.dialog = Some(Dialog::Task(Box::new(TaskForm::new(
                    shown.workspace,
                    default_agent,
                ))));
            }
            _ => self.message = Some("not in a Git repository".to_owned()),
        }
        effect
    }

    /// The new loop form for the shown worktree.
    pub fn new_loop(
        &mut self,
        shown: Option<&WorkspaceInfo>,
        default_agent: Option<&str>,
    ) -> Effect {
        let mut effect = Effect::default();
        match shown.and_then(|shown| shown.worktree.as_ref()) {
            Some(worktree) => {
                effect.dialog = Some(Dialog::Form {
                    title: "new loop".to_owned(),
                    fields: vec![
                        (
                            "agent".to_owned(),
                            Field::filled(default_agent.unwrap_or("")),
                        ),
                        ("cap".to_owned(), Field::new()),
                        ("checks".to_owned(), Field::new()),
                        ("prompt".to_owned(), Field::new()),
                    ],
                    at: 3,
                    purpose: Purpose::NewLoop {
                        worktree: worktree.worktree,
                    },
                });
            }
            None => self.message = Some("not in a Git worktree".to_owned()),
        }
        effect
    }

    /// Does what a key in the inbox asks of an item on `machine`. What can
    /// be done without a look at the machine leaves the view as it is.
    pub fn inbox(&mut self, machine: &Option<String>, key: InboxKey) -> Effect {
        let mut effect = Effect::default();
        match key {
            InboxKey::Stay => return effect,
            InboxKey::Close => {
                effect.close = true;
                return effect;
            }
            InboxKey::Unread(item) => return self.aside(machine, ToDaemon::MarkUnread { item }),
            InboxKey::Dismiss(item) => return self.aside(machine, ToDaemon::Dismiss { item }),
            InboxKey::Continue(id) => {
                return self.aside(machine, ToDaemon::ContinueLoop { id, answer: None });
            }
            InboxKey::Jump(pane) => {
                effect.close = true;
                effect
                    .requests
                    .push(crate::lists::jump(pane, self.overview_on(machine)));
            }
            InboxKey::Review(worktree) => {
                effect.close = true;
                effect.requests.push(ToDaemon::OpenReview {
                    worktree: Some(worktree),
                });
            }
            InboxKey::Landing(worktree) => effect.landing = Some(worktree),
            InboxKey::CleanUp(worktree) => {
                effect.close = true;
                effect.requests.push(ToDaemon::PlanRemoval { worktree });
            }
            InboxKey::Answer(id) => {
                effect.dialog = Some(Dialog::Prompt {
                    title: format!("answer for loop {id}"),
                    text: Field::new(),
                    purpose: Purpose::LoopAnswer { id },
                });
            }
        }
        let effect = self.at(machine.clone(), effect);
        Effect {
            close: effect.close || effect.view.is_some() || effect.dialog.is_some(),
            ..effect
        }
    }

    /// Takes a form's values.
    pub fn submitted(&mut self, purpose: Purpose, values: Vec<String>) -> Effect {
        let mut effect = Effect::default();
        let field = |at: usize| values.get(at).cloned().unwrap_or_default();
        if let Purpose::PullRequest { worktree } = purpose {
            let fix = match (field(2).is_empty(), cap(&field(3))) {
                (true, _) => Ok(None),
                (false, Some(cap)) => Ok(Some(Fix {
                    agent: field(2),
                    cap,
                })),
                (false, None) => Err(CAP),
            };
            match fix {
                Ok(fix) => effect.requests.push(ToDaemon::OpenPullRequest {
                    worktree,
                    title: field(0),
                    body: field(1),
                    fix,
                }),
                Err(why) => self.message = Some(why.to_owned()),
            }
        }
        if let Purpose::FixUntilReady { worktree } = purpose {
            match cap(&field(1)) {
                Some(cap) => {
                    effect.requests.push(ToDaemon::FixUntilReady {
                        worktree,
                        fix: Fix {
                            agent: field(0),
                            cap,
                        },
                    });
                    effect.landing = Some(worktree);
                }
                None => self.message = Some(CAP.to_owned()),
            }
        }
        if let Purpose::Reviewer { worktree } = purpose {
            effect.requests.push(ToDaemon::StartReviewer {
                worktree,
                agent: field(0),
                line: field(1),
            });
        }
        if let Purpose::NewTask { workspace, item } = &purpose {
            let named: Vec<String> = field(2).split(',').map(str::to_owned).collect();
            let count = field(3).parse().unwrap_or(1);
            let agents = twyx_core::task::per_worktree(&named, count, None);
            self.message = Some(format!(
                "starting {} task worktree{}",
                agents.len(),
                if agents.len() == 1 { "" } else { "s" }
            ));
            effect.requests.push(ToDaemon::NewTask {
                workspace: *workspace,
                name: field(0),
                start: Some(field(1)).filter(|start| !start.is_empty() && item.is_none()),
                agents,
                prompt: Some(field(4)).filter(|prompt| !prompt.is_empty()),
                looping: None,
                item: item.clone(),
            });
        }
        if let Purpose::NewLoop { worktree } = purpose {
            match cap(&field(1)) {
                Some(cap) => {
                    effect.requests.push(ToDaemon::StartLoop {
                        worktree,
                        agent: field(0),
                        prompt: field(3),
                        spec: crate::client::LoopSpec {
                            cap,
                            checks: field(2)
                                .split(',')
                                .map(str::trim)
                                .filter(|name| !name.is_empty())
                                .map(str::to_owned)
                                .collect(),
                        },
                    });
                }
                None => self.message = Some(CAP.to_owned()),
            }
        }
        effect
    }

    /// A trust prompt's keys: `y` only when the dialog shows every line.
    fn trust_keys(&self, lines: &[String], word: &str) -> Vec<(char, String)> {
        if self.fits.is_none_or(|fits| fits(lines)) {
            vec![('y', word.to_owned())]
        } else {
            Vec::new()
        }
    }

    /// A trust prompt's lines, or where to read them in full when the dialog
    /// cannot show them all.
    fn shown_lines(&self, lines: Vec<String>, shell: &str) -> Vec<String> {
        if self.fits.is_none_or(|fits| fits(&lines)) {
            return lines;
        }
        let mut short: Vec<String> = lines.into_iter().take(2).collect();
        short.push(format!(
            "The file is too long to show here. Run {shell} in a shell to read all of it and trust it."
        ));
        short
    }

    /// Does what a key in the checks list of `worktree` asks.
    pub fn check(&mut self, worktree: u64, key: CheckKey) -> Effect {
        let mut effect = Effect::default();
        let run = |name: &str| {
            self.checks
                .as_ref()
                .filter(|info| info.worktree == worktree)
                .and_then(|info| info.checks.iter().find(|entry| entry.check.name == name))
                .and_then(|entry| entry.run.as_ref())
        };
        match key {
            CheckKey::Stay => {}
            CheckKey::Close => effect.close = true,
            CheckKey::Run(name) => effect.requests.push(ToDaemon::RunCheck { worktree, name }),
            CheckKey::Cancel(name) => {
                effect
                    .requests
                    .push(ToDaemon::CancelCheck { worktree, name });
            }
            CheckKey::Show(name) => match run(&name).and_then(|run| run.pane) {
                Some(pane) => {
                    effect.close = true;
                    effect.requests.push(ToDaemon::ShowPane { pane });
                }
                None => self.message = Some(format!("check {name} has no output to show")),
            },
            CheckKey::Trust => match self
                .checks
                .as_ref()
                .and_then(|checks| self.trust_checks(checks))
            {
                Some(prompt) => effect.dialog = Some(prompt),
                None => self.message = Some("no untrusted repository checks".to_owned()),
            },
        }
        effect
    }

    /// Opens the landing view of a worktree: what to ask the daemon.
    pub fn open_landing(&mut self, worktree: u64) -> ToDaemon {
        self.landing_for = Some(worktree);
        self.landing = self.landing.take().filter(|info| info.worktree == worktree);
        ToDaemon::Landing {
            worktree,
            read: true,
        }
    }

    /// The landing of `worktree`, once the daemon sent it.
    pub fn landing_of(&self, worktree: u64) -> Option<&LandingInfo> {
        self.landing
            .as_ref()
            .filter(|info| info.worktree == worktree)
    }

    /// The agent panes of a worktree's workspace: each pane and its kind.
    fn agents_of(&self, worktree: u64) -> Vec<(u64, String)> {
        self.overview
            .iter()
            .flat_map(|overview| &overview.workspaces)
            .filter(|summary| summary.worktree == Some(worktree))
            .flat_map(|summary| &summary.panes)
            .filter_map(|pane| Some((pane.pane, pane.agent.clone()?)))
            .take(9)
            .collect()
    }

    /// Does what a key in the landing view of `worktree` asks.
    pub fn land(&mut self, worktree: u64, key: LandingKey, default_agent: Option<&str>) -> Effect {
        let mut effect = Effect::default();
        let Some(info) = self.landing_of(worktree).cloned() else {
            effect.close = key == LandingKey::Close;
            return effect;
        };
        let agents = self.agents_of(worktree);
        match key {
            LandingKey::Stay => {}
            LandingKey::Close => {
                self.landing_for = None;
                effect.close = true;
            }
            LandingKey::Merge => match landing::merge(&info) {
                Ok(dialog) => effect.dialog = Some(dialog),
                Err(why) => self.message = Some(why),
            },
            LandingKey::Watch => effect.requests.push(ToDaemon::WatchPull {
                worktree,
                watch: !info.watching,
            }),
            LandingKey::Fix => match (&info.failure, agents.as_slice()) {
                (None, _) => self.message = Some("nothing failed here".to_owned()),
                (Some(_), []) => {
                    self.message = Some("no agent runs in this worktree's workspace".to_owned());
                }
                (Some(text), [(pane, _)]) => effect.requests.push(ToDaemon::SendText {
                    pane: *pane,
                    text: text.clone(),
                }),
                (Some(text), agents) => {
                    effect.dialog = Some(landing::send("send the failure to", &[], text, agents));
                }
            },
            LandingKey::Comments | LandingKey::Thread(_) => {
                let chosen: Vec<String> = info
                    .threads
                    .iter()
                    .enumerate()
                    .filter(|(at, thread)| match key {
                        LandingKey::Thread(chosen) => *at == chosen,
                        _ => thread.open,
                    })
                    .map(|(_, thread)| twyx_core::landing::thread_text(thread))
                    .collect();
                let text = chosen.join("\n\n");
                let lines: Vec<String> = text.lines().map(str::to_owned).collect();
                if chosen.is_empty() {
                    self.message = Some("no open review comment".to_owned());
                } else if agents.is_empty() {
                    self.message = Some("no agent runs in this worktree's workspace".to_owned());
                } else {
                    let dialog = landing::send("send these comments to", &lines, &text, &agents);
                    // The agent gets nothing that the user could not read.
                    let whole = match &dialog {
                        Dialog::Confirm { lines, .. } => self.fits.is_none_or(|fits| fits(lines)),
                        _ => true,
                    };
                    if whole {
                        effect.dialog = Some(dialog);
                    } else {
                        self.message = Some(match key {
                            LandingKey::Thread(at) => format!(
                                "too long to show whole here: {}",
                                info.threads.get(at).map_or("", |thread| &thread.link)
                            ),
                            _ => "too long to show whole: choose one comment and press enter"
                                .to_owned(),
                        });
                    }
                }
            }
            LandingKey::UntilReady => {
                effect.dialog = Some(Dialog::Form {
                    title: "fix until ready".to_owned(),
                    fields: vec![
                        (
                            "agent".to_owned(),
                            Field::filled(default_agent.unwrap_or("")),
                        ),
                        ("cap".to_owned(), Field::new()),
                    ],
                    at: usize::from(default_agent.is_some()),
                    purpose: Purpose::FixUntilReady { worktree },
                });
            }
            LandingKey::Push => match (&info.merged, &info.push_base, &info.base) {
                (Some(_), Some((remote, ahead)), Some(base)) if *ahead > 0 => {
                    effect.dialog = Some(landing::push_base(worktree, base, remote, *ahead));
                }
                (Some(_), _, _) => self.message = Some("the base has nothing to push".to_owned()),
                (None, _, _) => {
                    effect.dialog = crate::review::Action::Push.dialog(worktree, None);
                }
            },
            LandingKey::OpenPull => {
                effect.dialog = crate::review::Action::PullRequest.dialog(worktree, None);
            }
            LandingKey::CleanUp => effect.requests.push(ToDaemon::PlanRemoval { worktree }),
        }
        effect
    }

    /// The prompt for a tab's new name, with its name now.
    pub fn rename_tab(shown: Option<&WorkspaceInfo>, tab: Option<u64>) -> Option<Dialog> {
        let tab = tab?;
        let name = shown?
            .tabs
            .iter()
            .find(|each| each.tab == tab)
            .map(|each| each.name.clone())
            .unwrap_or_default();
        Some(Dialog::Prompt {
            title: "rename tab".to_owned(),
            text: Field::filled(name),
            purpose: Purpose::RenameTab { tab },
        })
    }

    /// The prompt for a copy mode search, `up` toward older output or
    /// else down, of a daemon at client protocol `minor`. A daemon before
    /// [`crate::client::COPY_MINOR`] knows only the search up.
    pub fn copy_search(up: bool, minor: u16) -> Dialog {
        let down = !up && minor >= crate::client::COPY_MINOR;
        Dialog::Prompt {
            title: if up { "search up" } else { "search" }.to_owned(),
            text: Field::new(),
            purpose: Purpose::CopySearch { down },
        }
    }

    /// The trust prompt for a worktree's repository check file, when it
    /// needs one.
    pub fn trust_checks(&self, info: &ChecksInfo) -> Option<Dialog> {
        let file = info.file.as_ref().filter(|file| !file.trusted)?;
        let mut lines = vec![format!("{} in the worktree", file.path)];
        lines.push(format!("sha256 {}", file.hash));
        if let Some(error) = &file.error {
            lines.push(error.clone());
        }
        lines.extend(
            info.checks
                .iter()
                .filter(|entry| entry.repository)
                .map(|entry| format!("{} runs {}", entry.check.name, entry.check.command)),
        );
        lines.push(
            "Trust covers this file as it is now, not the scripts its commands run.".to_owned(),
        );
        Some(Dialog::Confirm {
            title: "trust the repository's checks".to_owned(),
            keys: self.trust_keys(&lines, "trust"),
            lines: self.shown_lines(lines, "twyx check trust"),
            purpose: Purpose::TrustChecks {
                worktree: info.worktree,
                hash: file.hash.clone(),
            },
        })
    }
}

const CAP: &str = "the cap is a number of steps, 1 or more";

fn cap(text: &str) -> Option<u32> {
    text.parse().ok().filter(|cap| *cap > 0)
}

/// A shipping step for the status bar: its command and how it went, with a
/// pull request's URL.
fn shipped(report: &crate::client::ShipReport) -> String {
    let last = report
        .output
        .lines()
        .rev()
        .find(|line| line.trim().starts_with("https://"))
        .or_else(|| {
            report
                .output
                .lines()
                .rev()
                .find(|line| !line.trim().is_empty())
        })
        .map(str::trim)
        .unwrap_or_default();
    match &report.result {
        None => format!("{} runs in its tab", report.command),
        Some(Ok(())) if last.is_empty() => format!("{}: done", report.command),
        Some(Ok(())) => format!("{}: {last}", report.command),
        Some(Err(error)) if report.command.is_empty() => error.clone(),
        Some(Err(error)) if last.is_empty() => format!("{}: {error}", report.command),
        Some(Err(error)) => format!("{}: {error}: {last}", report.command),
    }
}

/// The removal prompt: what the worktree would lose, and the keys.
fn removal(plan: &RemovalPlan) -> Dialog {
    let mut lines = vec![format!("{} at {}", plan.worktree.name, plan.worktree.path)];
    for (code, path) in plan.dirty.iter().take(8) {
        lines.push(format!("discards {code} {path}"));
    }
    if plan.dirty.len() > 8 {
        lines.push(format!("discards {} more changes", plan.dirty.len() - 8));
    }
    if let Some(landed) = &plan.landed {
        lines.push(format!("landed as {}", landed.how));
    }
    match plan.unpushed_total {
        0 => {}
        1 => lines.push("1 commit is on no remote".to_owned()),
        count => lines.push(format!("{count} commits are on no remote")),
    }
    let base = plan
        .base
        .as_deref()
        .map(|base| base.trim_start_matches("refs/heads/"))
        .unwrap_or("the base branch");
    for commit in &plan.unmerged {
        lines.push(format!(
            "not in {base}: {} {}",
            commit.oid.get(..12).unwrap_or(&commit.oid),
            commit.subject
        ));
    }
    for pane in &plan.panes {
        lines.push(format!("kills pane {} {}", pane.pane, pane.name));
    }
    if lines.len() == 1 {
        lines.push(
            "It has no changes, no unpushed or unmerged commits and no live panes.".to_owned(),
        );
    }
    let mut keys = vec![('y', "remove".to_owned())];
    if let Some(branch) = &plan.branch {
        let how = if plan.unmerged.is_empty() && plan.landed.is_none() {
            "-d"
        } else {
            "-D"
        };
        keys.push(('d', format!("remove and delete {branch} ({how})")));
    }
    Dialog::Confirm {
        title: "remove worktree".to_owned(),
        lines,
        keys,
        purpose: Purpose::RemoveWorktree { plan: plan.plan },
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::client::{GitState, PaneRef, ProjectInfo, WorkspaceSummary, WorktreeInfo};

    fn workspaces() -> Workspaces {
        let worktree = |id: u64, name: &str, workspace: Option<u64>| WorktreeInfo {
            worktree: id,
            project: 1,
            name: name.to_owned(),
            path: format!("/src/{name}"),
            branch: Some(name.to_owned()),
            git: Some(GitState {
                branch: Some(name.to_owned()),
                upstream: None,
                ahead: 0,
                behind: 0,
                changed: 0,
            }),
            error: None,
            workspace,
            landing: None,
            port: None,
        };
        let summary = |id: u64, worktree: Option<u64>, project: Option<u64>| WorkspaceSummary {
            workspace: id,
            name: format!("w{id}"),
            directory: String::new(),
            project,
            worktree,
            tabs: 1,
            panes: vec![PaneRef {
                pane: id,
                tab: id,
                leaf: LeafId(id),
                mark: None,
                agent: None,
                looped: None,
                name: String::new(),
            }],
            clients: 0,
        };
        let mut workspaces = Workspaces {
            overview: Some(Overview {
                projects: vec![ProjectInfo {
                    project: 1,
                    name: "app".to_owned(),
                    path: "/src/app/.git".to_owned(),
                    git: true,
                    worktrees: vec![worktree(10, "main", Some(2)), worktree(11, "fix", None)],
                }],
                workspaces: vec![summary(1, None, None), summary(2, Some(10), Some(1))],
            }),
            ..Workspaces::default()
        };
        workspaces.refresh(None, None, &HashMap::new());
        workspaces
    }

    #[test]
    fn the_cursor_opens_worktrees_workspaces_and_panes() {
        let mut workspaces = workspaces();
        // spaces, app, main, its pane, fix, default, its pane
        assert_eq!(workspaces.rows.len(), 7);
        assert_eq!(
            workspaces.open(2).requests,
            [ToDaemon::SwitchWorkspace { workspace: 2 }]
        );
        assert_eq!(
            workspaces.open(4).requests,
            [ToDaemon::Open {
                path: "/src/fix".to_owned(),
                switch: true
            }]
        );
        assert_eq!(
            workspaces.open(6).requests,
            [ToDaemon::FocusLeaf { leaf: LeafId(1) }]
        );
        workspaces.cursor = 5;
        let effect = workspaces.command(Command::SidebarDown, true, None);
        assert_eq!(workspaces.cursor, 6);
        assert!(effect.requests.is_empty());
        workspaces.command(Command::SidebarDown, true, None);
        assert_eq!(workspaces.cursor, 6, "the cursor stops at the last row");
        workspaces.cursor = 1;
        workspaces.command(Command::SidebarUp, true, None);
        assert_eq!(workspaces.cursor, 1, "the cursor never stands on a heading");
    }

    #[test]
    fn next_and_previous_workspace_take_the_cursor_along() {
        let mut workspaces = workspaces();
        workspaces.cursor = 4;
        let shown = WorkspaceInfo {
            workspace: 2,
            name: String::new(),
            directory: String::new(),
            worktree: None,
            tabs: Vec::new(),
        };
        let effect = workspaces.command(Command::NextWorkspace, true, Some(&shown));
        assert_eq!(
            effect.requests,
            vec![ToDaemon::SwitchWorkspace { workspace: 1 }]
        );
        assert_eq!(workspaces.cursor, 5);
        let shown = WorkspaceInfo {
            workspace: 1,
            ..shown
        };
        workspaces.command(Command::PreviousWorkspace, true, Some(&shown));
        assert_eq!(
            workspaces.cursor, 2,
            "the worktree's row, not its project's"
        );
    }

    #[test]
    fn rename_tab_fills_in_the_name_that_typing_replaces() {
        use twyx_core::keys::{Chord, Key};

        use crate::client::TabInfo;
        use crate::dialog::Answer;
        let shown = WorkspaceInfo {
            workspace: 1,
            name: String::new(),
            directory: String::new(),
            worktree: None,
            tabs: vec![TabInfo {
                tab: 7,
                name: "build logs".to_owned(),
                layout: twyx_core::layout::Layout::default(),
                focus: None,
                lease: None,
                cols: 80,
                rows: 24,
            }],
        };
        let rename = || Workspaces::rename_tab(Some(&shown), Some(7)).unwrap();
        let typed = |dialog: &mut Dialog, text: &str| {
            for ch in text.chars() {
                dialog.key(Chord::plain(Key::Char(ch)));
            }
        };
        let enter = |dialog: &mut Dialog| dialog.key(Chord::plain(Key::Enter));
        let named = |text: &str| Answer::Prompted {
            purpose: Purpose::RenameTab { tab: 7 },
            text: text.to_owned(),
        };

        let mut dialog = rename();
        typed(&mut dialog, "tests");
        assert_eq!(
            enter(&mut dialog),
            named("tests"),
            "typing replaces the name"
        );

        let mut dialog = rename();
        dialog.key(Chord::ctrl(Key::Char('w')));
        typed(&mut dialog, "tests");
        assert_eq!(enter(&mut dialog), named("build tests"));

        let mut dialog = rename();
        dialog.key(Chord::plain(Key::Home));
        typed(&mut dialog, "old ");
        assert_eq!(enter(&mut dialog), named("old build logs"));

        let mut dialog = rename();
        dialog.key(Chord::plain(Key::Left));
        dialog.key(Chord::ctrl(Key::Char('u')));
        assert_eq!(
            enter(&mut dialog),
            named("s"),
            "ctrl-u deletes to the start"
        );

        let mut dialog = rename();
        dialog.key(Chord::plain(Key::Backspace));
        assert_eq!(
            enter(&mut dialog),
            named(""),
            "backspace clears the name, which gives the tab its pane's title"
        );
    }

    #[test]
    fn the_digits_go_to_a_workspace_in_sidebar_order() {
        let mut workspaces = workspaces();
        // The sidebar shows app's main worktree, workspace 2, first, then
        // the default workspace, 1.
        let effect = workspaces.command(Command::GoToWorkspace(1), true, None);
        assert_eq!(
            effect.requests,
            vec![ToDaemon::SwitchWorkspace { workspace: 2 }]
        );
        assert!(effect.leave);
        assert_eq!(workspaces.cursor, 2);
        let effect = workspaces.command(Command::GoToWorkspace(2), true, None);
        assert_eq!(
            effect.requests,
            vec![ToDaemon::SwitchWorkspace { workspace: 1 }]
        );
        let effect = workspaces.command(Command::GoToWorkspace(3), true, None);
        assert_eq!(effect.requests, []);
        assert_eq!(workspaces.message.as_deref(), Some("no workspace 3"));
    }

    #[test]
    fn last_workspace_goes_back_to_the_one_shown_before() {
        use crate::client::TabInfo;
        use twyx_core::layout::{Axis, Layout, Leaf};
        use twyx_core::pane::PaneId;
        let mut workspaces = workspaces();
        let effect = workspaces.command(Command::LastWorkspace, false, None);
        assert_eq!(effect.requests, []);
        assert_eq!(
            workspaces.message.as_deref(),
            Some("no workspace to go back to")
        );
        let shown = |workspace: u64| {
            let mut layout = Layout::default();
            layout.split(
                None,
                Leaf::pane(LeafId(workspace), PaneId::from_raw(workspace)),
                Axis::Row,
            );
            WorkspaceInfo {
                workspace,
                name: String::new(),
                directory: String::new(),
                worktree: None,
                tabs: vec![TabInfo {
                    tab: workspace,
                    name: String::new(),
                    layout,
                    focus: None,
                    lease: None,
                    cols: 80,
                    rows: 24,
                }],
            }
        };
        let (one, two) = (shown(1), shown(2));
        workspaces.refresh(Some(&one), Some(LeafId(1)), &HashMap::new());
        workspaces.refresh(Some(&two), Some(LeafId(2)), &HashMap::new());
        let effect = workspaces.command(Command::LastWorkspace, false, Some(&two));
        assert_eq!(
            effect.requests,
            vec![ToDaemon::SwitchWorkspace { workspace: 1 }]
        );
        // The same history answers last-pane and last-tab: none here.
        let effect = workspaces.command(Command::LastPane, false, Some(&two));
        assert_eq!(effect.requests, []);
        assert_eq!(workspaces.message.as_deref(), Some("no pane to go back to"));
    }

    #[test]
    fn a_copy_search_goes_down_or_up_and_only_up_for_an_older_daemon() {
        use crate::holder::CopyAction;
        let search = |up: bool, minor: u16| {
            let Dialog::Prompt { purpose, .. } = Workspaces::copy_search(up, minor) else {
                panic!("no prompt");
            };
            workspaces().prompted(purpose, " text ".to_owned()).requests
        };
        assert_eq!(
            search(false, crate::client::MINOR),
            [ToDaemon::Copy(CopyAction::SearchDown(" text ".to_owned()))]
        );
        assert_eq!(
            search(true, crate::client::MINOR),
            [ToDaemon::Copy(CopyAction::Search(" text ".to_owned()))]
        );
        assert_eq!(
            search(false, 19),
            [ToDaemon::Copy(CopyAction::Search(" text ".to_owned()))]
        );
    }

    #[test]
    fn a_new_worktree_asks_for_a_branch_then_shows_it() {
        let mut workspaces = workspaces();
        workspaces.cursor = 4;
        let effect = workspaces.command(Command::NewWorktree, true, None);
        let Some(Dialog::Prompt { purpose, .. }) = effect.dialog else {
            panic!("no prompt");
        };
        let effect = workspaces.prompted(purpose, "topic".to_owned());
        assert_eq!(
            effect.requests,
            vec![ToDaemon::NewWorktree {
                project: 1,
                branch: "topic".to_owned(),
                start: None
            }]
        );
        let info = workspaces.overview.as_ref().unwrap().projects[0].worktrees[1].clone();
        let effect = workspaces.answer(&FromDaemon::WorktreeAdded {
            worktree: info,
            workspace: 9,
            setup: Default::default(),
        });
        assert_eq!(
            effect.requests,
            vec![ToDaemon::SwitchWorkspace { workspace: 9 }]
        );
        // A plain directory's workspace has no worktree to make.
        workspaces.cursor = 5;
        let effect = workspaces.command(Command::NewWorktree, true, None);
        assert!(effect.dialog.is_none());
    }

    #[test]
    fn open_project_asks_for_a_path_from_home_and_opens_it() {
        let mut workspaces = workspaces();
        let effect = workspaces.command(Command::OpenProject, false, None);
        let Some(Dialog::Prompt { text, purpose, .. }) = effect.dialog else {
            panic!("no prompt");
        };
        assert_eq!(text.as_str(), "~/");
        assert!(!text.selected(), "the path goes on from home");
        let effect = workspaces.prompted(purpose, "~/code/app/".to_owned());
        assert_eq!(
            effect.requests,
            vec![ToDaemon::Open {
                path: "~/code/app/".to_owned(),
                switch: true,
            }]
        );
    }

    #[test]
    fn removal_asks_with_the_plan_and_deletes_the_branch_only_on_d() {
        let mut workspaces = workspaces();
        workspaces.cursor = 4;
        let effect = workspaces.command(Command::RemoveWorktree, true, None);
        assert_eq!(
            effect.requests,
            vec![ToDaemon::PlanRemoval { worktree: 11 }]
        );
        let plan = RemovalPlan {
            plan: 4,
            worktree: workspaces.overview.as_ref().unwrap().projects[0].worktrees[1].clone(),
            dirty: Vec::new(),
            unpushed: Vec::new(),
            unpushed_total: 0,
            unmerged: Vec::new(),
            base: None,
            landed: None,
            branch: Some("fix".to_owned()),
            panes: Vec::new(),
        };
        let effect = workspaces.answer(&FromDaemon::RemovalPlan(plan));
        let Some(Dialog::Confirm { keys, purpose, .. }) = effect.dialog else {
            panic!("no confirmation");
        };
        assert_eq!(keys.len(), 2);
        assert_eq!(
            workspaces.confirmed(purpose.clone(), 'y').requests,
            vec![ToDaemon::RemoveWorktree {
                plan: 4,
                delete_branch: false
            }]
        );
        assert_eq!(
            workspaces.confirmed(purpose, 'd').requests,
            vec![ToDaemon::RemoveWorktree {
                plan: 4,
                delete_branch: true
            }]
        );
    }

    #[test]
    fn a_finished_review_in_the_inbox_closes_the_inbox_over_it() {
        let effect = workspaces().inbox(&None, InboxKey::Review(1));
        assert!(effect.close);
        assert_eq!(
            effect.requests,
            vec![ToDaemon::OpenReview { worktree: Some(1) }]
        );
    }

    #[test]
    fn closing_a_busy_pane_asks_and_only_y_closes_it() {
        use crate::client::Closing;
        use twyx_core::keys::{Chord, Key};
        let mut workspaces = Workspaces::default();
        let what = Closing::Leaf(LeafId(4));
        let effect = workspaces.answer(&FromDaemon::ConfirmClose {
            what,
            programs: vec!["nvim".to_owned()],
        });
        let mut dialog = effect.dialog.expect("a question");
        let Dialog::Confirm { title, lines, .. } = &dialog else {
            panic!("a confirmation")
        };
        assert_eq!(title, "close pane");
        assert_eq!(lines, &["Close the pane running nvim?".to_owned()]);
        let answer = |dialog: &mut Dialog, ch: char| dialog.key(Chord::plain(Key::Char(ch)));
        // `n` keeps it, and so does esc.
        let crate::dialog::Answer::Confirmed { purpose, key } = answer(&mut dialog, 'n') else {
            panic!("n answers")
        };
        assert_eq!(workspaces.confirmed(purpose, key).requests, []);
        assert_eq!(
            dialog.key(Chord::plain(Key::Escape)),
            crate::dialog::Answer::Close
        );
        let crate::dialog::Answer::Confirmed { purpose, key } = answer(&mut dialog, 'y') else {
            panic!("y answers")
        };
        assert_eq!(
            workspaces.confirmed(purpose, key).requests,
            [ToDaemon::Close { what, ask: false }]
        );
        // A tab names every program its panes run.
        let effect = workspaces.answer(&FromDaemon::ConfirmClose {
            what: Closing::Tab(3),
            programs: vec!["nvim".to_owned(), "cargo".to_owned(), "claude".to_owned()],
        });
        let Some(Dialog::Confirm { title, lines, .. }) = effect.dialog else {
            panic!("a confirmation")
        };
        assert_eq!(title, "close tab");
        assert_eq!(
            lines,
            ["Close the tab running nvim, cargo and claude?".to_owned()]
        );
    }
}
