//! Landing: each worktree's way into its base. A pull request the user
//! chose to watch is read with `gh` until it merges or closes. Without one,
//! the base is merged into the branch, the checks marked `land = true` run
//! on that source, and the base moves to exactly it. Nothing lands without
//! the user's own request.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::time::Instant;

use serde::{Deserialize, Serialize};
use twyx_core::check::Outcome;
use twyx_core::landing::{self, Ci, Mergeable, Merged, PullRequest, Stage, State, Thread, short};
use twyx_core::tuning;
use twyx_protocol::client::{CheckRun, Fix, FromDaemon, LandCheck, LandingInfo};

use crate::agents::now_ms;
use crate::daemon::Daemon;
use crate::git;
use crate::git::landing::{Against, Landed, Prepared};
use crate::inbox::About;
use crate::ship::After;
use crate::worktrees::Done;

/// What twyx keeps of one worktree's landing.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Landing {
    /// The branch all of this is about.
    branch: Option<String>,
    /// The pull request as last read.
    pull: Option<PullRequest>,
    threads: Vec<Thread>,
    watching: bool,
    /// When the pull request's head was first seen.
    head_ms: u64,
    /// The commit a loop pushed, until GitHub shows it.
    expected: Option<String>,
    /// What the last landing without a pull request came to.
    local: Option<Local>,
    pub merged: Option<Merged>,
    /// The issue the branch's pull request closes, such as `#42`.
    closes: Option<String>,
    /// The state the inbox last got, and the commit it was for.
    told: Option<(State, String)>,
    #[serde(skip)]
    error: Option<String>,
}

/// The outcome of a local landing, for the commits it is about.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Local {
    state: State,
    head: String,
    /// The base's commit, for a branch that is ready on it.
    base: Option<String>,
    detail: String,
    /// What an agent gets to fix it.
    failure: Option<String>,
}

/// The landings, and what twyx knows only while it runs.
#[derive(Debug, Default)]
pub(crate) struct Landings {
    entries: BTreeMap<u64, Landing>,
    /// Each branch against its base, as the last status read found it.
    pub against: BTreeMap<u64, Against>,
    /// The worktrees whose source passed every landing check.
    passed: BTreeSet<u64>,
    reads: BTreeMap<u64, Reading>,
    running: BTreeMap<u64, Running>,
}

#[derive(Debug)]
struct Reading {
    running: bool,
    /// Another read was asked for meanwhile, with the comments or not.
    again: Option<bool>,
    at: Instant,
}

/// A landing without a pull request, under way.
#[derive(Debug)]
struct Running {
    client: u64,
    goal: Goal,
    step: Step,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Goal {
    /// Move the base.
    Land,
    /// Say whether the branch is ready, for this loop.
    Ready(u64),
}

#[derive(Debug)]
enum Step {
    Merging,
    Checking {
        landing: git::landing::Landing,
        /// The checks this landing started.
        ran: BTreeSet<String>,
    },
    Moving,
}

/// What one read of a pull request gave.
#[derive(Debug)]
pub(crate) struct PullRead {
    pull: PullRequest,
    threads: Option<Vec<Thread>>,
    /// Once merged: the newest commit here that is in the pull request.
    landed: Option<String>,
}

/// What the landing view needs from Git.
#[derive(Debug)]
pub(crate) struct Seen {
    status: git::Status,
    key: Option<String>,
    unreviewed: Option<u32>,
    against: Option<Against>,
    unpushed: u32,
    push_base: Option<(String, u32)>,
}

impl Landings {
    /// The worktrees whose pull request is watched.
    pub(crate) fn watched(&self) -> impl Iterator<Item = u64> + '_ {
        self.entries
            .iter()
            .filter(|(_, entry)| entry.watching)
            .map(|(worktree, _)| *worktree)
    }
}

impl Landing {
    /// The pull request twyx watches, while it is open.
    fn watched(&self) -> Option<&PullRequest> {
        self.pull
            .as_ref()
            .filter(|pull| self.watching && pull.stage == Stage::Open)
    }

    /// Whether the pull request's head has been up long enough for its CI
    /// to have started.
    fn settled(&self) -> bool {
        now_ms().saturating_sub(self.head_ms) >= tuning::PULL_CI_START.as_millis() as u64
    }

    /// Whether CI runs or is about to, so the next read comes soon.
    fn ci_runs(&self) -> bool {
        self.expected.is_some()
            || self.pull.as_ref().is_none_or(|pull| {
                pull.mergeable == Mergeable::Unknown
                    || pull.jobs.iter().any(|job| job.ci == Ci::Running)
                    || (pull.jobs.is_empty() && !self.settled())
            })
    }
}

impl Daemon {
    /// Brings back the landings the last daemon wrote.
    pub(crate) fn restore_landings(&mut self) {
        match self.store.landings() {
            Ok(entries) => {
                self.landings.entries = entries
                    .into_iter()
                    .filter(|(worktree, _)| self.worktrees.contains_key(worktree))
                    .collect();
            }
            Err(error) => eprintln!("twyx daemon: {error:#}"),
        }
        // Where each stands depends on its branch and base as they are now.
        let all: Vec<u64> = self.landings.entries.keys().copied().collect();
        for worktree in all {
            self.request_status(worktree);
        }
    }

    /// The state the inbox last got for a landing, until its own is known.
    pub(crate) fn landing_told(&self, worktree: u64) -> Option<State> {
        let (state, _) = self.landings.entries.get(&worktree)?.told.as_ref()?;
        Some(*state)
    }

    /// The commit up to which the worktree's branch landed.
    pub(crate) fn landed(&self, worktree: u64) -> Option<Merged> {
        self.landings.entries.get(&worktree)?.merged.clone()
    }

    /// Whether twyx watches an open pull request for the worktree.
    pub(crate) fn watches_pull(&self, worktree: u64) -> bool {
        self.landings
            .entries
            .get(&worktree)
            .is_some_and(|entry| entry.watched().is_some())
    }

    /// Whether twyx watches for a pull request it has not read yet.
    pub(crate) fn awaits_pull(&self, worktree: u64) -> bool {
        self.landings
            .entries
            .get(&worktree)
            .is_some_and(|entry| entry.watching && entry.pull.is_none())
    }

    /// Whether a landing without a pull request is under way.
    pub(crate) fn lands_locally(&self, worktree: u64) -> bool {
        self.landings.running.contains_key(&worktree)
    }

    pub(crate) fn landing_state(&self, worktree: u64) -> Option<State> {
        self.landing_now(worktree).map(|(state, ..)| state)
    }

    /// Where the landing is, the commit that is about, and whether the user
    /// started something that led there: only that raises an inbox item.
    fn landing_now(&self, worktree: u64) -> Option<(State, String, bool)> {
        let against = self.landings.against.get(&worktree);
        let head = || {
            against
                .map(|against| against.head.clone())
                .unwrap_or_default()
        };
        let entry = self.landings.entries.get(&worktree);
        if let Some(merged) = entry.and_then(|entry| entry.merged.as_ref())
            && against.is_none_or(|against| against.head == merged.head)
        {
            return Some((State::Merged, merged.head.clone(), true));
        }
        if self.landings.running.contains_key(&worktree) {
            return Some((State::CiRunning, head(), true));
        }
        if let Some((entry, pull)) = entry.and_then(|entry| Some((entry, entry.watched()?))) {
            let state = if entry.expected.is_some() {
                Some(State::CiRunning)
            } else {
                pull.state(entry.settled())
            };
            return Some((state?, pull.head.clone(), true));
        }
        let against = against?;
        let local = entry
            .and_then(|entry| entry.local.as_ref())
            .filter(|local| local.head == against.head);
        if !against.conflicts.is_empty() {
            return Some((State::Conflict, head(), local.is_some()));
        }
        if let Some(local) = local
            && match local.state {
                State::Conflict => false,
                State::Ready => local.base.as_ref() == Some(&against.base),
                _ => true,
            }
        {
            return Some((local.state, head(), true));
        }
        self.landings
            .passed
            .contains(&worktree)
            .then(|| (State::Ready, head(), false))
    }

    /// What an inbox item calls the landing, and what it says of it.
    pub(crate) fn landing_words(&self, worktree: u64) -> (String, Option<String>) {
        let entry = self.landings.entries.get(&worktree);
        let against = self.landings.against.get(&worktree);
        let pull = entry.and_then(|entry| entry.pull.as_ref());
        let title = match (pull, against) {
            (Some(pull), _) => format!("#{} {}", pull.number, pull.title),
            (None, Some(against)) => format!("{} → {}", against.branch, against.name),
            (None, None) => self
                .worktrees
                .get(&worktree)
                .map(|worktree| worktree.admin.clone())
                .unwrap_or_default(),
        };
        let state = self.landing_state(worktree);
        let detail = match (state, entry) {
            (Some(State::Merged), Some(entry)) => entry
                .merged
                .as_ref()
                .map(|merged| format!("landed as {}; enter removes the worktree", merged.how)),
            (Some(State::CiFailed), Some(entry)) => match entry.watched() {
                Some(pull) => Some(
                    pull.jobs
                        .iter()
                        .filter(|job| job.ci == Ci::Failed)
                        .map(|job| job.name.as_str())
                        .collect::<Vec<_>>()
                        .join(", "),
                ),
                None => entry.local.as_ref().map(|local| local.detail.clone()),
            },
            (Some(State::Conflict), _) => against
                .map(|against| against.conflicts.join(", "))
                .filter(|paths| !paths.is_empty()),
            _ => None,
        };
        let max = tuning::NOTIFY_TEXT_MAX;
        (
            twyx_core::inbox::plain(&title, max),
            detail.map(|detail| twyx_core::inbox::plain(&detail, max)),
        )
    }

    /// Writes the landing, tells the clients, and keeps its inbox item in
    /// step with its state.
    pub(crate) fn landing_changed(&mut self, worktree: u64) {
        let Some(info) = self.worktree_info(worktree) else {
            return;
        };
        let now = self
            .landing_now(worktree)
            .filter(|(state, _, active)| *active && state.needs_user())
            // The loop acts on these itself.
            .filter(|(state, ..)| !(state.failing() && self.fixes(worktree)))
            .map(|(state, head, _)| (state, head));
        if let Some(entry) = self.landings.entries.get_mut(&worktree) {
            if entry.told != now {
                entry.told.clone_from(&now);
                match now {
                    Some((state, _)) => {
                        let (title, detail) = self.landing_words(worktree);
                        let detail = detail.map(|detail| format!(": {detail}"));
                        self.raise_landing(
                            worktree,
                            &format!(
                                "{} · {title} · {}{}",
                                state.word(),
                                info.name,
                                detail.unwrap_or_default()
                            ),
                        );
                    }
                    None => {
                        if let Some(item) = self.item_about(About::Landing(worktree)) {
                            self.dismiss(item);
                        }
                    }
                }
            }
            if let Some(entry) = self.landings.entries.get(&worktree)
                && let Err(error) = self.store.save_landing(worktree, entry)
            {
                eprintln!("twyx daemon: {error:#}");
            }
        }
        self.inbox_changed = true;
        self.broadcast(FromDaemon::LandingMoved { worktree });
    }

    /// Takes what a status read found of the branch and its base.
    pub(crate) fn landing_seen(
        &mut self,
        worktree: u64,
        branch: Option<&str>,
        clean: bool,
        against: Option<Against>,
    ) {
        let before = (
            self.landing_state(worktree),
            self.landings.against.get(&worktree).cloned(),
        );
        // Another branch in the worktree has a landing of its own.
        if let Some(branch) = branch
            && let Some(entry) = self.landings.entries.get_mut(&worktree)
            && entry.branch.as_deref().is_some_and(|old| old != branch)
        {
            *entry = Landing {
                branch: Some(branch.to_owned()),
                told: entry.told.take(),
                ..Landing::default()
            };
        }
        let passed = against.as_ref().is_some_and(|against| {
            clean
                && against.commits > 0
                && against.fixed.is_none()
                && against.conflicts.is_empty()
                && self.landing_passed(worktree, &against.tree)
        });
        if passed {
            self.landings.passed.insert(worktree);
        } else {
            self.landings.passed.remove(&worktree);
        }
        match against {
            Some(against) => {
                self.landings.against.insert(worktree, against);
            }
            None => {
                self.landings.against.remove(&worktree);
            }
        }
        let after = (
            self.landing_state(worktree),
            self.landings.against.get(&worktree).cloned(),
        );
        if before != after {
            self.landing_changed(worktree);
        }
    }

    pub(crate) fn forget_landing(&mut self, worktree: u64) {
        self.landings.entries.remove(&worktree);
        self.landings.against.remove(&worktree);
        self.landings.passed.remove(&worktree);
        self.landings.reads.remove(&worktree);
        self.landings.running.remove(&worktree);
        if let Err(error) = self.store.delete_landing(worktree) {
            eprintln!("twyx daemon: {error:#}");
        }
        if let Some(item) = self.item_about(About::Landing(worktree)) {
            self.dismiss(item);
        }
    }

    fn landing_entry(&mut self, worktree: u64) -> &mut Landing {
        let branch = self
            .worktrees
            .get(&worktree)
            .and_then(|entry| entry.branch.clone());
        let entry = self.landings.entries.entry(worktree).or_default();
        if entry.branch.is_none() {
            entry.branch = branch;
        }
        entry
    }

    fn landing_path(&self, worktree: u64) -> Option<PathBuf> {
        self.worktrees
            .get(&worktree)
            .map(|entry| PathBuf::from(&entry.path))
    }

    /// The base branch the user set for a worktree's project.
    pub(crate) fn wanted_base(&self, worktree: u64) -> Option<String> {
        let project = self.worktrees.get(&worktree)?.project;
        self.projects.get(&project)?.base_branch.clone()
    }

    // The pull request.

    pub(crate) fn watch_pull(&mut self, client: u64, worktree: u64, watch: bool) {
        if !self.worktrees.contains_key(&worktree) {
            self.refuse(client, format!("no worktree {worktree}"));
            return;
        }
        let entry = self.landing_entry(worktree);
        entry.watching = watch;
        entry.error = None;
        if watch {
            self.read_pull(client, worktree, true);
        }
        self.landing_changed(worktree);
    }

    /// A task started from this pull request: twyx watches it from now.
    pub(crate) fn watch_started(&mut self, worktree: u64, pull: PullRequest) {
        let entry = self.landing_entry(worktree);
        entry.watching = pull.stage == Stage::Open;
        entry.head_ms = now_ms();
        entry.pull = Some(pull);
        self.landing_changed(worktree);
    }

    /// The branch's pull request closes `issue`.
    pub(crate) fn set_closes(&mut self, worktree: u64, issue: String) {
        self.landing_entry(worktree).closes = Some(issue);
        self.landing_changed(worktree);
    }

    /// A pull request's text for the worktree's branch, with the issue it
    /// closes.
    pub(crate) fn pull_body(&self, worktree: u64, body: String) -> String {
        match self
            .landings
            .entries
            .get(&worktree)
            .and_then(|entry| entry.closes.as_deref())
        {
            Some(issue) => twyx_core::task::with_closes(&body, issue),
            None => body,
        }
    }

    /// Reads the watched pull requests that are due.
    pub(crate) fn read_pulls(&mut self) {
        let due: Vec<u64> = self
            .landings
            .entries
            .iter()
            .filter(|(_, entry)| entry.watching)
            .filter(|(worktree, entry)| {
                let gap = if entry.ci_runs() {
                    tuning::PULL_CI_INTERVAL
                } else {
                    tuning::PULL_INTERVAL
                };
                self.landings
                    .reads
                    .get(worktree)
                    .is_none_or(|read| !read.running && read.at.elapsed() >= gap)
            })
            .map(|(worktree, _)| *worktree)
            .collect();
        for worktree in due {
            self.read_pull(0, worktree, false);
        }
    }

    /// Reads the worktree's pull request off the daemon's thread, with its
    /// comments when the user looks at them.
    pub(crate) fn read_pull(&mut self, client: u64, worktree: u64, comments: bool) {
        let Some(path) = self.landing_path(worktree) else {
            return;
        };
        let reading = self.landings.reads.entry(worktree).or_insert(Reading {
            running: false,
            again: None,
            at: Instant::now(),
        });
        if reading.running {
            reading.again = Some(comments || reading.again == Some(true));
            return;
        }
        reading.running = true;
        reading.at = Instant::now();
        let url = self
            .landings
            .entries
            .get(&worktree)
            .and_then(|entry| entry.pull.as_ref())
            .filter(|pull| pull.stage == Stage::Open)
            .map(|pull| pull.url.clone());
        self.job(move || {
            let read = (|| {
                let pull = crate::github::view(&path, url.as_deref())?;
                let threads = match comments {
                    true => Some(crate::github::comments(&path, &pull.url)?),
                    false => None,
                };
                let landed = match pull.stage {
                    Stage::Merged => Some(landed_head(&path, &pull)?),
                    Stage::Open | Stage::Closed => None,
                };
                anyhow::Ok(PullRead {
                    pull,
                    threads,
                    landed,
                })
            })();
            Done::PullRead {
                client,
                worktree,
                read: read.map_err(|error| format!("{error:#}")),
            }
        });
    }

    pub(crate) fn pull_read(&mut self, client: u64, worktree: u64, read: Result<PullRead, String>) {
        let again = self.landings.reads.get_mut(&worktree).and_then(|reading| {
            reading.running = false;
            reading.again.take()
        });
        let Some(entry) = self.landings.entries.get_mut(&worktree) else {
            return;
        };
        match read {
            Err(error) => {
                entry.error = Some(error.clone());
                // There is nothing to watch: say so once.
                if entry.pull.is_none() {
                    entry.watching = false;
                    self.refuse(client, error);
                }
            }
            Ok(PullRead {
                mut pull,
                threads,
                landed,
            }) => {
                entry.error = None;
                let old = entry.pull.take();
                let same = old.as_ref().is_some_and(|old| old.head == pull.head);
                if !same {
                    entry.head_ms = now_ms();
                }
                // Each move of the base makes GitHub work this out again:
                // the last word stands until the next one.
                if let Some(old) = old.filter(|_| same && pull.stage == Stage::Open)
                    && pull.mergeable == Mergeable::Unknown
                    && old.stage == Stage::Open
                {
                    pull.mergeable = old.mergeable;
                    pull.rules = old.rules;
                }
                if !same || entry.expected.as_ref() == Some(&pull.head) {
                    entry.expected = None;
                }
                if let Some(threads) = threads {
                    entry.threads = threads;
                }
                if let Some(head) = landed {
                    entry.merged = Some(Merged {
                        head,
                        how: format!("pull request #{}", pull.number),
                    });
                }
                entry.watching &= pull.stage == Stage::Open;
                entry.pull = Some(pull);
            }
        }
        self.ready_pull_moved(worktree);
        self.landing_changed(worktree);
        if let Some(comments) = again {
            self.read_pull(client, worktree, comments);
        }
    }

    /// What follows a step that ran in a pane for the landing.
    pub(crate) fn landing_shipped(
        &mut self,
        client: u64,
        worktree: u64,
        after: After,
        result: &Result<(), String>,
    ) {
        match (after, result) {
            (After::Opened { fix }, Ok(())) => {
                let entry = self.landing_entry(worktree);
                *entry = Landing {
                    branch: entry.branch.take(),
                    told: entry.told.take(),
                    closes: entry.closes.take(),
                    watching: true,
                    ..Landing::default()
                };
                self.read_pull(client, worktree, false);
                if let Some(fix) = fix {
                    self.fix_until_ready(client, worktree, fix);
                }
            }
            (After::Merged, Ok(())) => {
                self.landing_entry(worktree).watching = true;
                self.read_pull(client, worktree, false);
            }
            (After::Moved, Ok(())) if self.watches_pull(worktree) => {
                self.read_pull(client, worktree, false);
            }
            (After::LoopPushed { id, head }, result) => {
                self.loop_pushed(id, head, result.clone());
            }
            _ => {}
        }
        self.landing_changed(worktree);
    }

    /// A loop pushed `head`: until GitHub shows it, what is known of the
    /// pull request is about an older commit.
    pub(crate) fn expect_head(&mut self, worktree: u64, head: String) {
        let entry = self.landing_entry(worktree);
        if entry.pull.as_ref().is_none_or(|pull| pull.head != head) {
            entry.expected = Some(head);
        }
        self.read_pull(0, worktree, false);
    }

    // The view.

    pub(crate) fn landing(&mut self, client: u64, worktree: u64, read: bool) {
        let Some(path) = self.landing_path(worktree) else {
            self.refuse(client, format!("no worktree {worktree}"));
            return;
        };
        if let Some(item) = self.item_about(About::Landing(worktree)) {
            self.set_read(item, true);
        }
        if read && self.watches_pull(worktree) {
            self.read_pull(client, worktree, true);
        }
        let wanted = self.wanted_base(worktree);
        let admin = self
            .worktrees
            .get(&worktree)
            .map(|entry| entry.admin.clone())
            .unwrap_or_default();
        let known = self.landings.against.get(&worktree).cloned();
        let pushed = self
            .landings
            .entries
            .get(&worktree)
            .and_then(|entry| entry.pull.as_ref())
            .map(|pull| pull.head.clone());
        // The review index is the review queue's.
        self.review_job(
            worktree,
            Box::new(move || {
                let seen = (|| {
                    let status = git::status(&path)?;
                    let against = match &status.branch {
                        Some(branch) => git::landing::against(
                            &path,
                            branch,
                            &status.head,
                            wanted.as_deref(),
                            known,
                        )?,
                        None => None,
                    };
                    let unreviewed = git::review::state(&path, &admin, wanted.as_deref())
                        .ok()
                        .map(|state| {
                            let hunks: usize = state
                                .unreviewed
                                .iter()
                                .map(|file| file.hunks.len().max(1))
                                .sum();
                            (hunks + state.too_large.len()) as u32
                        });
                    anyhow::Ok(Seen {
                        key: git::checks::source_key(&path).ok(),
                        unreviewed,
                        unpushed: pushed
                            .map_or(Ok(0), |pushed| git::landing::ahead_of(&path, &pushed))?,
                        push_base: against
                            .as_ref()
                            .and_then(|against| git::landing::base_ahead(&path, &against.name)),
                        status,
                        against,
                    })
                })();
                Done::LandingSeen {
                    client,
                    worktree,
                    seen: seen.map_err(|error| format!("{error:#}")),
                }
            }),
        );
    }

    /// Sends the view what Git found, with all the daemon knows itself.
    pub(crate) fn landing_viewed(
        &mut self,
        client: u64,
        worktree: u64,
        seen: Result<Seen, String>,
    ) {
        let seen = match seen {
            Ok(seen) => seen,
            Err(error) => {
                self.refuse(client, error);
                return;
            }
        };
        self.landing_seen(
            worktree,
            seen.status.branch.as_deref(),
            seen.status.changes.is_empty(),
            seen.against.clone(),
        );
        let entry = self
            .landings
            .entries
            .get(&worktree)
            .cloned()
            .unwrap_or_default();
        let runs = self.store.last_checks(worktree).unwrap_or_default();
        let last = |name: &str| runs.iter().find(|run| run.name == name);
        let checks: Vec<LandCheck> = self
            .worktree_checks(worktree)
            .into_iter()
            .map(|check| LandCheck {
                land: check.land,
                running: self.check_running(worktree, &check.name).is_some(),
                outcome: last(&check.name)
                    .and_then(|run| Some((run.outcome?, !on_source(run, seen.key.as_deref())))),
                name: check.name,
            })
            .collect();
        let failed = checks
            .iter()
            .filter(|check| {
                matches!(
                    check.outcome,
                    Some((Outcome::Fail | Outcome::TimedOut, false))
                )
            })
            .max_by_key(|check| check.land)
            .and_then(|check| last(&check.name))
            .map(failed_check);
        let merged = entry
            .merged
            .clone()
            .filter(|merged| merged.head == seen.status.head);
        let info = LandingInfo {
            worktree,
            branch: seen.status.branch,
            base: seen.against.as_ref().map(|against| against.name.clone()),
            head: seen.status.head,
            state: self.landing_state(worktree),
            method: self.config.landing,
            commits: seen.against.as_ref().map_or(0, |against| against.commits),
            dirty: seen.status.changes.len() as u32,
            unreviewed: seen.unreviewed,
            conflicts: seen
                .against
                .as_ref()
                .map(|against| against.conflicts.clone())
                .unwrap_or_default(),
            fixed: seen.against.and_then(|against| against.fixed),
            checks,
            failure: if merged.is_some() {
                None
            } else {
                self.failure(worktree).or(failed)
            },
            threads: entry.threads,
            watching: entry.watching,
            unpushed: seen.unpushed,
            doing: self.landings.running.get(&worktree).map(Running::word),
            fixing: self.fix_count(worktree),
            merged,
            push_base: seen.push_base,
            error: entry.error,
            pull: entry.pull,
        };
        self.reply(client, FromDaemon::Landing(Box::new(info)));
    }

    /// What an agent gets to fix the conflict or the failed CI run, when
    /// there is one.
    pub(crate) fn failure(&self, worktree: u64) -> Option<String> {
        let entry = self.landings.entries.get(&worktree);
        let against = self.landings.against.get(&worktree);
        let conflicts = against.map_or(&[][..], |against| against.conflicts.as_slice());
        if let Some(pull) = entry.and_then(Landing::watched) {
            if pull.mergeable == Mergeable::Conflict {
                return Some(landing::conflict_prompt(&pull.base, conflicts, true));
            }
            if pull.ci() == Some(Ci::Failed) {
                return Some(landing::ci_prompt(pull));
            }
        }
        let against = against?;
        if !conflicts.is_empty() {
            let base = against
                .base_ref
                .trim_start_matches("refs/heads/")
                .trim_start_matches("refs/remotes/");
            return Some(landing::conflict_prompt(base, conflicts, false));
        }
        entry?
            .local
            .as_ref()
            .filter(|local| local.head == against.head)?
            .failure
            .clone()
    }

    // Landing.

    /// Lands the branch while it is at the commit the user saw.
    pub(crate) fn land(&mut self, client: u64, worktree: u64, head: String, pull: Option<u64>) {
        self.reload_config();
        let Some(number) = pull else {
            if let Err(reason) = self.begin_landing(client, worktree, Goal::Land, Some(head)) {
                self.refuse(client, reason);
            }
            return;
        };
        let found = self
            .landings
            .entries
            .get(&worktree)
            .and_then(|entry| entry.pull.as_ref())
            .filter(|pull| pull.number == number && pull.stage == Stage::Open);
        let argv = match found {
            Some(pull) if pull.head == head => {
                crate::github::merge_argv(&pull.url, &head, self.config.landing)
            }
            _ => {
                self.refuse(
                    client,
                    format!("pull request #{number} changed since you looked; look at it again"),
                );
                return;
            }
        };
        self.ship_ready(client, worktree, Ok(argv), After::Merged);
    }

    pub(crate) fn push_base(&mut self, client: u64, worktree: u64) {
        let (Some(path), Some(name)) = (
            self.landing_path(worktree),
            self.landings
                .against
                .get(&worktree)
                .map(|against| against.name.clone()),
        ) else {
            self.refuse(client, "this worktree has no base branch".to_owned());
            return;
        };
        self.job(move || Done::ShipReady {
            client,
            worktree,
            argv: git::landing::push_base_argv(&path, &name).map_err(|error| format!("{error:#}")),
            after: After::Moved,
        });
    }

    /// Starts a landing without a pull request: the base goes into the
    /// branch first. One at a time moves a project's base.
    pub(crate) fn begin_landing(
        &mut self,
        client: u64,
        worktree: u64,
        goal: Goal,
        shown: Option<String>,
    ) -> Result<(), String> {
        let path = self
            .landing_path(worktree)
            .ok_or_else(|| format!("no worktree {worktree}"))?;
        if self.landings.running.contains_key(&worktree) {
            return Err("this worktree lands now".to_owned());
        }
        let project = self.worktrees.get(&worktree).map(|entry| entry.project);
        if goal == Goal::Land
            && let Some(other) = self.landings.running.iter().find_map(|(id, running)| {
                self.worktrees
                    .get(id)
                    .filter(|entry| running.goal == Goal::Land && Some(entry.project) == project)
            })
        {
            return Err(format!(
                "{} lands now; one branch lands at a time",
                other.admin
            ));
        }
        self.landing_checks(worktree)?;
        let entry = self.landing_entry(worktree);
        entry.error = None;
        entry.local = None;
        self.landings.running.insert(
            worktree,
            Running {
                client,
                goal,
                step: Step::Merging,
            },
        );
        let wanted = self.wanted_base(worktree);
        self.job(move || Done::LandPrepared {
            worktree,
            prepared: git::landing::prepare(&path, wanted.as_deref(), shown.as_deref())
                .map_err(|error| format!("{error:#}")),
        });
        self.landing_changed(worktree);
        Ok(())
    }

    pub(crate) fn land_prepared(&mut self, worktree: u64, prepared: Result<Prepared, String>) {
        let method = self.config.landing;
        let Some(running) = self.landings.running.get_mut(&worktree) else {
            return;
        };
        match prepared {
            Err(reason) => self.landing_stopped(worktree, reason),
            Ok(Prepared::Conflict { head, name, paths }) => {
                self.request_status(worktree);
                self.landing_failed(
                    worktree,
                    Local {
                        state: State::Conflict,
                        head,
                        base: None,
                        detail: paths.join(", "),
                        failure: Some(landing::conflict_prompt(&name, &paths, false)),
                    },
                );
            }
            Ok(Prepared::Ready {
                head,
                tree,
                name,
                base,
            }) => {
                running.step = Step::Checking {
                    landing: git::landing::Landing {
                        head,
                        tree,
                        name,
                        base,
                        method,
                    },
                    ran: BTreeSet::new(),
                };
                self.request_status(worktree);
                self.check_landing(worktree);
            }
        }
    }

    /// The names of the checks a landing needs. `Err` when one cannot run.
    pub(crate) fn landing_checks(&self, worktree: u64) -> Result<Vec<String>, String> {
        self.worktree_checks(worktree)
            .into_iter()
            .filter(|check| check.land)
            .map(|check| self.gate_check(worktree, &check.name).map(|()| check.name))
            .collect()
    }

    /// Whether there are landing checks and all of them passed on `tree`.
    fn landing_passed(&self, worktree: u64, tree: &str) -> bool {
        let Ok(names) = self.landing_checks(worktree) else {
            return false;
        };
        if names.is_empty() {
            return false;
        }
        let runs = self.store.last_checks(worktree).unwrap_or_default();
        names.iter().all(|name| {
            runs.iter().any(|run| {
                &run.name == name
                    && run.outcome == Some(Outcome::Pass)
                    && on_source(run, Some(tree))
            })
        })
    }

    /// Runs the landing checks that have not passed on the landing's
    /// source, and goes on once all have.
    fn check_landing(&mut self, worktree: u64) {
        let Some((tree, head, ran)) =
            self.landings
                .running
                .get(&worktree)
                .and_then(|running| match &running.step {
                    Step::Checking { landing, ran } => {
                        Some((landing.tree.clone(), landing.head.clone(), ran.clone()))
                    }
                    _ => None,
                })
        else {
            return;
        };
        let names = match self.landing_checks(worktree) {
            Ok(names) => names,
            Err(reason) => {
                self.landing_stopped(worktree, reason);
                return;
            }
        };
        let runs = self.store.last_checks(worktree).unwrap_or_default();
        let mut waiting = false;
        for name in names {
            if self.check_running(worktree, &name).is_some()
                || self.checks_starting.contains(&(worktree, name.clone()))
            {
                waiting = true;
                continue;
            }
            let run = runs.iter().find(|run| run.name == name);
            match run.and_then(|run| Some((run, run.outcome?))) {
                Some((run, Outcome::Pass)) if on_source(run, Some(&tree)) => {}
                Some((run, outcome @ (Outcome::Fail | Outcome::TimedOut)))
                    if ran.contains(&name) =>
                {
                    let local = Local {
                        state: State::CiFailed,
                        head,
                        base: None,
                        detail: format!("check {name}: {}", outcome.name()),
                        failure: Some(failed_check(run)),
                    };
                    self.landing_failed(worktree, local);
                    return;
                }
                Some((_, outcome)) if ran.contains(&name) => {
                    let why = match outcome {
                        Outcome::Cancelled => format!("check {name} was cancelled"),
                        _ => format!("the source changed while check {name} ran"),
                    };
                    self.landing_stopped(worktree, why);
                    return;
                }
                _ => match self.start_check(worktree, &name) {
                    Ok(()) => {
                        if let Some(Step::Checking { ran, .. }) = self
                            .landings
                            .running
                            .get_mut(&worktree)
                            .map(|running| &mut running.step)
                        {
                            ran.insert(name);
                        }
                        waiting = true;
                    }
                    Err(reason) => {
                        self.landing_stopped(worktree, format!("check {name}: {reason}"));
                        return;
                    }
                },
            }
        }
        if waiting {
            self.landing_changed(worktree);
            return;
        }
        self.move_base(worktree);
    }

    /// Every check passed: the base moves, or a loop hears that the branch
    /// is ready.
    fn move_base(&mut self, worktree: u64) {
        let path = self.landing_path(worktree);
        let Some(running) = self.landings.running.get_mut(&worktree) else {
            return;
        };
        let Step::Checking { landing, .. } = std::mem::replace(&mut running.step, Step::Moving)
        else {
            return;
        };
        if let Goal::Ready(id) = running.goal {
            self.landings.running.remove(&worktree);
            self.landing_entry(worktree).local = Some(Local {
                state: State::Ready,
                head: landing.head,
                base: Some(landing.base),
                detail: String::new(),
                failure: None,
            });
            self.loop_ready(id, "ready to land");
            self.landing_changed(worktree);
            return;
        }
        let Some(path) = path else {
            return;
        };
        self.job(move || Done::Landed {
            worktree,
            landed: git::landing::land(&path, &landing).map_err(|error| format!("{error:#}")),
            push: git::landing::base_ahead(&path, &landing.name).map(|(remote, _)| remote),
            landing,
        });
        self.landing_changed(worktree);
    }

    pub(crate) fn land_moved(
        &mut self,
        worktree: u64,
        landing: git::landing::Landing,
        landed: Result<Landed, String>,
        push: Option<String>,
    ) {
        let commit = match landed {
            Ok(Landed::At(commit)) => commit,
            // Another commit is on the base: that source needs its checks.
            Ok(Landed::BaseMoved) => {
                let client = self
                    .landings
                    .running
                    .remove(&worktree)
                    .map_or(0, |running| running.client);
                let again = self.begin_landing(client, worktree, Goal::Land, Some(landing.head));
                if let Err(reason) = again {
                    self.refuse(client, reason);
                }
                return;
            }
            Err(reason) => {
                self.landing_stopped(worktree, reason);
                return;
            }
        };
        let client = self
            .landings
            .running
            .remove(&worktree)
            .map_or(0, |running| running.client);
        self.landing_entry(worktree).merged = Some(Merged {
            head: landing.head,
            how: format!("{} on {}", short(&commit), landing.name),
        });
        self.landing_changed(worktree);
        self.reply(
            client,
            FromDaemon::Landed {
                worktree,
                base: landing.name,
                commit,
                push,
            },
        );
        // The base moved for every worktree of the project.
        let project = self.worktrees.get(&worktree).map(|entry| entry.project);
        let all: Vec<u64> = self
            .worktrees
            .iter()
            .filter(|(_, entry)| Some(entry.project) == project)
            .map(|(id, _)| *id)
            .collect();
        for each in all {
            self.request_status(each);
        }
    }

    /// The landing found something to fix: the user's or the loop's turn.
    fn landing_failed(&mut self, worktree: u64, local: Local) {
        let Some(running) = self.landings.running.remove(&worktree) else {
            return;
        };
        let failure = local.failure.clone().unwrap_or_default();
        self.landing_entry(worktree).local = Some(local);
        if let Goal::Ready(id) = running.goal {
            self.loop_not_ready(id, failure);
        }
        self.landing_changed(worktree);
    }

    /// The landing could not go on. The base did not move.
    fn landing_stopped(&mut self, worktree: u64, reason: String) {
        let Some(running) = self.landings.running.remove(&worktree) else {
            return;
        };
        self.landing_entry(worktree).error = Some(reason.clone());
        match running.goal {
            Goal::Land => self.refuse(running.client, reason),
            Goal::Ready(id) => self.loop_stuck(id, reason),
        }
        self.landing_changed(worktree);
    }

    /// A check run ended: a landing that waits on it looks again.
    pub(crate) fn landing_check_ended(&mut self, worktree: u64) {
        self.check_landing(worktree);
        self.request_status(worktree);
        self.broadcast(FromDaemon::LandingMoved { worktree });
    }

    /// A check could not start.
    pub(crate) fn landing_check_failed(&mut self, worktree: u64, name: &str, reason: &str) {
        let waits = self.landings.running.get(&worktree).is_some_and(
            |running| matches!(&running.step, Step::Checking { ran, .. } if ran.contains(name)),
        );
        if waits {
            self.landing_stopped(worktree, format!("check {name}: {reason}"));
        }
    }

    pub(crate) fn fix_until_ready(&mut self, client: u64, worktree: u64, fix: Fix) {
        match self.new_ready_loop(client, worktree, fix) {
            Ok((id, note)) => self.reply(
                client,
                FromDaemon::LoopStarted {
                    id,
                    pane: None,
                    note,
                },
            ),
            Err(reason) => self.refuse(client, reason),
        }
        self.landing_changed(worktree);
    }

    /// What the pull request's last read means for the loop that waits for
    /// it: what to fix, that it is ready, or nothing yet.
    pub(crate) fn pull_verdict(&self, worktree: u64) -> Verdict {
        let Some(entry) = self.landings.entries.get(&worktree) else {
            return Verdict::Over("twyx watches no pull request here".to_owned());
        };
        let Some(pull) = &entry.pull else {
            return Verdict::Wait("the pull request".to_owned());
        };
        match pull.stage {
            Stage::Merged => return Verdict::Ready("the pull request merged"),
            Stage::Closed => return Verdict::Over("the pull request closed".to_owned()),
            Stage::Open if !entry.watching => {
                return Verdict::Over("the pull request is not watched any more".to_owned());
            }
            Stage::Open => {}
        }
        if entry.expected.is_some() {
            return Verdict::Wait("GitHub to show the new commits".to_owned());
        }
        let runs = pull.jobs.iter().any(|job| job.ci == Ci::Running);
        match pull.state(entry.settled()) {
            Some(State::Conflict) => Verdict::Fix(self.failure(worktree).unwrap_or_default()),
            // The step gets every failure, not only the first.
            Some(State::CiFailed) if !runs => {
                Verdict::Fix(self.failure(worktree).unwrap_or_default())
            }
            Some(State::Ready) => Verdict::Ready("ready to land"),
            Some(State::ChangesAsked) => {
                Verdict::Wait("the review: it asks for changes".to_owned())
            }
            Some(State::CiRunning | State::CiFailed) => Verdict::Wait("CI".to_owned()),
            Some(State::Merged) | None => Verdict::Wait(match pull.draft {
                true => "the draft to be ready for review".to_owned(),
                false => format!("GitHub: {}", pull.rules),
            }),
        }
    }

    /// The commit the pull request is at, as last read.
    pub(crate) fn pull_head(&self, worktree: u64) -> Option<String> {
        let entry = self.landings.entries.get(&worktree)?;
        Some(entry.pull.as_ref()?.head.clone())
    }
}

/// What a watched pull request means for the loop that fixes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Verdict {
    /// What it waits for.
    Wait(String),
    /// The next step's prompt.
    Fix(String),
    Ready(&'static str),
    /// It will never be ready.
    Over(String),
}

impl Running {
    fn word(&self) -> String {
        match &self.step {
            Step::Merging => "merging the base into the branch".to_owned(),
            Step::Checking { landing, .. } => {
                format!("running the checks on {}", short(&landing.head))
            }
            Step::Moving => "moving the base".to_owned(),
        }
    }
}

/// Whether a run's result is about this source.
fn on_source(run: &CheckRun, key: Option<&str>) -> bool {
    Some(run.key_after.as_deref().unwrap_or(&run.key_before)) == key
}

pub(crate) fn failed_check(run: &CheckRun) -> String {
    landing::check_prompt(
        &run.name,
        &run.command,
        run.outcome.map_or("", Outcome::name),
        &run.tail,
    )
}

/// The newest commit here that a merged pull request holds: HEAD, when the
/// pull request has all of it.
fn landed_head(worktree: &std::path::Path, pull: &PullRequest) -> anyhow::Result<String> {
    let mut landed = pull.head.clone();
    if !git::landing::has_commit(worktree, &landed)
        && let Some(known) = crate::github::commits(worktree, &pull.url)?
            .into_iter()
            .rev()
            .find(|oid| git::landing::has_commit(worktree, oid))
    {
        // GitHub's own commits on top, such as a merge of the base.
        landed = known;
    }
    if git::landing::has_commit(worktree, &landed)
        && git::landing::ahead_of(worktree, &landed)? == 0
    {
        return git::landing::commit_of(worktree, "HEAD");
    }
    Ok(landed)
}
