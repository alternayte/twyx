//! Agent panes that come back by themselves, and the shell a resumed agent
//! leaves behind.
//!
//! After a reboot every pane's process is gone. Shells come back at once,
//! in the directory each was last in ([`crate::revive`]). An agent pane
//! whose agent session can be resumed waits for the user's Resume, unless
//! `[agents] resume-after-restart` is on: then it resumes by itself, after
//! the shells and a few at a time, so a dozen agents do not all start, load
//! their sessions and call their services at once. The next one starts
//! when one of those reaches its prompt, or after
//! [`tuning::AGENT_RESUME_WAIT`].
//!
//! An agent resumes in the directory it last ran in, as its pane's
//! command. When it exits, by the user's hand or not, a shell in that
//! directory takes the pane's place with the agent's output above, as a
//! shell that comes back after a reboot does; the pane does not stay a
//! dead command. The shell starts once the agent's holder is gone, so the
//! history it shows is whole. Which panes do this is written down, so it
//! holds across a daemon restart.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::time::Instant;

use twyx_core::agent::AgentState;
use twyx_core::layout::LeafId;
use twyx_core::pane::PaneId;
use twyx_core::tuning;
use twyx_protocol::client::{Launch, PaneState};

use crate::daemon::Daemon;

/// What a pane lost at start-up can come back as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Lost {
    /// A shell, which starts again by itself.
    Shell,
    /// An agent session, which resumes by itself only when the setting
    /// says so.
    Agent,
}

/// The order lost panes come back in at start-up: every shell at once, then
/// the agents through [`Resumes`], none of them when `agents` is off. Each
/// keeps the order it came in.
pub(crate) fn plan(lost: Vec<(PaneId, Lost)>, agents: bool) -> (Vec<PaneId>, Vec<PaneId>) {
    let (shells, rest): (Vec<_>, Vec<_>) =
        lost.into_iter().partition(|(_, lost)| *lost == Lost::Shell);
    let agents = match agents {
        true => rest.into_iter().map(|(pane, _)| pane).collect(),
        false => Vec::new(),
    };
    (shells.into_iter().map(|(pane, _)| pane).collect(), agents)
}

#[derive(Debug, Default)]
pub(crate) struct Resumes {
    /// Lost agent panes still to resume, in order.
    waiting: VecDeque<PaneId>,
    /// Resumed panes that have not reached their prompt yet, and when each
    /// started.
    starting: BTreeMap<PaneId, Instant>,
    /// Panes whose command is a resumed agent: a shell takes their place
    /// when it ends.
    pub shell_after: BTreeSet<PaneId>,
    /// Such panes whose agent ended, and when: their shell starts once
    /// their holder is gone.
    ending: BTreeMap<PaneId, Instant>,
}

impl Resumes {
    pub fn queue(&mut self, panes: impl IntoIterator<Item = PaneId>) {
        for pane in panes {
            if !self.waiting.contains(&pane) {
                self.waiting.push_back(pane);
            }
        }
    }

    /// The next lost pane to resume, while fewer than
    /// [`tuning::AGENT_RESUMES_AT_ONCE`] resumed panes are starting; one
    /// that started [`tuning::AGENT_RESUME_WAIT`] ago no longer counts.
    pub fn next(&mut self, now: Instant) -> Option<PaneId> {
        self.starting
            .retain(|_, since| now.saturating_duration_since(*since) < tuning::AGENT_RESUME_WAIT);
        if self.starting.len() >= tuning::AGENT_RESUMES_AT_ONCE {
            return None;
        }
        self.waiting.pop_front()
    }

    pub fn started(&mut self, pane: PaneId, now: Instant) {
        self.starting.insert(pane, now);
    }

    /// A resumed pane reached its prompt, or is gone.
    pub fn settled(&mut self, pane: PaneId) {
        self.starting.remove(&pane);
    }

    pub fn starting(&self) -> Vec<PaneId> {
        self.starting.keys().copied().collect()
    }

    /// A pane that closed resumes nothing and leaves no shell.
    pub fn forget(&mut self, pane: PaneId) {
        self.waiting.retain(|waiting| *waiting != pane);
        self.starting.remove(&pane);
        self.shell_after.remove(&pane);
        self.ending.remove(&pane);
    }
}

impl Daemon {
    /// At start-up: every lost shell starts again, then, when the setting
    /// is on, the lost agent panes start resuming, in the order of the
    /// tabs, the workspace clients land on first.
    pub(crate) fn bring_back(&mut self, lost: Vec<PaneId>) {
        let active = self.active_workspace;
        let mut tabs: Vec<(bool, Vec<PaneId>)> = self
            .tabs
            .iter()
            .map(|(_, tab)| (tab.workspace != active, tab.layout.panes()))
            .collect();
        tabs.sort_by_key(|(elsewhere, _)| *elsewhere);
        let mut ordered: Vec<PaneId> = tabs
            .into_iter()
            .flat_map(|(_, panes)| panes)
            .filter(|pane| lost.contains(pane))
            .collect();
        let leafless: Vec<PaneId> = lost
            .iter()
            .filter(|pane| !ordered.contains(pane))
            .copied()
            .collect();
        ordered.extend(leafless);
        let classified = ordered
            .into_iter()
            .filter_map(|pane| {
                if self.revivable(pane) {
                    Some((pane, Lost::Shell))
                } else if self.resumable(pane) {
                    Some((pane, Lost::Agent))
                } else {
                    None
                }
            })
            .collect();
        let (shells, agents) = plan(classified, self.config.resume_agents);
        for pane in shells {
            self.revive(pane, true);
        }
        if !agents.is_empty() {
            eprintln!(
                "twyx daemon: resuming {} agent panes, {} at a time",
                agents.len(),
                tuning::AGENT_RESUMES_AT_ONCE
            );
        }
        self.resumes.queue(agents);
        self.resume_due_agents(true);
    }

    /// A pane whose holder turned out gone after start-up: its agent
    /// resumes too, when the setting says so.
    pub(crate) fn resume_later(&mut self, pane: PaneId) {
        if self.config.resume_agents && self.resumable(pane) {
            self.resumes.queue([pane]);
            self.resume_due_agents(false);
        }
    }

    /// Whether a lost pane is an agent pane that can resume by itself: it
    /// has a leaf, an agent session to resume, no holder that may still
    /// answer, and is no loop's step.
    pub(crate) fn resumable(&self, pane: PaneId) -> bool {
        self.panes
            .get(&pane)
            .is_some_and(|entry| entry.state == PaneState::Lost && entry.link.is_none())
            && !self.busy.holders.contains_key(&pane)
            && self.leaf_of(pane).is_some()
            && self.loop_of(pane).is_none()
            && !self.held_by_legacy(pane)
            && self.resume_argv(pane).is_some()
    }

    /// Resumes the next queued agent panes while there is room, and frees
    /// the room of those that reached their prompt.
    pub(crate) fn resume_due_agents(&mut self, at_start: bool) {
        for pane in self.resumes.starting() {
            let settled = self.panes.get(&pane).is_none_or(|entry| {
                entry.state != PaneState::Running
                    || entry.agent.session.as_ref().is_some_and(|session| {
                        matches!(
                            session.info().state,
                            AgentState::AwaitingPrompt | AgentState::AwaitingApproval
                        )
                    })
            });
            if settled {
                self.resumes.settled(pane);
            }
        }
        let now = Instant::now();
        while let Some(old) = self.resumes.next(now) {
            // Closed, or resumed by hand, while it waited.
            if !self.resumable(old) {
                continue;
            }
            let Some((pane, tab, _)) = self.resume_in_leaf(old) else {
                continue;
            };
            eprintln!("twyx daemon: pane {old} resumes its agent session as {pane}");
            self.resumes.started(pane, now);
            // At start-up the first client's lease sizes the tabs.
            if !at_start {
                self.apply_size(tab);
            }
            self.broadcast_workspace();
        }
    }

    /// Runs an ended pane's agent kind's resume command, for the agent
    /// session that ran when the pane ended, in its leaf, in the directory
    /// the agent last ran in. A shell takes its place when it ends.
    pub(crate) fn resume_in_leaf(&mut self, old: PaneId) -> Option<(PaneId, u64, LeafId)> {
        let (kind, reference, argv) = self.resume_argv(old)?;
        let directory = self.revive_directory(old);
        let agent = crate::agents::PaneAgent::resuming(kind, reference);
        let (pane, tab, leaf) =
            self.replace_ended(old, Launch::Command(argv), agent, Some(directory))?;
        self.resumes.shell_after.insert(pane);
        if let Err(error) = self.store.add_shell_after(pane) {
            eprintln!("twyx daemon: {error:#}");
        }
        Some((pane, tab, leaf))
    }

    /// A pane's command ended. For a resumed agent, its shell comes once
    /// its holder is gone; true then.
    pub(crate) fn resumed_agent_ended(&mut self, pane: PaneId) -> bool {
        if !self.resumes.shell_after.contains(&pane) {
            return false;
        }
        self.resumes.ending.insert(pane, Instant::now());
        true
    }

    /// A pane's holder is gone: a resumed agent's shell starts now.
    pub(crate) fn shell_after_holder(&mut self, pane: PaneId) {
        if self.resumes.ending.contains_key(&pane) {
            self.shell_in_place(pane);
        }
    }

    /// Starts the shell of each ended resumed agent whose holder has not
    /// gone in [`tuning::SHELL_FALLBACK_WAIT`].
    pub(crate) fn shells_due(&mut self) {
        let due: Vec<PaneId> = self
            .resumes
            .ending
            .iter()
            .filter(|(_, since)| since.elapsed() >= tuning::SHELL_FALLBACK_WAIT)
            .map(|(pane, _)| *pane)
            .collect();
        for pane in due {
            self.shell_in_place(pane);
        }
    }

    /// A shell takes an ended agent pane's place, in the directory the
    /// agent last ran in, with its output above.
    fn shell_in_place(&mut self, pane: PaneId) {
        self.resumes.ending.remove(&pane);
        let ended = self
            .panes
            .get(&pane)
            .is_some_and(|entry| entry.state != PaneState::Running);
        if !ended {
            return;
        }
        let directory = self.revive_directory(pane);
        let Some((shell, tab, _)) = self.replace_ended(
            pane,
            Launch::Shell,
            crate::agents::PaneAgent::default(),
            Some(directory.clone()),
        ) else {
            return;
        };
        eprintln!(
            "twyx daemon: the agent of pane {pane} ended; a shell runs as {shell} in {directory}"
        );
        self.apply_size(tab);
        self.broadcast_workspace();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pane(raw: u64) -> PaneId {
        PaneId::from_raw(raw)
    }

    #[test]
    fn shells_come_back_first_and_agents_only_when_the_setting_is_on() {
        let lost = vec![
            (pane(1), Lost::Agent),
            (pane(2), Lost::Shell),
            (pane(3), Lost::Agent),
            (pane(4), Lost::Shell),
        ];
        assert_eq!(
            plan(lost.clone(), true),
            (vec![pane(2), pane(4)], vec![pane(1), pane(3)])
        );
        assert_eq!(plan(lost, false), (vec![pane(2), pane(4)], Vec::new()));
    }

    #[test]
    fn agents_resume_a_few_at_a_time() {
        let now = Instant::now();
        let mut resumes = Resumes::default();
        resumes.queue((1..=5).map(pane));
        // A pane queued twice resumes once.
        resumes.queue([pane(1)]);
        let mut started = Vec::new();
        while let Some(next) = resumes.next(now) {
            resumes.started(pane(next.raw() + 100), now);
            started.push(next);
        }
        assert_eq!(started.len(), tuning::AGENT_RESUMES_AT_ONCE);
        assert_eq!(started, [pane(1), pane(2)]);

        // One reaching its prompt makes room for the next.
        resumes.settled(pane(101));
        assert_eq!(resumes.next(now), Some(pane(3)));
        resumes.started(pane(103), now);
        assert_eq!(resumes.next(now), None);

        // One that never reaches its prompt stops counting after a while.
        let later = now + tuning::AGENT_RESUME_WAIT;
        assert_eq!(resumes.next(later), Some(pane(4)));
        assert_eq!(resumes.next(later), Some(pane(5)));
        assert_eq!(resumes.next(later), None);
    }

    #[test]
    fn a_closed_pane_leaves_the_queue() {
        let now = Instant::now();
        let mut resumes = Resumes::default();
        resumes.queue([pane(1), pane(2)]);
        resumes.forget(pane(1));
        assert_eq!(resumes.next(now), Some(pane(2)));
        assert_eq!(resumes.next(now), None);
    }
}
