//! Agents the user started to review a worktree's changes. The first turn
//! end of such an agent, or its exit, is the end of the review: one inbox
//! item says how many findings it left, and whether the source changed
//! meanwhile.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use twyx_core::inbox::Reason;
use twyx_core::pane::PaneId;
use twyx_protocol::client::{FromDaemon, Launch, PaneState, ReviewItem};

use crate::daemon::{Daemon, Pane};
use crate::git;
use crate::worktrees::Done;

/// One reviewer, as the database keeps it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Reviewer {
    pub worktree: u64,
    agent: String,
    /// The worktree's source key at the start.
    key: Option<String>,
    /// The notes it left, also those that were there already.
    pub notes: BTreeSet<u64>,
    stage: Stage,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum Stage {
    Reviewing,
    /// Its end is known, and the source key is being taken.
    Ending,
    Ended {
        changed: bool,
    },
}

/// What a reviewer starts from.
#[derive(Debug)]
pub(crate) struct Brief {
    prompt: String,
    key: String,
}

impl Daemon {
    pub(crate) fn start_reviewer(
        &mut self,
        client: u64,
        worktree: u64,
        agent: String,
        line: String,
    ) {
        self.reload_config();
        if self.agents.get(&agent).is_none() {
            let kinds: Vec<&str> = self.agents.names().collect();
            self.refuse(
                client,
                format!(
                    "{agent:?} is not an agent kind; the kinds are {}",
                    kinds.join(", ")
                ),
            );
            return;
        }
        let Some((path, name, base_branch)) = self.review_place(worktree) else {
            self.refuse(client, format!("no worktree {worktree}"));
            return;
        };
        self.review_job(
            worktree,
            Box::new(move || {
                let brief = git::review::state(&path, &name, base_branch.as_deref())
                    .and_then(|state| {
                        let files = state.changed();
                        if files.is_empty() {
                            anyhow::bail!("nothing changed since the base");
                        }
                        Ok(Brief {
                            prompt: twyx_core::review::prompt(
                                &state.base,
                                state
                                    .base_ref
                                    .trim_start_matches("refs/heads/")
                                    .trim_start_matches("refs/remotes/"),
                                &files,
                                &line,
                            ),
                            key: git::checks::source_key(&path)?,
                        })
                    })
                    .map_err(|error| format!("{error:#}"));
                Done::ReviewBriefed {
                    client,
                    worktree,
                    agent,
                    brief,
                }
            }),
        );
    }

    pub(crate) fn review_briefed(
        &mut self,
        client: u64,
        worktree: u64,
        agent: String,
        brief: Result<Brief, String>,
    ) {
        let started = brief.and_then(|brief| {
            let pane = self.reviewer_pane(worktree, &agent, &brief.prompt)?;
            Ok((pane, brief.key))
        });
        let (pane, key) = match started {
            Ok(started) => started,
            Err(reason) => {
                self.refuse(client, reason);
                return;
            }
        };
        self.reviewers.insert(
            pane,
            Reviewer {
                worktree,
                agent: agent.clone(),
                key: Some(key),
                notes: BTreeSet::new(),
                stage: Stage::Reviewing,
            },
        );
        self.keep_reviewer(pane);
        self.broadcast_workspace();
        self.reply(
            client,
            FromDaemon::ReviewerStarted {
                worktree,
                agent,
                pane: pane.raw(),
            },
        );
    }

    fn reviewer_pane(
        &mut self,
        worktree: u64,
        agent: &str,
        prompt: &str,
    ) -> Result<PaneId, String> {
        let kind = self
            .agents
            .get(agent)
            .ok_or_else(|| format!("{agent:?} is not an agent kind"))?;
        let prompted = kind.launch_with_prompt(prompt);
        let paste = prompted.is_none();
        let launch = Launch::Command(prompted.unwrap_or_else(|| kind.command.clone()));
        let cwd = self
            .worktrees
            .get(&worktree)
            .map(|entry| entry.path.clone())
            .ok_or_else(|| format!("no worktree {worktree}"))?;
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
            launch,
            spawn_worktree: Some(worktree),
            cwd,
            last_cwd: None,
            title: String::new(),
            name: String::new(),
            history: self.config.history,
            workspace,
            env: Vec::new(),
        };
        let pane = self.command_tab(workspace, &format!("review by {agent}"), record)?;
        if let Some(entry) = self.panes.get_mut(&pane).filter(|_| paste) {
            entry.agent.prompt = Some((prompt.to_owned(), 0));
        }
        Ok(pane)
    }

    /// Whether the end of the pane's turn or process is a review's end,
    /// which this then takes.
    pub(crate) fn review_ends(&mut self, pane: PaneId) -> bool {
        let Some(reviewer) = self.reviewers.get_mut(&pane) else {
            return false;
        };
        match reviewer.stage {
            Stage::Reviewing => {}
            Stage::Ending => return true,
            Stage::Ended { .. } => return false,
        }
        reviewer.stage = Stage::Ending;
        let path = self
            .worktrees
            .get(&reviewer.worktree)
            .map(|entry| std::path::PathBuf::from(&entry.path));
        self.job(move || Done::ReviewEnded {
            pane,
            key: path.and_then(|path| git::checks::source_key(&path).ok()),
        });
        true
    }

    pub(crate) fn review_ended(&mut self, pane: PaneId, key: Option<String>) {
        let Some(reviewer) = self.reviewers.get_mut(&pane) else {
            return;
        };
        reviewer.stage = Stage::Ended {
            changed: reviewer.key != key,
        };
        self.keep_reviewer(pane);
        self.raise(pane, Reason::Review);
    }

    /// A reviewer left this note.
    pub(crate) fn found(&mut self, pane: PaneId, note: u64) {
        if let Some(reviewer) = self.reviewers.get_mut(&pane)
            && !matches!(reviewer.stage, Stage::Ended { .. })
        {
            reviewer.notes.insert(note);
            self.keep_reviewer(pane);
        }
    }

    pub(crate) fn review_item(&self, pane: PaneId) -> Option<ReviewItem> {
        let reviewer = self.reviewers.get(&pane)?;
        let Stage::Ended { changed } = reviewer.stage else {
            return None;
        };
        Some(ReviewItem {
            worktree: reviewer.worktree,
            agent: reviewer.agent.clone(),
            findings: reviewer.notes.len(),
            changed,
        })
    }

    /// The user looks at the worktree's review, and so knows of its
    /// reviewers' ends.
    pub(crate) fn review_seen(&mut self, worktree: u64) {
        let seen: Vec<u64> = self
            .inbox
            .iter()
            .filter(|(_, item)| {
                item.reason == Reason::Review
                    && matches!(&item.about, crate::inbox::About::Pane(pane)
                        if self.reviewers.get(pane).is_some_and(|each| each.worktree == worktree))
            })
            .map(|(id, _)| *id)
            .collect();
        for item in seen {
            self.set_read(item, true);
        }
    }

    fn keep_reviewer(&self, pane: PaneId) {
        if let Some(reviewer) = self.reviewers.get(&pane)
            && let Err(error) = self.store.keep_reviewer(pane, reviewer)
        {
            eprintln!("twyx daemon: {error:#}");
        }
    }

    pub(crate) fn restore_reviewers(&mut self) {
        match self.store.reviewers() {
            Ok(reviewers) => self.reviewers = reviewers.into_iter().collect(),
            Err(error) => eprintln!("twyx daemon: {error:#}"),
        }
    }

    /// Ends the reviews whose agent ended while no daemon ran.
    pub(crate) fn resume_reviews(&mut self) {
        let panes = &self.panes;
        self.reviewers.retain(|pane, _| panes.contains_key(pane));
        let ended: Vec<PaneId> = self
            .reviewers
            .iter()
            .filter(|(pane, reviewer)| match reviewer.stage {
                Stage::Ending => true,
                Stage::Reviewing => panes
                    .get(pane)
                    .is_some_and(|entry| entry.state != PaneState::Running),
                Stage::Ended { .. } => false,
            })
            .map(|(pane, _)| *pane)
            .collect();
        for pane in ended {
            if let Some(reviewer) = self.reviewers.get_mut(&pane) {
                reviewer.stage = Stage::Reviewing;
            }
            self.review_ends(pane);
        }
    }
}
