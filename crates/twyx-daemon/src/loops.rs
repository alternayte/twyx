//! Loops: an agent run as a series of steps, each a fresh agent session in
//! the loop's pane, until a step reports `done` or the loop reaches its
//! step cap.
//!
//! A step ends at the agent's trusted turn end (its integration's word or a
//! prompt mark) or, for a headless step, at its process's exit; the daemon
//! then acts on the last report the step made. Before it acts on
//! `continue`, `approve` or `done`, the loop's gate checks pass on the
//! worktree's source key: a pass recorded for that key counts, else the
//! check runs. Only one step runs in a worktree at a time; a step that
//! wants a busy worktree waits, queued.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use twyx_core::check::Outcome;
use twyx_core::inbox::Reason;
use twyx_core::loops::{self, Report, State, Target};
use twyx_core::pane::PaneId;
use twyx_core::tuning;
use twyx_protocol::client::{
    Fix, FromDaemon, Launch, LoopInfo, LoopItem, LoopSpec, PaneState, StepInfo,
};
use twyx_protocol::holder::ToHolder;

use crate::agents::now_ms;
use crate::daemon::{Daemon, Pane};
use crate::landing::{Goal, Verdict};
use crate::ship::After;
use crate::worktrees::Done;

/// One loop, as the database keeps it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Loop {
    pub agent: String,
    pub prompt: String,
    pub cap: u32,
    pub granted: u32,
    pub steps: u32,
    pub checks: Vec<String>,
    pub headless: bool,
    pub state: State,
    /// The worktree the steps run in now.
    pub worktree: u64,
    pub pane: Option<PaneId>,
    /// The running step's last report.
    pub report: Option<Report>,
    /// The report the gate checks hold back.
    pub held: Option<Report>,
    /// The text the running step got, without its footer.
    pub text: String,
    /// The text the next step gets instead of the loop's prompt.
    pub next: Option<String>,
    /// The answer the next step's prompt starts with.
    pub answer: Option<String>,
    /// Where the next step runs, after an approval.
    pub target: Option<u64>,
    /// The question, the check result, or why the loop stopped.
    pub detail: Option<String>,
    /// The running step's row and record.
    pub step: Option<(u64, StepInfo)>,
    /// End the loop once the running step ends.
    pub stopping: bool,
    /// The launch that replaces the pane once its process exits.
    pub restarting: Option<StepLaunch>,
    pub gate: Option<Gate>,
    /// When the loop joined its worktree's queue.
    pub queued_ms: u64,
    /// The loop fixes its worktree's branch until it is ready to land.
    #[serde(default)]
    pub ready: bool,
    /// The commit a finished step has yet to push.
    #[serde(default)]
    pub push: Option<String>,
}

/// What a step of a loop that fixes a branch left to push.
#[derive(Debug)]
pub(crate) enum Commits {
    New { argv: Vec<String>, head: String },
    None { dirty: usize },
}

/// The prompt of such a loop. A step gets the failure itself.
const READY: &str =
    "Get this branch ready to land: fix what fails, and commit everything that belongs to it.";

/// What a step's pane runs.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct StepLaunch {
    launch: Launch,
    /// The prompt to paste at the agent's first prompt, for a kind that
    /// takes none at start.
    paste: Option<String>,
}

/// The gate checks of one report.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(crate) struct Gate {
    started_ms: u64,
    key: Option<String>,
    /// The checks this gate started.
    ran: BTreeSet<String>,
}

/// Why a step ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Ending {
    /// The agent's turn ended at its prompt.
    Turn,
    /// The pane's process exited.
    Exited,
}

impl Loop {
    fn new(agent: String, prompt: String, spec: LoopSpec, headless: bool, worktree: u64) -> Self {
        Self {
            agent,
            prompt: prompt.clone(),
            cap: spec.cap,
            granted: spec.cap,
            steps: 0,
            checks: spec.checks,
            headless,
            state: State::Running,
            worktree,
            pane: None,
            report: None,
            held: None,
            text: prompt,
            next: None,
            answer: None,
            target: None,
            detail: None,
            step: None,
            stopping: false,
            restarting: None,
            gate: None,
            queued_ms: 0,
            ready: false,
            push: None,
        }
    }
}

impl Daemon {
    /// The loop whose step runs in `pane`.
    pub(crate) fn loop_of(&self, pane: PaneId) -> Option<u64> {
        self.loops
            .iter()
            .find(|(_, entry)| entry.pane == Some(pane))
            .map(|(id, _)| *id)
    }

    /// Whether `pane` belongs to a loop that has not ended: the loop, not
    /// the inbox, acts on its turns and its exit, and its inbox item keeps
    /// the loop's word.
    pub(crate) fn steps_in(&self, pane: PaneId) -> bool {
        self.loop_of(pane)
            .and_then(|id| self.loops.get(&id))
            .is_some_and(|entry| !entry.state.ended())
    }

    /// The inbox's view of the loop that `pane` runs, if it is the loop's
    /// current pane.
    pub(crate) fn loop_item(&self, pane: PaneId) -> Option<LoopItem> {
        let id = self.loop_of(pane)?;
        let entry = self.loops.get(&id)?;
        let alive = self
            .panes
            .get(&pane)
            .is_some_and(|pane| pane.state == PaneState::Running && pane.agent.session.is_some());
        Some(LoopItem {
            id,
            state: entry.state,
            detail: entry.detail.clone().unwrap_or_default(),
            answers: entry.headless || !alive,
        })
    }

    /// Steps started and granted, for the sidebar.
    pub(crate) fn loop_count(&self, pane: PaneId) -> Option<(u32, u32)> {
        let entry = self.loops.get(&self.loop_of(pane)?)?;
        (!entry.state.ended()).then_some((entry.steps, entry.granted))
    }

    pub(crate) fn loop_info(&self, id: u64) -> Option<LoopInfo> {
        let entry = self.loops.get(&id)?;
        Some(LoopInfo {
            id,
            agent: entry.agent.clone(),
            prompt: entry.prompt.clone(),
            cap: entry.cap,
            steps: entry.steps,
            granted: entry.granted,
            checks: entry.checks.clone(),
            state: entry.state,
            headless: entry.headless,
            worktree: self.worktree_path(entry.worktree),
            pane: entry.pane.map(PaneId::raw),
            detail: entry.detail.clone(),
            last: entry
                .step
                .as_ref()
                .map(|(_, step)| step.clone())
                .or_else(|| {
                    self.store
                        .steps(id)
                        .ok()
                        .and_then(|steps| steps.into_iter().last())
                }),
        })
    }

    fn worktree_path(&self, worktree: u64) -> String {
        self.worktrees
            .get(&worktree)
            .map(|entry| entry.path.clone())
            .unwrap_or_default()
    }

    fn worktree_name(&self, worktree: u64) -> String {
        self.worktrees
            .get(&worktree)
            .map(|entry| entry.admin.clone())
            .unwrap_or_else(|| format!("worktree {worktree}"))
    }

    pub(crate) fn list_loops(&self, client: u64) {
        let mut loops: Vec<LoopInfo> = self
            .loops
            .keys()
            .rev()
            .filter_map(|id| self.loop_info(*id))
            .collect();
        loops.sort_by_key(|info| std::cmp::Reverse(info.id));
        self.reply(client, FromDaemon::Loops(loops));
    }

    pub(crate) fn loop_steps(&self, client: u64, id: u64) {
        let Some(info) = self.loop_info(id) else {
            self.refuse(client, format!("no loop {id}"));
            return;
        };
        let mut steps = self.store.steps(id).unwrap_or_default();
        if let Some((_, running)) = self.loops.get(&id).and_then(|entry| entry.step.as_ref())
            && let Some(last) = steps.iter_mut().find(|step| step.number == running.number)
        {
            *last = running.clone();
        }
        self.reply(client, FromDaemon::LoopSteps { info, steps });
    }

    /// Whether the kind's steps run headless, or why it cannot run a loop.
    fn loop_mode(&self, kind: &str) -> Result<(bool, Option<String>), String> {
        let Some(found) = self.agents.get(kind) else {
            let kinds: Vec<&str> = self.agents.names().collect();
            return Err(format!(
                "{kind:?} is not an agent kind; the kinds are {}",
                kinds.join(", ")
            ));
        };
        let turns = twyx_core::integration::Locations::from_env()
            .is_ok_and(|at| twyx_core::integration::reports_turns(&self.agents, kind, &at));
        if turns {
            return Ok((false, None));
        }
        let headless = found.headless_with_prompt("").is_some();
        let fix = match found.integration {
            Some(_) => format!("`twyx integration install {kind}`"),
            None => format!("an integration for {kind}"),
        };
        if headless {
            return Ok((
                true,
                Some(format!(
                    "{kind} runs headless: it does not report its state; {fix} makes it interactive"
                )),
            ));
        }
        let kinds: Vec<&str> = self
            .agents
            .names()
            .filter(|name| {
                *name != kind
                    && (self
                        .agents
                        .get(name)
                        .is_some_and(|other| other.headless_with_prompt("").is_some())
                        || twyx_core::integration::Locations::from_env().is_ok_and(|at| {
                            twyx_core::integration::reports_turns(&self.agents, name, &at)
                        }))
            })
            .collect();
        Err(format!(
            "{kind} gives no trusted turn end and has no headless form; {fix} or a headless argv in its rule file lets it run loops; loops run {}",
            kinds.join(", ")
        ))
    }

    /// Starts a loop in a new tab of `worktree`'s workspace.
    pub(crate) fn start_loop(
        &mut self,
        client: u64,
        worktree: u64,
        agent: String,
        prompt: String,
        spec: LoopSpec,
    ) {
        match self.new_loop(worktree, agent, prompt, spec) {
            Ok((id, pane, note)) => self.reply(
                client,
                FromDaemon::LoopStarted {
                    id,
                    pane: Some(pane.raw()),
                    note,
                },
            ),
            Err(reason) => self.refuse(client, reason),
        }
    }

    pub(crate) fn new_loop(
        &mut self,
        worktree: u64,
        agent: String,
        prompt: String,
        spec: LoopSpec,
    ) -> Result<(u64, PaneId, Option<String>), String> {
        self.reload_config();
        if !self.worktrees.contains_key(&worktree) {
            return Err(format!("no worktree {worktree}"));
        }
        if spec.cap == 0 {
            return Err("the cap is a number of steps, 1 or more".to_owned());
        }
        if prompt.trim().is_empty() {
            return Err("a loop needs a prompt".to_owned());
        }
        let (headless, note) = self.loop_mode(&agent)?;
        for name in &spec.checks {
            self.gate_check(worktree, name)?;
        }
        if let Some(other) = self.busy(worktree, None) {
            return Err(format!(
                "loop {other} runs a step in this worktree; twyx loop list shows it"
            ));
        }
        let entry = Loop::new(agent, prompt, spec, headless, worktree);
        let id = self
            .store
            .new_loop(&entry)
            .map_err(|error| format!("{error:#}"))?;
        self.loops.insert(id, entry);
        if let Err(reason) = self.launch_step(id) {
            self.loops.remove(&id);
            let _ = self.store.delete_loop(id);
            return Err(reason);
        }
        let pane = self
            .loops
            .get(&id)
            .and_then(|entry| entry.pane)
            .ok_or("the loop's pane did not start")?;
        Ok((id, pane, note))
    }

    /// Another loop whose step runs in `worktree`.
    fn busy(&self, worktree: u64, except: Option<u64>) -> Option<u64> {
        self.loops
            .iter()
            .find(|(id, entry)| {
                Some(**id) != except && entry.worktree == worktree && entry.state.busy()
            })
            .map(|(id, _)| *id)
    }

    /// Starts the next step, or queues it behind the step that runs in its
    /// worktree.
    fn advance(&mut self, id: u64) {
        let Some(entry) = self.loops.get(&id) else {
            return;
        };
        let target = entry.target.unwrap_or(entry.worktree);
        if let Some(other) = self.busy(target, Some(id)) {
            let name = self.worktree_name(target);
            let moved = target != entry.worktree;
            if let Some(entry) = self.loops.get_mut(&id) {
                entry.state = State::Queued;
                entry.queued_ms = now_ms();
                entry.detail = Some(if moved {
                    format!("approved, waiting for {name} (loop {other})")
                } else {
                    format!("waiting for {name} (loop {other})")
                });
            }
            self.loop_changed(id, true);
            return;
        }
        if let Err(reason) = self.launch_step(id) {
            self.block(id, reason);
        }
    }

    /// Starts a step: a fresh agent session in the loop's pane, or in a new
    /// pane in the worktree the step moves to.
    fn launch_step(&mut self, id: u64) -> Result<(), String> {
        let Some(entry) = self.loops.get(&id) else {
            return Err(format!("no loop {id}"));
        };
        let kind = self
            .agents
            .get(&entry.agent)
            .ok_or_else(|| format!("{:?} is not an agent kind", entry.agent))?;
        let worktree = entry.target.unwrap_or(entry.worktree);
        let path = self.worktree_path(worktree);
        if path.is_empty() {
            return Err(format!("no worktree {worktree}"));
        }
        let number = entry.steps + 1;
        let text = entry.next.clone().unwrap_or_else(|| entry.prompt.clone());
        let prompt = loops::prompt(&text, entry.answer.as_deref(), number, entry.granted);
        let step = if entry.headless {
            let argv = kind
                .headless_with_prompt(&prompt)
                .ok_or_else(|| format!("{} has no headless form", kind.name))?;
            StepLaunch {
                launch: Launch::Command(argv),
                paste: None,
            }
        } else {
            match kind.launch_with_prompt(&prompt) {
                Some(argv) => StepLaunch {
                    launch: Launch::Command(argv),
                    paste: None,
                },
                None => StepLaunch {
                    launch: Launch::Command(kind.command.clone()),
                    paste: Some(prompt.clone()),
                },
            }
        };
        let old = entry
            .pane
            .filter(|pane| entry.worktree == worktree && self.leaf_of(*pane).is_some());
        let running = old.is_some_and(|pane| {
            self.panes
                .get(&pane)
                .is_some_and(|entry| entry.state == PaneState::Running)
        });
        let moved_from = entry.pane.filter(|_| old.is_none());
        let record = StepInfo {
            number,
            worktree: path.clone(),
            prompt: prompt.clone(),
            report: None,
            ending: None,
            key: None,
            gates: Vec::new(),
            started_ms: now_ms(),
            ended_ms: None,
        };
        let row = self
            .store
            .new_step(id, &record)
            .map_err(|error| format!("{error:#}"))?;
        match old {
            // The agent still runs: its exit starts the step.
            Some(pane) if running => {
                if let Some(entry) = self.loops.get_mut(&id) {
                    entry.restarting = Some(step);
                }
                if let Some(link) = self.panes.get(&pane).and_then(|entry| entry.link.as_ref()) {
                    link.send(ToHolder::Kill);
                }
            }
            Some(pane) => {
                if let Some(entry) = self.loops.get_mut(&id) {
                    entry.pane = None;
                }
                let new = self.restart_step(pane, step);
                if let Some(entry) = self.loops.get_mut(&id) {
                    entry.pane = Some(new.unwrap_or(pane));
                }
                new.ok_or("the step's pane did not start")?;
            }
            None => {
                let workspace = self
                    .worktree_workspace(worktree)
                    .map_err(|error| format!("{error:#}"))?;
                let record = Pane {
                    agent: crate::agents::PaneAgent::default(),
                    link: None,
                    cols: 80,
                    rows: 24,
                    state: PaneState::Running,
                    screen: None,
                    launch: step.launch,
                    spawn_worktree: Some(worktree),
                    cwd: path,
                    last_cwd: None,
                    title: String::new(),
                    name: String::new(),
                    history: self.config.history,
                    workspace,
                    env: vec![("TWYX_LOOP".to_owned(), id.to_string())],
                };
                let pane = self.command_tab(workspace, &format!("loop {id}"), record)?;
                if let (Some(text), Some(entry)) = (step.paste, self.panes.get_mut(&pane)) {
                    entry.agent.prompt = Some((text, 0));
                }
                if let Some(entry) = self.loops.get_mut(&id) {
                    entry.pane = Some(pane);
                }
                // The step moved: the old pane goes, with its inbox item.
                if let Some(old) = moved_from {
                    self.dismiss_pane_items(old);
                    if let Some((tab, leaf)) = self.leaf_of(old) {
                        self.close_leaf(tab, leaf.id);
                    }
                }
            }
        }
        if let Some(entry) = self.loops.get_mut(&id) {
            entry.steps = number;
            entry.worktree = worktree;
            entry.target = None;
            entry.next = None;
            entry.answer = None;
            entry.report = None;
            entry.held = None;
            entry.gate = None;
            entry.detail = None;
            entry.text = text;
            entry.state = State::Running;
            entry.step = Some((row, record));
        }
        self.loop_changed(id, false);
        Ok(())
    }

    /// Replaces an ended step pane with the next step's launch.
    fn restart_step(&mut self, pane: PaneId, step: StepLaunch) -> Option<PaneId> {
        self.dismiss_pane_items(pane);
        let mut agent = crate::agents::PaneAgent::default();
        agent.prompt = step.paste.map(|text| (text, 0));
        self.restart(0, pane, step.launch, agent)
    }

    fn dismiss_pane_items(&mut self, pane: PaneId) {
        let items: Vec<u64> = self
            .inbox
            .iter()
            .filter(|(_, item)| item.about == crate::inbox::About::Pane(pane))
            .map(|(id, _)| *id)
            .collect();
        for item in items {
            self.dismiss(item);
        }
    }

    /// `twyx step done`: records the report for the step that runs in
    /// `pane`. The daemon acts on it when the step ends.
    pub(crate) fn report_step(&mut self, client: u64, pane: PaneId, report: Report) {
        let Some(id) = self.loop_of(pane) else {
            self.refuse(client, format!("pane {pane} runs no loop step"));
            return;
        };
        let Some(entry) = self.loops.get_mut(&id) else {
            return;
        };
        if !matches!(entry.state, State::Running | State::Blocked) || entry.restarting.is_some() {
            let state = entry.state.name();
            self.refuse(
                client,
                format!("loop {id} is {state}; it takes no report now"),
            );
            return;
        }
        if let Report::Approve {
            target: Some(target),
            ..
        } = &report
            && let Err(reason) = self.resolve(id, target)
        {
            self.refuse(client, reason);
            return;
        }
        let Some(entry) = self.loops.get_mut(&id) else {
            return;
        };
        entry.report = Some(report.clone());
        if let Some((_, step)) = &mut entry.step {
            step.report = Some(report);
        }
        self.save_loop(id);
    }

    /// The worktree an approved step runs in.
    fn resolve(&self, id: u64, target: &Target) -> Result<u64, String> {
        let entry = self.loops.get(&id).ok_or(format!("no loop {id}"))?;
        let project = self
            .worktrees
            .get(&entry.worktree)
            .map(|worktree| worktree.project)
            .ok_or("the loop's worktree is gone")?;
        let found = match target {
            Target::Main => self
                .main_path(project)
                .and_then(|path| self.worktree_at(&path.to_string_lossy())),
            Target::Path(path) => self.worktree_at(path),
        };
        found
            .filter(|worktree| {
                self.worktrees
                    .get(worktree)
                    .is_some_and(|entry| entry.project == project)
            })
            .ok_or_else(|| match target {
                Target::Main => "no main worktree for the loop's project".to_owned(),
                Target::Path(path) => format!("no worktree of the loop's project at {path}"),
            })
    }

    /// A trusted turn end in `pane`.
    pub(crate) fn loop_turn_ended(&mut self, pane: PaneId) {
        let Some(id) = self.loop_of(pane) else {
            return;
        };
        let Some(entry) = self.loops.get(&id) else {
            return;
        };
        if entry.headless || entry.restarting.is_some() {
            return;
        }
        // After a block, the agent goes on in the same session; its next
        // report moves the loop on.
        let blocked_reported = entry.state == State::Blocked && entry.report.is_some();
        if entry.state == State::Running || blocked_reported {
            self.step_ended(id, Ending::Turn);
        }
        self.dequeue_loops();
    }

    /// A turn end that only the screen shows, of an agent that said nothing
    /// itself. The kind reports its state in the versions twyx knows; an
    /// older one never will, so the loop asks the user instead of waiting
    /// for a word that does not come.
    pub(crate) fn loop_turn_unsure(&mut self, pane: PaneId, kind: &str) {
        let Some(id) = self.loop_of(pane) else {
            return;
        };
        let waits = self.loops.get(&id).is_some_and(|entry| {
            !entry.headless && entry.restarting.is_none() && entry.state == State::Running
        });
        let installed = twyx_core::integration::Locations::from_env()
            .is_ok_and(|at| twyx_core::integration::installed(&self.agents, kind, &at));
        if !waits || installed {
            return;
        }
        let why = format!(
            "{kind} does not report its state, so twyx cannot tell when a step ends; update {kind}, or run `twyx integration install {kind}`"
        );
        self.end_record(id, Some(why.clone()));
        self.block(id, why);
    }

    /// A loop pane's process exited.
    pub(crate) fn loop_exited(&mut self, pane: PaneId) {
        let Some(id) = self.loop_of(pane) else {
            return;
        };
        let Some(entry) = self.loops.get_mut(&id) else {
            return;
        };
        if let Some(step) = entry.restarting.take() {
            entry.pane = None;
            let new = self.restart_step(pane, step);
            match new {
                Some(new) => {
                    if let Some(entry) = self.loops.get_mut(&id) {
                        entry.pane = Some(new);
                    }
                    self.loop_changed(id, false);
                }
                None => {
                    if let Some(entry) = self.loops.get_mut(&id) {
                        entry.pane = Some(pane);
                    }
                    self.block(id, "the step's pane did not start".to_owned());
                }
            }
            return;
        }
        let blocked_reported = entry.state == State::Blocked && entry.report.is_some();
        if entry.state == State::Running || blocked_reported {
            self.step_ended(id, Ending::Exited);
        }
        self.dequeue_loops();
    }

    /// A loop pane's holder went without an exit status.
    pub(crate) fn loop_lost(&mut self, pane: PaneId) {
        let Some(id) = self.loop_of(pane) else {
            return;
        };
        let Some(entry) = self.loops.get_mut(&id) else {
            return;
        };
        entry.restarting = None;
        if !entry.state.ended() {
            self.end_record(id, Some("pane lost".to_owned()));
            self.block(id, "pane lost".to_owned());
        }
        self.dequeue_loops();
    }

    /// A loop pane was closed: the loop stops.
    pub(crate) fn loop_pane_gone(&mut self, pane: PaneId) {
        let Some(id) = self.loop_of(pane) else {
            return;
        };
        let Some(entry) = self.loops.get_mut(&id) else {
            return;
        };
        entry.pane = None;
        entry.restarting = None;
        if !entry.state.ended() {
            entry.state = State::Stopped;
            entry.detail = Some("its pane was closed".to_owned());
            self.end_record(id, Some("pane closed".to_owned()));
            self.loop_changed(id, false);
        }
        self.dequeue_loops();
    }

    /// The step ended: act on its report.
    fn step_ended(&mut self, id: u64, ending: Ending) {
        let Some(entry) = self.loops.get_mut(&id) else {
            return;
        };
        let report = entry.report.take();
        if entry.ready {
            // Without a pull request the landing itself runs the checks.
            let worktree = entry.worktree;
            let checks = if self.watches_pull(worktree) {
                self.landing_checks(worktree)
            } else {
                Ok(Vec::new())
            };
            match checks {
                Ok(checks) => {
                    if let Some(entry) = self.loops.get_mut(&id) {
                        entry.checks = checks;
                    }
                }
                Err(reason) => {
                    self.end_record(id, None);
                    self.block(id, reason);
                    return;
                }
            }
        }
        let Some(entry) = self.loops.get_mut(&id) else {
            return;
        };
        if entry.stopping {
            entry.stopping = false;
            entry.state = State::Stopped;
            entry.detail = Some("stopped".to_owned());
            self.end_record(id, None);
            self.loop_changed(id, false);
            return;
        }
        match report {
            None => {
                let why = match ending {
                    Ending::Turn => "stopped without a report",
                    Ending::Exited => "exited without a report",
                };
                self.end_record(id, Some(why.to_owned()));
                self.block(id, why.to_owned());
            }
            Some(Report::Blocked { question }) => {
                self.end_record(id, None);
                self.block(id, question);
            }
            Some(report) if report.gated() && !entry.checks.is_empty() => {
                entry.held = Some(report);
                entry.state = State::Gating;
                entry.gate = Some(Gate {
                    started_ms: now_ms(),
                    ..Gate::default()
                });
                self.loop_changed(id, false);
                self.take_gate_key(id);
            }
            Some(report) => {
                self.end_record(id, None);
                self.act(id, report);
            }
        }
    }

    /// Writes the end of the running step's record.
    fn end_record(&mut self, id: u64, ending: Option<String>) {
        let Some((row, step)) = self
            .loops
            .get_mut(&id)
            .and_then(|entry| entry.step.as_mut())
        else {
            return;
        };
        step.ending = ending;
        step.ended_ms = Some(now_ms());
        if let Err(error) = self.store.save_step(*row, step) {
            eprintln!("twyx daemon: {error:#}");
        }
    }

    fn act(&mut self, id: u64, report: Report) {
        let Some(entry) = self.loops.get_mut(&id) else {
            return;
        };
        if entry.ready && matches!(report, Report::Continue { .. } | Report::Done { .. }) {
            self.step_settled(id, Some(report));
            return;
        }
        match report {
            Report::Continue { next, .. } => {
                entry.next = next;
                self.next_step(id);
            }
            Report::Done { note } => {
                entry.state = State::Done;
                entry.detail = Some(match note {
                    Some(note) => format!("loop finished: {note}"),
                    None => "loop finished".to_owned(),
                });
                self.loop_changed(id, true);
            }
            Report::Approve {
                question,
                next,
                target,
            } => {
                let target = match target {
                    Some(target) => match self.resolve(id, &target) {
                        Ok(worktree) => Some(worktree),
                        Err(reason) => {
                            self.block(id, reason);
                            return;
                        }
                    },
                    None => None,
                };
                let Some(entry) = self.loops.get_mut(&id) else {
                    return;
                };
                entry.next = Some(next);
                entry.target = target;
                entry.state = State::AwaitingApproval;
                entry.detail = Some(question);
                self.loop_changed(id, true);
            }
            Report::Blocked { question } => self.block(id, question),
        }
    }

    /// Starts the next step unless the cap is reached.
    fn next_step(&mut self, id: u64) {
        let Some(entry) = self.loops.get_mut(&id) else {
            return;
        };
        if entry.steps >= entry.granted {
            let last = twyx_core::inbox::plain(&entry.text, tuning::NOTIFY_TEXT_MAX);
            entry.state = State::CapReached;
            entry.detail = Some(format!(
                "cap reached: {} of {} steps; last prompt: {last}",
                entry.steps, entry.granted
            ));
            self.loop_changed(id, true);
            return;
        }
        self.advance(id);
    }

    fn block(&mut self, id: u64, detail: String) {
        let Some(entry) = self.loops.get_mut(&id) else {
            return;
        };
        // Before its first step there is nothing to answer or continue.
        if entry.ready && entry.pane.is_none() {
            entry.state = State::Stopped;
            entry.detail = Some(detail);
            self.loop_changed(id, false);
            return;
        }
        entry.state = State::Blocked;
        entry.report = None;
        entry.held = None;
        entry.gate = None;
        // A fresh step after the block runs the blocked step's text again.
        entry.next = Some(entry.text.clone());
        entry.detail = Some(detail);
        self.loop_changed(id, true);
    }

    /// The inbox's continue key.
    pub(crate) fn continue_loop(&mut self, client: u64, id: u64, answer: Option<String>) {
        let Some(entry) = self.loops.get_mut(&id) else {
            self.refuse(client, format!("no loop {id}"));
            return;
        };
        let answer = answer.filter(|answer| !answer.trim().is_empty());
        match entry.state {
            State::AwaitingApproval | State::Blocked | State::CapReached => {}
            State::Queued => {
                let detail = entry.detail.clone().unwrap_or_default();
                self.refuse(client, format!("loop {id} is queued: {detail}"));
                return;
            }
            State::Running | State::Gating => {
                self.refuse(client, format!("loop {id} runs a step"));
                return;
            }
            State::WaitingForCi => {
                self.refuse(client, format!("loop {id} waits for CI"));
                return;
            }
            State::Done | State::Stopped => {
                self.refuse(client, format!("loop {id} ended"));
                return;
            }
        }
        // A grant after the cap, or a step past it after a block.
        if entry.state == State::CapReached || entry.steps >= entry.granted {
            entry.granted += entry.cap;
        }
        entry.answer = answer;
        entry.report = None;
        if let Some(pane) = entry.pane {
            self.dismiss_pane_items(pane);
        }
        self.advance(id);
        self.dequeue_loops();
    }

    /// Ends a loop: after its running step, or with `now` at once.
    pub(crate) fn stop_loop(&mut self, client: u64, id: u64, now: bool) {
        let Some(entry) = self.loops.get_mut(&id) else {
            self.refuse(client, format!("no loop {id}"));
            return;
        };
        if entry.state.ended() {
            self.refuse(client, format!("loop {id} ended"));
            return;
        }
        let pane = entry.pane;
        if entry.state == State::Running && !now && entry.restarting.is_none() {
            entry.stopping = true;
            entry.detail = Some("stops after this step".to_owned());
            self.loop_changed(id, false);
            return;
        }
        entry.state = State::Stopped;
        entry.stopping = false;
        entry.restarting = None;
        entry.detail = Some("stopped".to_owned());
        self.end_record(id, Some("stopped".to_owned()));
        if let Some(pane) = pane {
            self.dismiss_pane_items(pane);
            if now && let Some(link) = self.panes.get(&pane).and_then(|entry| entry.link.as_ref()) {
                link.send(ToHolder::Kill);
            }
        }
        self.loop_changed(id, false);
        self.dequeue_loops();
    }

    /// Starts the queued steps whose worktree is free, in queue order.
    pub(crate) fn dequeue_loops(&mut self) {
        loop {
            let mut queued: Vec<(u64, u64)> = self
                .loops
                .iter()
                .filter(|(_, entry)| entry.state == State::Queued)
                .map(|(id, entry)| (entry.queued_ms, *id))
                .collect();
            queued.sort_unstable();
            let ready = queued.into_iter().map(|(_, id)| id).find(|id| {
                self.loops.get(id).is_some_and(|entry| {
                    self.busy(entry.target.unwrap_or(entry.worktree), Some(*id))
                        .is_none()
                })
            });
            let Some(id) = ready else {
                return;
            };
            if let Err(reason) = self.launch_step(id) {
                self.block(id, reason);
            }
        }
    }

    fn take_gate_key(&mut self, id: u64) {
        let Some(path) = self
            .loops
            .get(&id)
            .map(|entry| std::path::PathBuf::from(self.worktree_path(entry.worktree)))
        else {
            return;
        };
        self.job(move || Done::LoopKeyed {
            id,
            key: crate::git::checks::source_key(&path).map_err(|error| format!("{error:#}")),
        });
    }

    /// The gate's source key: each gate check passes on it, runs, or fails
    /// the gate.
    pub(crate) fn loop_keyed(&mut self, id: u64, key: Result<String, String>) {
        let Some(entry) = self.loops.get_mut(&id) else {
            return;
        };
        if entry.state != State::Gating {
            return;
        }
        let key = match key {
            Ok(key) => key,
            Err(error) => {
                self.block(id, format!("could not take the source key: {error}"));
                return;
            }
        };
        if let Some(gate) = &mut entry.gate {
            gate.key = Some(key.clone());
        }
        if let Some((_, step)) = &mut entry.step {
            step.key = Some(key.clone());
        }
        let worktree = entry.worktree;
        let checks = entry.checks.clone();
        let ran = entry
            .gate
            .as_ref()
            .map(|gate| gate.ran.clone())
            .unwrap_or_default();
        let runs = self.store.last_checks(worktree).unwrap_or_default();
        let mut waiting = false;
        let mut passed = Vec::new();
        for name in checks {
            if self.check_running(worktree, &name).is_some()
                || self.checks_starting.contains(&(worktree, name.clone()))
            {
                waiting = true;
                continue;
            }
            let run = runs.iter().find(|run| run.name == name);
            let on_key =
                run.is_some_and(|run| run.key_after.as_ref().unwrap_or(&run.key_before) == &key);
            match run.and_then(|run| run.outcome) {
                Some(Outcome::Pass) if on_key => passed.push((name, Outcome::Pass)),
                Some(outcome) if ran.contains(&name) && outcome != Outcome::Pass => {
                    self.gate_failed(id, &name, outcome);
                    return;
                }
                _ => match self.start_check(worktree, &name) {
                    Ok(()) => {
                        if let Some(gate) = self
                            .loops
                            .get_mut(&id)
                            .and_then(|entry| entry.gate.as_mut())
                        {
                            gate.ran.insert(name);
                        }
                        waiting = true;
                    }
                    Err(reason) => {
                        self.block(id, format!("check {name}: {reason}"));
                        return;
                    }
                },
            }
        }
        if let Some((_, step)) = self
            .loops
            .get_mut(&id)
            .and_then(|entry| entry.step.as_mut())
        {
            step.gates = passed;
        }
        if waiting {
            self.save_loop(id);
            return;
        }
        let Some(report) = self.loops.get_mut(&id).and_then(|entry| entry.held.take()) else {
            return;
        };
        self.end_record(id, None);
        self.act(id, report);
        self.dequeue_loops();
    }

    fn gate_failed(&mut self, id: u64, name: &str, outcome: Outcome) {
        if let Some((_, step)) = self
            .loops
            .get_mut(&id)
            .and_then(|entry| entry.step.as_mut())
        {
            step.gates.push((name.to_owned(), outcome));
        }
        self.end_record(id, None);
        // A failed check is the next thing to fix, not a question.
        if self.loops.get(&id).is_some_and(|entry| entry.ready)
            && matches!(outcome, Outcome::Fail | Outcome::TimedOut)
            && let Some(failure) = self.failed_landing_check(id, name)
        {
            self.fix_next(id, failure);
            self.dequeue_loops();
            return;
        }
        self.block(id, format!("check {name}: {}", outcome.name()));
        self.dequeue_loops();
    }

    /// A check run ended: a gate that waits on it takes the source key
    /// again and decides. A run from before the report says nothing of
    /// what it reports, so it never fails the gate by itself.
    pub(crate) fn loop_check_ended(&mut self, worktree: u64, name: &str) {
        let gating: Vec<u64> = self
            .loops
            .iter()
            .filter(|(_, entry)| {
                entry.state == State::Gating
                    && entry.worktree == worktree
                    && entry.checks.iter().any(|check| check == name)
            })
            .map(|(id, _)| *id)
            .collect();
        for id in gating {
            self.take_gate_key(id);
        }
    }

    /// A gate check could not start: the gate fails.
    pub(crate) fn loop_check_failed(&mut self, worktree: u64, name: &str, reason: &str) {
        let gating: Vec<u64> = self
            .loops
            .iter()
            .filter(|(_, entry)| {
                entry.state == State::Gating
                    && entry.worktree == worktree
                    && entry
                        .gate
                        .as_ref()
                        .is_some_and(|gate| gate.ran.contains(name))
            })
            .map(|(id, _)| *id)
            .collect();
        for id in gating {
            self.block(id, format!("check {name}: {reason}"));
        }
        self.dequeue_loops();
        self.landing_check_failed(worktree, name, reason);
    }

    /// Whether the kind, the cap and the checks can fix this worktree's
    /// branch until it is ready.
    pub(crate) fn may_fix(&self, worktree: u64, fix: &Fix) -> Result<Option<String>, String> {
        if fix.cap == 0 {
            return Err("the cap is a number of steps, 1 or more".to_owned());
        }
        if let Some((other, _)) = self.fixer(worktree) {
            return Err(format!("loop {other} fixes this worktree's branch already"));
        }
        self.landing_checks(worktree)?;
        self.loop_mode(&fix.agent).map(|(_, note)| note)
    }

    /// Starts a loop that waits for the branch to be ready to land and
    /// fixes what is in the way, a step at a time.
    pub(crate) fn new_ready_loop(
        &mut self,
        client: u64,
        worktree: u64,
        fix: Fix,
    ) -> Result<(u64, Option<String>), String> {
        self.reload_config();
        if !self.worktrees.contains_key(&worktree) {
            return Err(format!("no worktree {worktree}"));
        }
        let note = self.may_fix(worktree, &fix)?;
        let (headless, _) = self.loop_mode(&fix.agent)?;
        let spec = LoopSpec {
            cap: fix.cap,
            checks: Vec::new(),
        };
        let mut entry = Loop::new(fix.agent, READY.to_owned(), spec, headless, worktree);
        entry.ready = true;
        entry.state = State::WaitingForCi;
        let id = self
            .store
            .new_loop(&entry)
            .map_err(|error| format!("{error:#}"))?;
        self.loops.insert(id, entry);
        self.wait_ready(client, id);
        // Said to the user already, or in the loop's detail.
        match self.loops.get(&id) {
            Some(entry) if entry.state == State::Stopped => {
                Err(entry.detail.clone().unwrap_or_default())
            }
            _ => Ok((id, note)),
        }
    }

    /// The loop that fixes a worktree's branch, while it has not ended.
    fn fixer(&self, worktree: u64) -> Option<(u64, &Loop)> {
        self.loops
            .iter()
            .find(|(_, entry)| entry.ready && entry.worktree == worktree && !entry.state.ended())
            .map(|(id, entry)| (*id, entry))
    }

    /// Whether a loop acts on the landing's failures.
    pub(crate) fn fixes(&self, worktree: u64) -> bool {
        self.fixer(worktree).is_some()
    }

    pub(crate) fn fix_count(&self, worktree: u64) -> Option<(u32, u32)> {
        self.fixer(worktree)
            .map(|(_, entry)| (entry.steps, entry.granted))
    }

    /// Waits for what CI, or a landing that does not move the base, says of
    /// the branch.
    fn wait_ready(&mut self, client: u64, id: u64) {
        let Some(entry) = self.loops.get_mut(&id) else {
            return;
        };
        entry.state = State::WaitingForCi;
        let worktree = entry.worktree;
        if self.watches_pull(worktree) || self.awaits_pull(worktree) {
            self.loop_changed(id, false);
            self.ready_pull_moved(worktree);
            return;
        }
        if let Some(entry) = self.loops.get_mut(&id) {
            entry.detail = Some("the landing checks run".to_owned());
        }
        self.loop_changed(id, false);
        if let Err(reason) = self.begin_landing(client, worktree, Goal::Ready(id), None) {
            self.block(id, reason);
        }
    }

    /// The watched pull request was read: the loop that waits for it goes
    /// on, or ends.
    pub(crate) fn ready_pull_moved(&mut self, worktree: u64) {
        let Some(id) = self
            .fixer(worktree)
            .filter(|(_, entry)| entry.state == State::WaitingForCi && entry.push.is_none())
            .map(|(id, _)| id)
        else {
            return;
        };
        if self.lands_locally(worktree) {
            return;
        }
        match self.pull_verdict(worktree) {
            Verdict::Fix(failure) => self.fix_next(id, failure),
            Verdict::Ready(why) => self.loop_ready(id, why),
            Verdict::Over(why) => {
                if let Some(entry) = self.loops.get_mut(&id) {
                    entry.state = State::Stopped;
                    entry.detail = Some(why);
                }
                self.loop_changed(id, true);
            }
            Verdict::Wait(what) => {
                let detail = Some(format!("waits for {what}"));
                if let Some(entry) = self.loops.get_mut(&id)
                    && entry.detail != detail
                {
                    entry.detail = detail;
                    self.loop_changed(id, false);
                }
            }
        }
    }

    /// The next step gets what failed.
    fn fix_next(&mut self, id: u64, failure: String) {
        if let Some(entry) = self.loops.get_mut(&id) {
            entry.next = Some(failure);
            self.next_step(id);
        }
    }

    /// The branch is ready: the landing's own inbox item says so.
    pub(crate) fn loop_ready(&mut self, id: u64, why: &str) {
        if let Some(entry) = self.waiting_fixer(id) {
            entry.state = State::Done;
            entry.detail = Some(why.to_owned());
            self.loop_changed(id, false);
        }
    }

    pub(crate) fn loop_not_ready(&mut self, id: u64, failure: String) {
        if self.waiting_fixer(id).is_some() {
            self.fix_next(id, failure);
        }
    }

    pub(crate) fn loop_stuck(&mut self, id: u64, reason: String) {
        if self.waiting_fixer(id).is_some() {
            self.block(id, reason);
        }
    }

    fn waiting_fixer(&mut self, id: u64) -> Option<&mut Loop> {
        self.loops
            .get_mut(&id)
            .filter(|entry| entry.state == State::WaitingForCi)
    }

    /// A step ended and its checks passed: its commits go to the pull
    /// request, or the landing checks run again. Without a report this only
    /// finishes a push that a daemon stop cut short.
    fn step_settled(&mut self, id: u64, report: Option<Report>) {
        let Some(entry) = self.loops.get_mut(&id) else {
            return;
        };
        let worktree = entry.worktree;
        entry.state = State::WaitingForCi;
        let path = std::path::PathBuf::from(self.worktree_path(worktree));
        let Some(pushed) = self
            .pull_head(worktree)
            .filter(|_| self.watches_pull(worktree))
        else {
            self.wait_ready(0, id);
            return;
        };
        if let Some(entry) = self.loops.get_mut(&id) {
            entry.detail = Some("pushes the branch".to_owned());
        }
        self.loop_changed(id, false);
        self.job(move || Done::LoopCommitted {
            id,
            report,
            push: (|| {
                if crate::git::landing::ahead_of(&path, &pushed)? == 0 {
                    let dirty = crate::git::status(&path)?.changes.len();
                    return Ok(Commits::None { dirty });
                }
                anyhow::Ok(Commits::New {
                    argv: crate::git::ship::push_argv(&path)?,
                    head: crate::git::landing::commit_of(&path, "HEAD")?,
                })
            })()
            .map_err(|error| format!("{error:#}")),
        });
    }

    pub(crate) fn loop_committed(
        &mut self,
        id: u64,
        report: Option<Report>,
        push: Result<Commits, String>,
    ) {
        let Some(entry) = self.waiting_fixer(id) else {
            return;
        };
        let worktree = entry.worktree;
        match (push, report) {
            (Err(reason), _) => self.block(id, reason),
            (Ok(Commits::New { argv, head }), _) => {
                entry.push = Some(head.clone());
                self.save_loop(id);
                self.ship_ready(0, worktree, Ok(argv), After::LoopPushed { id, head });
            }
            (Ok(Commits::None { .. }), None) => {
                entry.push = None;
                self.ready_pull_moved(worktree);
            }
            (Ok(Commits::None { .. }), Some(Report::Continue { next, .. })) => {
                entry.next = next.or_else(|| Some(entry.text.clone()));
                self.next_step(id);
            }
            (Ok(Commits::None { dirty }), Some(_)) => {
                let left = match dirty {
                    0 => String::new(),
                    1 => "; it left 1 change uncommitted".to_owned(),
                    count => format!("; it left {count} changes uncommitted"),
                };
                self.block(id, format!("the step ended without a new commit{left}"));
            }
        }
    }

    pub(crate) fn loop_pushed(&mut self, id: u64, head: String, result: Result<(), String>) {
        let Some(entry) = self.loops.get_mut(&id) else {
            return;
        };
        entry.push = None;
        let (worktree, waits) = (entry.worktree, entry.state == State::WaitingForCi);
        match result {
            Ok(()) => self.expect_head(worktree, head),
            Err(reason) if waits => self.block(id, reason),
            Err(_) => {}
        }
        if waits {
            self.save_loop(id);
            self.ready_pull_moved(worktree);
        }
    }

    fn failed_landing_check(&self, id: u64, name: &str) -> Option<String> {
        let worktree = self.loops.get(&id)?.worktree;
        self.store
            .last_checks(worktree)
            .ok()?
            .iter()
            .find(|run| run.name == name)
            .map(crate::landing::failed_check)
    }

    /// Writes the loop, tells every client, and raises its inbox item when
    /// it waits for the user.
    fn loop_changed(&mut self, id: u64, raise: bool) {
        self.save_loop(id);
        if raise
            && let Some(pane) = self.loops.get(&id).and_then(|entry| entry.pane)
            && self.panes.contains_key(&pane)
        {
            self.raise(pane, Reason::Loop);
        }
        // The inbox item's text follows the loop.
        self.inbox_changed = true;
        if let Some(info) = self.loop_info(id) {
            self.broadcast(FromDaemon::Loop(info));
        }
    }

    fn save_loop(&mut self, id: u64) {
        let Some(entry) = self.loops.get(&id) else {
            return;
        };
        if let Err(error) = self.store.save_loop(id, entry) {
            eprintln!("twyx daemon: {error:#}");
        }
        if let Some((row, step)) = &entry.step
            && let Err(error) = self.store.save_step(*row, step)
        {
            eprintln!("twyx daemon: {error:#}");
        }
    }

    /// Brings back the loops the last daemon wrote, once holders are
    /// adopted. A step whose pane did not survive blocks the loop.
    pub(crate) fn restore_loops(&mut self) {
        match self.store.loops() {
            Ok(loops) => self.loops = loops.into_iter().collect(),
            Err(error) => {
                eprintln!("twyx daemon: {error:#}");
                return;
            }
        }
        let ids: Vec<u64> = self.loops.keys().copied().collect();
        for id in ids {
            let Some(entry) = self.loops.get(&id) else {
                continue;
            };
            let pane = entry
                .pane
                .and_then(|pane| self.panes.get(&pane).map(|entry| (pane, entry)));
            // A pane whose holder has not answered yet is undecided: it is
            // settled when the holder answers or turns out gone.
            let running = pane.is_some_and(|(pane, entry)| {
                entry.state == PaneState::Running || self.busy.holders.contains_key(&pane)
            });
            let exited = pane.is_some_and(|(_, entry)| {
                matches!(
                    entry.state,
                    PaneState::Exited { .. } | PaneState::Killed { .. }
                )
            });
            match (entry.state, entry.restarting.is_some()) {
                (_, true) if !running => {
                    if let Some((pane, _)) = pane {
                        self.loop_exited(pane);
                    } else {
                        self.block(id, "pane lost".to_owned());
                    }
                }
                (State::Running, false) if !running => {
                    if let (true, Some((pane, _))) = (exited && entry.headless, pane) {
                        self.loop_exited(pane);
                    } else {
                        self.end_record(id, Some("pane lost".to_owned()));
                        self.block(id, "pane lost".to_owned());
                    }
                }
                (State::Gating, _) => self.take_gate_key(id),
                (State::WaitingForCi, _) if entry.push.is_some() => self.step_settled(id, None),
                (State::WaitingForCi, _) => self.wait_ready(0, id),
                _ => {}
            }
        }
        self.dequeue_loops();
    }
}
