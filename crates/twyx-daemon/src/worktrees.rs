//! Projects and worktrees: open, list, create and remove, and each
//! worktree's branch and dirty state.
//!
//! Git runs on its own threads, never on the one that forwards frames. Each
//! job reports back as an event.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime};

use twyx_core::landing::Merged;
use twyx_core::pane::PaneId;
use twyx_core::task::{Item, Kind};
use twyx_core::tuning;
use twyx_protocol::client::{
    CommitInfo, FromDaemon, GitState, Overview, PaneState, ProjectInfo, RemovalPlan, WorktreeInfo,
};

use crate::daemon::{Daemon, Event};
use crate::git::{self, Found, WorktreeEntry};

#[derive(Debug, Clone)]
pub(crate) struct Project {
    pub git: bool,
    /// The common Git dir, or the directory.
    pub path: String,
    pub name: String,
    pub base_branch: Option<String>,
}

#[derive(Debug)]
pub(crate) struct Worktree {
    pub project: u64,
    pub path: String,
    pub admin: String,
    pub branch: Option<String>,
    pub git: Option<GitState>,
    pub error: Option<String>,
    pub refresh: Refresh,
    /// The first of its ports.
    pub port: Option<u16>,
}

/// One status run at a time per worktree; a request during a run asks for
/// one more after it.
#[derive(Debug, Default)]
pub(crate) struct Refresh {
    running: bool,
    again: bool,
    last: Option<Instant>,
    /// The modification times of HEAD and the index when the last read
    /// started.
    seen: Marks,
}

/// A removal the user confirmed, waiting for its panes to end.
#[derive(Debug)]
pub(crate) struct Removal {
    client: u64,
    worktree: u64,
    force: bool,
    panes: Vec<PaneId>,
    since: Instant,
    started: bool,
    delete: Option<Deletion>,
}

/// A plan the daemon offered, to be confirmed as it was.
#[derive(Debug)]
pub(crate) struct Plan {
    worktree: u64,
    force: bool,
    panes: Vec<PaneId>,
    deletion: Option<Deletion>,
}

/// The branch a confirmed removal may delete, and the unmerged commits the
/// prompt listed for it (Invariant 24).
#[derive(Debug, Clone)]
pub(crate) struct Deletion {
    branch: String,
    base: Option<String>,
    listed: Vec<String>,
    /// The commit up to which it landed.
    landed: Option<String>,
}

/// Deletes a removed worktree's branch: `-D` only when every unmerged
/// commit it has now was listed in the prompt, else `-d`.
fn delete_branch(main: &Path, deletion: &Deletion) -> Result<String, String> {
    let head = format!("refs/heads/{}", deletion.branch);
    let landed = deletion.landed.as_deref();
    let unmerged = match &deletion.base {
        Some(base) => git::unmerged(main, base, &head, landed).map_err(|error| message(&error))?,
        None => Vec::new(),
    };
    // Git does not know a branch that landed as other commits as merged.
    let force = (landed.is_some() || !unmerged.is_empty())
        && unmerged
            .iter()
            .all(|commit| deletion.listed.contains(&commit.oid));
    git::delete_branch(main, &deletion.branch, force)
        .map(|()| deletion.branch.clone())
        .map_err(|error| format!("the branch {} stays: {error:#}", deletion.branch))
}

/// An overview a command waits for: the projects to list and the
/// worktrees to read first.
#[derive(Debug)]
pub(crate) struct Waiting {
    pub client: u64,
    projects: BTreeSet<u64>,
    worktrees: BTreeSet<u64>,
}

/// What a Git job found.
#[derive(Debug)]
pub(crate) enum Done {
    Opened {
        client: u64,
        switch: bool,
        found: Result<(Found, Vec<WorktreeEntry>), String>,
    },
    Listed {
        project: u64,
        listed: Result<Vec<WorktreeEntry>, String>,
    },
    Status {
        worktree: u64,
        status: Result<git::Status, String>,
        against: Option<git::landing::Against>,
    },
    Added {
        client: u64,
        project: u64,
        path: PathBuf,
        listed: Result<Vec<WorktreeEntry>, String>,
        then: Option<Then>,
        /// The pull request the worktree has checked out.
        pull: Option<twyx_core::landing::PullRequest>,
    },
    Planned {
        client: u64,
        worktree: u64,
        findings: Result<Findings, String>,
    },
    Removed {
        client: u64,
        worktree: u64,
        result: Result<(), String>,
        branch: Option<Result<String, String>>,
    },
    Prepared {
        worktree: u64,
        report: twyx_protocol::client::SetupReport,
        script: Option<String>,
        after: crate::setup::After,
    },
    Reviewed {
        client: u64,
        review: twyx_protocol::client::ReviewInfo,
        shipped: Option<twyx_protocol::client::ShipReport>,
    },
    NotesMoved {
        client: u64,
        worktree: u64,
        moved: crate::notes::Moved,
    },
    NoteAnchored {
        client: u64,
        worktree: u64,
        /// The agent's pane, for a note of an agent.
        pane: Option<PaneId>,
        moved: crate::notes::Moved,
        note: Result<crate::store::SavedNote, String>,
    },
    ReviewBriefed {
        client: u64,
        worktree: u64,
        agent: String,
        brief: Result<crate::reviewers::Brief, String>,
    },
    ReviewEnded {
        pane: PaneId,
        /// The worktree's source key now.
        key: Option<String>,
    },
    Checks {
        client: u64,
        info: twyx_protocol::client::ChecksInfo,
    },
    CheckKeyed {
        client: u64,
        worktree: u64,
        check: twyx_core::check::Check,
        key: Result<String, String>,
    },
    CheckEnded {
        pane: PaneId,
        key: Result<String, String>,
    },
    ShipReady {
        client: u64,
        worktree: u64,
        argv: Result<Vec<String>, String>,
        after: crate::ship::After,
    },
    PullRead {
        client: u64,
        worktree: u64,
        read: Result<crate::landing::PullRead, String>,
    },
    LandingSeen {
        client: u64,
        worktree: u64,
        seen: Result<crate::landing::Seen, String>,
    },
    LandPrepared {
        worktree: u64,
        prepared: Result<git::landing::Prepared, String>,
    },
    Landed {
        worktree: u64,
        landing: git::landing::Landing,
        landed: Result<git::landing::Landed, String>,
        push: Option<String>,
    },
    TaskItems {
        client: u64,
        workspace: u64,
        items: Result<Vec<Item>, String>,
    },
    TaskItem {
        client: u64,
        reference: String,
        item: Result<Item, String>,
    },
    /// What a loop's step left to push.
    LoopCommitted {
        id: u64,
        report: Option<twyx_core::loops::Report>,
        push: Result<crate::loops::Commits, String>,
    },
    Files {
        client: u64,
        list: twyx_protocol::client::FileList,
    },
    Found {
        client: u64,
        found: twyx_protocol::client::FoundText,
    },
    Document {
        client: u64,
        document: twyx_protocol::client::DocumentText,
    },
    /// The source key a loop's gate checks decide on.
    LoopKeyed {
        id: u64,
        key: Result<String, String>,
    },
}

/// What follows a new worktree's setup.
#[derive(Debug)]
pub(crate) enum Then {
    /// Open a recipe, and switch to it or not.
    Recipe(Box<twyx_core::recipe::Recipe>, bool),
    /// Start a task's agent.
    Task(crate::tasks::Task),
}

#[derive(Debug)]
pub(crate) struct Findings {
    dirty: Vec<(String, String)>,
    unpushed: Vec<CommitInfo>,
    unpushed_total: u32,
    unmerged: Vec<CommitInfo>,
    base: Option<String>,
    landed: Option<Merged>,
}

fn message(error: &anyhow::Error) -> String {
    format!("{error:#}")
}

impl Daemon {
    pub(crate) fn job(&self, work: impl FnOnce() -> Done + Send + 'static) {
        let events = self.events.clone();
        crate::daemon::run_aside("twyx-daemon-git", move || {
            let _ = events.send(Event::Git(Box::new(work())));
        });
    }

    pub(crate) fn worktree_info(&self, id: u64) -> Option<WorktreeInfo> {
        let worktree = self.worktrees.get(&id)?;
        Some(WorktreeInfo {
            worktree: id,
            project: worktree.project,
            name: worktree.admin.clone(),
            path: worktree.path.clone(),
            branch: worktree.branch.clone(),
            git: worktree.git.clone(),
            error: worktree.error.clone(),
            workspace: self
                .workspaces
                .iter()
                .find(|(_, workspace)| workspace.worktree == Some(id))
                .map(|(id, _)| *id),
            landing: self.landing_state(id),
            port: worktree.port,
        })
    }

    /// The main worktree's directory of a Git project.
    pub(crate) fn main_path(&self, project: u64) -> Option<PathBuf> {
        let project = self.projects.get(&project)?;
        let common = Path::new(&project.path);
        self.worktrees
            .values()
            .filter(|worktree| {
                Path::new(&worktree.path)
                    .join(".git")
                    .canonicalize()
                    .ok()
                    .as_deref()
                    == Some(common)
            })
            .map(|worktree| PathBuf::from(&worktree.path))
            .next()
            .or_else(|| common.parent().map(Path::to_path_buf))
    }

    /// The known worktree a directory is in: the deepest one that holds it.
    pub(crate) fn worktree_at(&self, directory: &str) -> Option<u64> {
        let directory = Path::new(directory)
            .canonicalize()
            .unwrap_or_else(|_| PathBuf::from(directory));
        self.worktrees
            .iter()
            .filter(|(_, worktree)| directory.starts_with(&worktree.path))
            .max_by_key(|(_, worktree)| worktree.path.len())
            .map(|(id, _)| *id)
    }

    pub(crate) fn open(&mut self, client: u64, path: String, switch: bool) {
        self.job(move || {
            let found = git::discover(Path::new(&path)).and_then(|found| {
                let listed = match &found {
                    Found::Repository { toplevel, .. } => git::worktrees(toplevel)?,
                    Found::Directory(_) => Vec::new(),
                };
                Ok((found, listed))
            });
            Done::Opened {
                client,
                switch,
                found: found.map_err(|error| message(&error)),
            }
        });
    }

    pub(crate) fn git_done(&mut self, done: Done) {
        match done {
            Done::Opened {
                client,
                switch,
                found,
            } => match found.and_then(|(found, listed)| {
                self.opened(found, &listed).map_err(|error| message(&error))
            }) {
                Ok(workspace) => {
                    let shown = self.switch_for(client, workspace, switch);
                    self.reply(
                        client,
                        FromDaemon::Opened {
                            workspace,
                            client: shown,
                        },
                    );
                }
                Err(reason) => self.refuse(client, reason),
            },
            Done::Listed { project, listed } => {
                match listed {
                    Ok(listed) => {
                        if let Err(error) = self.sync(project, &listed) {
                            eprintln!("twyx daemon: {error:#}");
                        }
                    }
                    Err(reason) => {
                        for worktree in self.worktrees.values_mut() {
                            if worktree.project == project {
                                worktree.error = Some(reason.clone());
                            }
                        }
                    }
                }
                let worktrees: Vec<u64> = self
                    .worktrees
                    .iter()
                    .filter(|(_, worktree)| worktree.project == project)
                    .map(|(id, _)| *id)
                    .collect();
                for waiting in &mut self.waiting {
                    if waiting.projects.remove(&project) {
                        waiting.worktrees.extend(&worktrees);
                    }
                }
                for worktree in worktrees {
                    self.request_status(worktree);
                }
                self.answer_overviews();
            }
            Done::Status {
                worktree,
                status,
                against,
            } => self.status_done(worktree, status, against),
            Done::Added {
                client,
                project,
                path,
                listed,
                then,
                pull,
            } => {
                let added = listed
                    .and_then(|listed| self.sync(project, &listed).map_err(|e| message(&e)))
                    .and_then(|()| {
                        let path = path.canonicalize().unwrap_or(path);
                        let id = self
                            .worktrees
                            .iter()
                            .find(|(_, worktree)| Path::new(&worktree.path) == path)
                            .map(|(id, _)| *id)
                            .ok_or_else(|| {
                                format!("Git did not list the new worktree {}", path.display())
                            })?;
                        let workspace = self
                            .worktree_workspace(id)
                            .map_err(|error| message(&error))?;
                        Ok((id, workspace))
                    });
                match added {
                    Ok((id, _)) => {
                        if let Some(pull) = pull {
                            self.watch_started(id, pull);
                        }
                        if let Some(Then::Task(crate::tasks::Task {
                            closes: Some(issue),
                            ..
                        })) = &then
                        {
                            self.set_closes(id, issue.clone());
                        }
                        self.request_status(id);
                        self.prepare(id, crate::setup::After::Added { client, then });
                    }
                    Err(reason) => self.refuse(client, reason),
                }
            }
            Done::Planned {
                client,
                worktree,
                findings,
            } => self.planned(client, worktree, findings),
            Done::Removed {
                client,
                worktree,
                result,
                branch,
            } => {
                self.removals.retain(|removal| removal.worktree != worktree);
                match result {
                    Ok(()) => {
                        self.forget_worktree(worktree);
                        self.reply(client, FromDaemon::WorktreeRemoved { worktree, branch });
                    }
                    Err(reason) => self.refuse(client, reason),
                }
            }
            Done::Prepared {
                worktree,
                report,
                script,
                after,
            } => self.prepared(worktree, report, script, after),
            Done::Files { client, list } => self.reply(client, FromDaemon::Files(list)),
            Done::LoopKeyed { id, key } => self.loop_keyed(id, key),
            Done::Found { client, found } => self.reply(client, FromDaemon::Found(found)),
            Done::Document { client, document } => {
                self.reply(client, FromDaemon::Document(document));
            }
            Done::Reviewed {
                client,
                review,
                shipped,
            } => {
                if let Some(shipped) = shipped {
                    self.reply(client, FromDaemon::Shipped(shipped));
                }
                self.reply(client, FromDaemon::Review(review));
            }
            Done::NotesMoved {
                client,
                worktree,
                moved,
            } => self.notes_moved(client, worktree, &moved),
            Done::NoteAnchored {
                client,
                worktree,
                pane,
                moved,
                note,
            } => self.note_anchored(client, worktree, pane, &moved, note),
            Done::ReviewBriefed {
                client,
                worktree,
                agent,
                brief,
            } => self.review_briefed(client, worktree, agent, brief),
            Done::ReviewEnded { pane, key } => self.review_ended(pane, key),
            Done::Checks { client, info } => {
                self.reply(client, FromDaemon::Checks(info));
            }
            Done::CheckKeyed {
                client,
                worktree,
                check,
                key,
            } => self.check_keyed(client, worktree, check, key),
            Done::CheckEnded { pane, key } => self.end_check(pane, Some(key)),
            Done::ShipReady {
                client,
                worktree,
                argv,
                after,
            } => self.ship_ready(client, worktree, argv, after),
            Done::PullRead {
                client,
                worktree,
                read,
            } => self.pull_read(client, worktree, read),
            Done::LandingSeen {
                client,
                worktree,
                seen,
            } => self.landing_viewed(client, worktree, seen),
            Done::LandPrepared { worktree, prepared } => self.land_prepared(worktree, prepared),
            Done::Landed {
                worktree,
                landing,
                landed,
                push,
            } => self.land_moved(worktree, landing, landed, push),
            Done::TaskItems {
                client,
                workspace,
                items,
            } => self.reply(client, FromDaemon::TaskItems { workspace, items }),
            Done::TaskItem {
                client,
                reference,
                item,
            } => self.reply(
                client,
                FromDaemon::TaskItem {
                    reference,
                    item: item.map(Box::new),
                },
            ),
            Done::LoopCommitted { id, report, push } => self.loop_committed(id, report, push),
        }
    }

    /// Records what an open found and returns the workspace to show.
    fn opened(&mut self, found: Found, listed: &[WorktreeEntry]) -> anyhow::Result<u64> {
        match found {
            Found::Directory(directory) => {
                let directory = directory.to_string_lossy().into_owned();
                if self
                    .workspaces
                    .get(&self.default_workspace)
                    .is_some_and(|workspace| workspace.directory == directory)
                {
                    return Ok(self.default_workspace);
                }
                let name = base_name(&directory);
                let project = self.store.project(false, &directory, &name)?;
                self.projects.insert(
                    project,
                    Project {
                        git: false,
                        path: directory.clone(),
                        name: name.clone(),
                        base_branch: None,
                    },
                );
                self.ensure_workspace(&directory, &name, Some(project), None)
            }
            Found::Repository {
                common_dir,
                toplevel,
            } => {
                let path = common_dir.to_string_lossy().into_owned();
                let name = listed
                    .iter()
                    .find(|entry| entry.main)
                    .map(|entry| base_name(&entry.path.to_string_lossy()))
                    .unwrap_or_else(|| base_name(&path));
                let project = self.store.project(true, &path, &name)?;
                let base_branch = self
                    .projects
                    .get(&project)
                    .and_then(|project| project.base_branch.clone());
                self.projects.insert(
                    project,
                    Project {
                        git: true,
                        path,
                        name,
                        base_branch,
                    },
                );
                self.sync(project, listed)?;
                let worktree = self
                    .worktrees
                    .iter()
                    .find(|(_, worktree)| Path::new(&worktree.path) == toplevel)
                    .map(|(id, _)| *id)
                    .ok_or_else(|| {
                        anyhow::anyhow!("Git did not list the worktree at {}", toplevel.display())
                    })?;
                self.worktree_workspace(worktree)
            }
        }
    }

    /// The workspace of a worktree, made when it has none.
    pub(crate) fn worktree_workspace(&mut self, worktree: u64) -> anyhow::Result<u64> {
        let Some(entry) = self.worktrees.get(&worktree) else {
            anyhow::bail!("no worktree {worktree}");
        };
        let project = entry.project;
        let name = format!(
            "{}/{}",
            self.projects
                .get(&project)
                .map(|project| project.name.as_str())
                .unwrap_or_default(),
            entry.admin
        );
        let directory = entry.path.clone();
        self.ensure_workspace(&directory, &name, Some(project), Some(worktree))
    }

    /// Makes the worktrees of a project match what Git listed. A worktree
    /// Git no longer lists is forgotten: its workspace goes when it has no
    /// tabs, and stays without a worktree when it has some.
    fn sync(&mut self, project: u64, listed: &[WorktreeEntry]) -> anyhow::Result<()> {
        let mut live = BTreeSet::new();
        for entry in listed.iter().filter(|entry| !entry.prunable) {
            let path = entry.path.to_string_lossy().into_owned();
            let id = self
                .store
                .worktree(project, &path, &entry.admin, entry.branch.as_deref())?;
            live.insert(id);
            let worktree = self.worktrees.entry(id).or_insert_with(|| Worktree {
                project,
                path: path.clone(),
                admin: entry.admin.clone(),
                branch: entry.branch.clone(),
                git: None,
                error: None,
                refresh: Refresh::default(),
                port: None,
            });
            worktree.project = project;
            worktree.admin = entry.admin.clone();
            worktree.branch = entry.branch.clone();
            let workspace = self
                .workspaces
                .iter()
                .find(|(_, workspace)| workspace.directory == path)
                .map(|(id, _)| *id);
            // A worktree made again at a known directory gets its workspace back.
            if let Some(workspace) = workspace
                && self.workspaces.get(&workspace).and_then(|w| w.worktree) != Some(id)
            {
                self.worktree_workspace(id)?;
            }
        }
        // Review refs of worktrees made and removed outside twyx go too.
        if let Some(main) = self.main_path(project) {
            let names: Vec<String> = listed
                .iter()
                .filter(|entry| !entry.prunable)
                .map(|entry| entry.admin.clone())
                .collect();
            crate::daemon::run_aside("twyx-daemon-prune", move || {
                if let Err(error) = git::review::prune_refs(&main, &names) {
                    eprintln!("twyx daemon: {error:#}");
                }
            });
        }
        let gone: Vec<u64> = self
            .worktrees
            .iter()
            .filter(|(id, worktree)| worktree.project == project && !live.contains(id))
            .map(|(id, _)| *id)
            .collect();
        for worktree in gone {
            self.forget_worktree(worktree);
        }
        self.assign_ports();
        Ok(())
    }

    pub(crate) fn overview(&mut self, client: u64, refresh: bool) {
        if !refresh {
            self.reply(client, FromDaemon::Overview(self.overview_now()));
            return;
        }
        let projects: Vec<(u64, PathBuf)> = self
            .projects
            .keys()
            .filter_map(|id| Some((*id, self.main_path(*id)?)))
            .filter(|(id, _)| self.projects.get(id).is_some_and(|project| project.git))
            .collect();
        self.waiting.push(Waiting {
            client,
            projects: projects.iter().map(|(id, _)| *id).collect(),
            worktrees: BTreeSet::new(),
        });
        for (project, main) in projects {
            self.job(move || Done::Listed {
                project,
                listed: git::worktrees(&main).map_err(|error| message(&error)),
            });
        }
        self.answer_overviews();
    }

    /// Sends the overview to the clients that watch it, when it changed.
    pub(crate) fn send_overview(&mut self) {
        if !self.clients.values().any(|client| client.watching) {
            return;
        }
        let overview = self.overview_now();
        if self.overview.as_ref() == Some(&overview) {
            return;
        }
        for client in self.clients.values().filter(|client| client.watching) {
            self.post(&client.out, FromDaemon::Overview(overview.clone()));
        }
        self.overview = Some(overview);
    }

    pub(crate) fn overview_now(&self) -> Overview {
        Overview {
            projects: self
                .projects
                .iter()
                .map(|(id, project)| ProjectInfo {
                    project: *id,
                    name: project.name.clone(),
                    path: project.path.clone(),
                    git: project.git,
                    worktrees: self
                        .worktrees
                        .iter()
                        .filter(|(_, worktree)| worktree.project == *id)
                        .filter_map(|(worktree, _)| self.worktree_info(*worktree))
                        .collect(),
                })
                .collect(),
            workspaces: self.workspace_summaries(),
        }
    }

    fn answer_overviews(&mut self) {
        let (ready, waiting): (Vec<Waiting>, Vec<Waiting>) = std::mem::take(&mut self.waiting)
            .into_iter()
            .partition(|waiting| waiting.projects.is_empty() && waiting.worktrees.is_empty());
        self.waiting = waiting;
        for waiting in ready {
            self.reply(waiting.client, FromDaemon::Overview(self.overview_now()));
        }
    }

    /// Reads a worktree's status, or asks for one more read after the
    /// running one.
    pub(crate) fn request_status(&mut self, id: u64) {
        let Some(worktree) = self.worktrees.get_mut(&id) else {
            return;
        };
        if worktree.refresh.running {
            worktree.refresh.again = true;
            return;
        }
        worktree.refresh.running = true;
        worktree.refresh.last = Some(Instant::now());
        let path = PathBuf::from(&worktree.path);
        worktree.refresh.seen = marks(&path);
        let wanted = self.wanted_base(id);
        let known = self.landings.against.get(&id).cloned();
        self.job(move || {
            let status = git::status(&path);
            let against = status.as_ref().ok().and_then(|status| {
                let branch = status.branch.as_deref()?;
                git::landing::against(&path, branch, &status.head, wanted.as_deref(), known)
                    .ok()
                    .flatten()
            });
            Done::Status {
                worktree: id,
                status: status.map_err(|error| message(&error)),
                against,
            }
        });
    }

    fn status_done(
        &mut self,
        id: u64,
        status: Result<git::Status, String>,
        against: Option<git::landing::Against>,
    ) {
        if let Ok(status) = &status {
            self.landing_seen(
                id,
                status.branch.as_deref(),
                status.changes.is_empty(),
                against,
            );
        }
        let Some(worktree) = self.worktrees.get_mut(&id) else {
            return;
        };
        worktree.refresh.running = false;
        let before = (
            worktree.git.clone(),
            worktree.error.clone(),
            worktree.branch.clone(),
        );
        match status {
            Ok(status) => {
                worktree.git = Some(GitState {
                    branch: status.branch.clone(),
                    upstream: status.upstream.clone(),
                    ahead: status.ahead,
                    behind: status.behind,
                    changed: status.changes.len() as u32,
                });
                worktree.error = None;
                worktree.branch = status.branch;
            }
            Err(reason) => worktree.error = Some(reason),
        }
        let again = std::mem::take(&mut worktree.refresh.again);
        let branch = worktree.branch.clone();
        let changed = before != (worktree.git.clone(), worktree.error.clone(), branch.clone());
        if before.2 != branch
            && let Err(error) = self.store.set_branch(id, branch.as_deref())
        {
            eprintln!("twyx daemon: {error:#}");
        }
        if changed {
            self.broadcast_worktree(id);
        }
        if again {
            self.request_status(id);
            return;
        }
        for waiting in &mut self.waiting {
            waiting.worktrees.remove(&id);
        }
        self.answer_overviews();
    }

    /// Looks at the worktrees clients show: a changed HEAD or index, or a
    /// status older than the interval, reads the status again. Also ends
    /// removals whose panes would not end.
    pub(crate) fn tick(&mut self) {
        let sidebar = self
            .clients
            .values()
            .any(|client| client.interactive && client.sidebar);
        let shown: BTreeSet<u64> = if sidebar {
            self.worktrees.keys().copied().collect()
        } else {
            self.clients
                .values()
                .filter(|client| client.interactive)
                .filter_map(|client| self.workspaces.get(&client.workspace)?.worktree)
                .chain(self.landings.watched())
                .collect()
        };
        let mut stale = Vec::new();
        for id in shown {
            let Some(worktree) = self.worktrees.get_mut(&id) else {
                continue;
            };
            let moved = marks(Path::new(&worktree.path)) != worktree.refresh.seen;
            let old = worktree
                .refresh
                .last
                .is_none_or(|last| last.elapsed() >= tuning::GIT_STATUS_INTERVAL);
            if moved || old {
                stale.push(id);
            }
        }
        for id in stale {
            self.request_status(id);
        }
        self.advance_removals();
        self.read_pulls();
    }

    pub(crate) fn new_worktree(
        &mut self,
        client: u64,
        project: u64,
        branch: String,
        start: Option<String>,
        then: Option<Then>,
    ) {
        let Some(entry) = self.projects.get(&project).filter(|project| project.git) else {
            self.refuse(client, format!("project {project} is not a Git repository"));
            return;
        };
        let base_branch = entry.base_branch.clone();
        let Some(main) = self.main_path(project) else {
            self.refuse(client, format!("project {project} has no main worktree"));
            return;
        };
        let path = match worktree_path(self.config.worktree_location.as_deref(), &main, &branch) {
            Ok(path) => path,
            Err(reason) => {
                self.refuse(client, reason);
                return;
            }
        };
        // Two `git worktree add` at once in one repository can each read
        // the other's half-written admin directory.
        let lock = std::sync::Arc::clone(
            self.add_locks
                .entry(project)
                .or_insert_with(|| std::sync::Arc::new(std::sync::Mutex::new(()))),
        );
        self.job(move || {
            let _one_at_a_time = lock.lock();
            let added = (|| {
                git::check_branch_name(&main, &branch)?;
                let start = match start {
                    Some(start) => start,
                    None => git::base_branch(&main, base_branch.as_deref())
                        .unwrap_or_else(|| "HEAD".to_owned()),
                };
                git::add_worktree(&main, &path, &branch, &start)?;
                git::worktrees(&main)
            })();
            Done::Added {
                client,
                project,
                path,
                listed: added.map_err(|error| message(&error)),
                then,
                pull: None,
            }
        });
    }

    /// Makes a worktree with a pull request's branch, and starts the task
    /// there.
    pub(crate) fn new_pull_worktree(
        &mut self,
        client: u64,
        project: u64,
        reference: String,
        mut task: crate::tasks::Task,
    ) {
        let Some(main) = self.main_path(project) else {
            self.refuse(client, format!("project {project} has no main worktree"));
            return;
        };
        let location = self.config.worktree_location.clone();
        let lock = std::sync::Arc::clone(
            self.add_locks
                .entry(project)
                .or_insert_with(|| std::sync::Arc::new(std::sync::Mutex::new(()))),
        );
        self.job(move || {
            let mut path = PathBuf::new();
            let added = (|| {
                let item = crate::github::item(&main, &reference)?;
                let Some(head) = item.branch.filter(|_| item.kind == Kind::Pull) else {
                    anyhow::bail!("#{} is an issue, not a pull request", item.number);
                };
                // A branch of another repository can have the name of one
                // here that is something else.
                let own = format!("pr-{}", item.number);
                let name = if item.fork { &own } else { &head };
                path = worktree_path(location.as_deref(), &main, name)
                    .map_err(|reason| anyhow::anyhow!(reason))?;
                let taken = item.fork && git::has_branch(&main, &head);
                let _one_at_a_time = lock.lock();
                git::add_detached(&main, &path)?;
                let checked = crate::github::checkout(&path, &item.url, taken.then_some(&*own))
                    .and_then(|()| git::ship::branch(&path));
                match checked {
                    Ok(branch) => task.branch = branch,
                    Err(error) => {
                        // It holds nothing but the base's files.
                        let _ = git::remove_worktree(&main, &path, true);
                        return Err(error);
                    }
                }
                let pull = crate::github::view(&path, Some(&item.url))?;
                anyhow::Ok((git::worktrees(&main)?, pull))
            })();
            let (listed, pull) = match added {
                Ok((listed, pull)) => (Ok(listed), Some(pull)),
                Err(error) => (Err(message(&error)), None),
            };
            Done::Added {
                client,
                project,
                path,
                listed,
                then: Some(Then::Task(task)),
                pull,
            }
        });
    }

    pub(crate) fn plan_removal(&mut self, client: u64, worktree: u64) {
        let Some(entry) = self.worktrees.get(&worktree) else {
            self.refuse(client, format!("no worktree {worktree}"));
            return;
        };
        if self.main_path(entry.project).as_deref() == Some(Path::new(&entry.path)) {
            self.refuse(client, "the main worktree cannot be removed".to_owned());
            return;
        }
        let path = PathBuf::from(&entry.path);
        let base_branch = self.wanted_base(worktree);
        let landed = self.landed(worktree);
        self.job(move || {
            let findings = (|| {
                if !path.is_dir() {
                    return Ok(Findings {
                        dirty: Vec::new(),
                        unpushed: Vec::new(),
                        unpushed_total: 0,
                        unmerged: Vec::new(),
                        base: None,
                        landed: None,
                    });
                }
                let landed = landed.filter(|landed| git::landing::has_commit(&path, &landed.head));
                let head = landed.as_ref().map(|landed| landed.head.as_str());
                let status = git::status(&path)?;
                let commits = |commits: Vec<git::Commit>| {
                    commits
                        .into_iter()
                        .map(|commit| CommitInfo {
                            oid: commit.oid,
                            subject: commit.subject,
                        })
                        .collect()
                };
                let (unpushed, unpushed_total) =
                    git::unpushed(&path, tuning::PROMPT_COMMITS, head)?;
                let base = git::base_branch(&path, base_branch.as_deref());
                let unmerged = match &base {
                    Some(base) => commits(git::unmerged(&path, base, "HEAD", head)?),
                    None => Vec::new(),
                };
                anyhow::Ok(Findings {
                    dirty: status
                        .changes
                        .into_iter()
                        .map(|change| (change.code, change.path))
                        .collect(),
                    unpushed: commits(unpushed),
                    unpushed_total,
                    unmerged,
                    base,
                    landed,
                })
            })();
            Done::Planned {
                client,
                worktree,
                findings: findings.map_err(|error| message(&error)),
            }
        });
    }

    /// The live panes a removal kills: those spawned in the worktree and
    /// those in its workspace.
    fn removal_panes(&self, worktree: u64) -> Vec<PaneId> {
        let workspace = self
            .workspaces
            .iter()
            .find(|(_, workspace)| workspace.worktree == Some(worktree))
            .map(|(id, _)| *id);
        self.panes
            .iter()
            .filter(|(_, pane)| pane.state == PaneState::Running && pane.link.is_some())
            .filter(|(_, pane)| {
                pane.spawn_worktree == Some(worktree) || Some(pane.workspace) == workspace
            })
            .map(|(id, _)| *id)
            .collect()
    }

    fn planned(&mut self, client: u64, worktree: u64, findings: Result<Findings, String>) {
        let findings = match findings {
            Ok(findings) => findings,
            Err(reason) => {
                self.refuse(client, reason);
                return;
            }
        };
        let Some(info) = self.worktree_info(worktree) else {
            self.refuse(client, format!("no worktree {worktree}"));
            return;
        };
        let panes = self.removal_panes(worktree);
        let branch = info
            .git
            .as_ref()
            .map_or(info.branch.clone(), |git| git.branch.clone());
        self.plans.retain(|_, plan| plan.worktree != worktree);
        self.next_plan += 1;
        let id = self.next_plan;
        self.plans.insert(
            id,
            Plan {
                worktree,
                force: !findings.dirty.is_empty(),
                panes: panes.clone(),
                deletion: branch.clone().map(|branch| Deletion {
                    branch,
                    base: findings.base.clone(),
                    listed: findings
                        .unmerged
                        .iter()
                        .map(|commit| commit.oid.clone())
                        .collect(),
                    landed: findings.landed.as_ref().map(|landed| landed.head.clone()),
                }),
            },
        );
        let panes = panes
            .iter()
            .filter_map(|pane| Some(self.pane_info(*pane, self.panes.get(pane)?)))
            .collect();
        self.reply(
            client,
            FromDaemon::RemovalPlan(RemovalPlan {
                plan: id,
                worktree: info,
                dirty: findings.dirty,
                unpushed: findings.unpushed,
                unpushed_total: findings.unpushed_total,
                unmerged: findings.unmerged,
                base: findings.base,
                landed: findings.landed,
                branch,
                panes,
            }),
        );
    }

    /// Removes a worktree as its plan listed it. A live pane the plan did
    /// not list stops the removal (Invariant 20); the listed ones are
    /// killed, and Git runs once they have ended.
    pub(crate) fn remove_worktree(&mut self, client: u64, plan: u64, delete_branch: bool) {
        let Some(plan) = self.plans.remove(&plan) else {
            self.refuse(
                client,
                "that removal plan is unknown or used; ask again".to_owned(),
            );
            return;
        };
        if !self.worktrees.contains_key(&plan.worktree) {
            self.refuse(client, format!("no worktree {}", plan.worktree));
            return;
        }
        if delete_branch && plan.deletion.is_none() {
            self.refuse(
                client,
                "the worktree's HEAD is detached: no branch to delete".to_owned(),
            );
            return;
        }
        let panes = self.removal_panes(plan.worktree);
        if let Some(pane) = panes.iter().find(|pane| !plan.panes.contains(pane)) {
            self.refuse(
                client,
                format!("pane {pane} started in the worktree after the prompt; ask again"),
            );
            return;
        }
        let workspace = self
            .workspaces
            .iter()
            .find(|(_, workspace)| workspace.worktree == Some(plan.worktree))
            .map(|(id, _)| *id);
        if let Some(workspace) = workspace {
            self.evacuate(workspace);
            for tab in self.workspace_tabs(workspace) {
                self.close_tab(tab);
            }
        }
        for pane in &plan.panes {
            match self.leaf_of(*pane) {
                Some((tab, leaf)) => self.close_leaf(tab, leaf.id),
                None => self.end_pane(*pane),
            }
        }
        self.removals.push(Removal {
            client,
            worktree: plan.worktree,
            force: plan.force,
            panes: plan.panes,
            since: Instant::now(),
            started: false,
            delete: plan.deletion.filter(|_| delete_branch),
        });
        self.advance_removals();
    }

    /// Starts Git for each removal whose panes have all ended, and gives up
    /// on one whose panes would not end.
    pub(crate) fn advance_removals(&mut self) {
        let mut start = Vec::new();
        let mut stuck = Vec::new();
        for removal in &mut self.removals {
            if removal.started {
                continue;
            }
            let alive: Vec<PaneId> = removal
                .panes
                .iter()
                .filter(|pane| self.closing.contains_key(pane) || self.panes.contains_key(pane))
                .copied()
                .collect();
            if alive.is_empty() {
                removal.started = true;
                start.push((
                    removal.client,
                    removal.worktree,
                    removal.force,
                    removal.delete.clone(),
                ));
            } else if removal.since.elapsed() >= tuning::REMOVAL_KILL_WAIT {
                stuck.push((removal.client, removal.worktree, alive));
            }
        }
        for (client, worktree, alive) in stuck {
            self.removals.retain(|removal| removal.worktree != worktree);
            let alive: Vec<String> = alive.iter().map(ToString::to_string).collect();
            self.refuse(
                client,
                format!("panes {} did not end; the worktree stays", alive.join(", ")),
            );
        }
        for (client, worktree, force, delete) in start {
            let Some(entry) = self.worktrees.get(&worktree) else {
                continue;
            };
            let path = PathBuf::from(&entry.path);
            let admin = entry.admin.clone();
            let Some(main) = self.main_path(entry.project) else {
                continue;
            };
            self.job(move || {
                let result = git::remove_worktree(&main, &path, force).map_err(|e| message(&e));
                // Invariant 12: the review state goes with its worktree.
                if result.is_ok()
                    && let Err(error) = git::review::delete_ref(&main, &admin)
                {
                    eprintln!("twyx daemon: {error:#}");
                }
                // The branch goes only with the worktree.
                let branch = match (&result, delete) {
                    (Ok(()), Some(deletion)) => Some(delete_branch(&main, &deletion)),
                    _ => None,
                };
                Done::Removed {
                    client,
                    worktree,
                    result,
                    branch,
                }
            });
        }
    }

    /// Forgets a removed worktree and deletes its empty workspace.
    fn forget_worktree(&mut self, worktree: u64) {
        if let Err(error) = self.store.remove_worktree(worktree) {
            eprintln!("twyx daemon: {error:#}");
        }
        self.forget_landing(worktree);
        self.worktrees.remove(&worktree);
        // Its review leaves have nothing left to show.
        for (_, tab) in &mut self.tabs {
            for leaf in tab.layout.leaves() {
                if leaf.content == twyx_core::layout::Content::Review(worktree) {
                    tab.layout.remove(leaf.id);
                }
            }
        }
        let empty: Vec<u64> = self
            .tabs
            .iter()
            .filter(|(_, tab)| tab.layout.is_empty())
            .map(|(id, _)| *id)
            .collect();
        for tab in empty {
            self.drop_empty_tab(tab);
        }
        let workspaces: Vec<u64> = self
            .workspaces
            .iter()
            .filter(|(_, workspace)| workspace.worktree == Some(worktree))
            .map(|(id, _)| *id)
            .collect();
        for workspace in workspaces {
            if !self.workspace_tabs(workspace).is_empty() {
                if let Some(entry) = self.workspaces.get_mut(&workspace) {
                    entry.worktree = None;
                }
                continue;
            }
            self.evacuate(workspace);
            self.workspaces.remove(&workspace);
            if let Err(error) = self.store.delete_workspace(workspace) {
                eprintln!("twyx daemon: {error:#}");
            }
        }
        self.broadcast_workspace();
    }

    pub(crate) fn reply(&self, client: u64, message: FromDaemon) {
        if let Some(client) = self.client(client) {
            self.post(&client.out, message);
        }
    }

    /// Restores the projects and worktrees the last daemon wrote.
    pub(crate) fn restore_projects(
        &mut self,
        projects: Vec<crate::store::SavedProject>,
        worktrees: Vec<crate::store::SavedWorktree>,
    ) {
        for project in projects {
            self.projects.insert(
                project.id,
                Project {
                    git: project.git,
                    path: project.path,
                    name: project.name,
                    base_branch: project.base_branch,
                },
            );
        }
        for worktree in worktrees {
            self.worktrees.insert(
                worktree.id,
                Worktree {
                    project: worktree.project,
                    path: worktree.path,
                    admin: worktree.admin,
                    branch: worktree.branch,
                    git: None,
                    error: None,
                    refresh: Refresh::default(),
                    port: worktree.port,
                },
            );
        }
    }
}

/// Where a new worktree goes: the config's location with `{parent}`,
/// `{repo}` and `{branch}` filled in, else
/// `<repo parent>/<repo name>.worktrees/<branch>`.
fn worktree_path(location: Option<&str>, main: &Path, branch: &str) -> Result<PathBuf, String> {
    let repo = main
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let parent = main
        .parent()
        .map(|parent| parent.to_string_lossy().into_owned())
        .unwrap_or_default();
    let template = location.unwrap_or("{parent}/{repo}.worktrees/{branch}");
    let filled = template
        .replace("{parent}", &parent)
        .replace("{repo}", &repo)
        .replace("{branch}", branch);
    let filled = match filled.strip_prefix("~/") {
        Some(rest) => match std::env::var_os("HOME") {
            Some(home) => Path::new(&home).join(rest),
            None => return Err("the worktree location starts with ~ and HOME is not set".into()),
        },
        None => PathBuf::from(filled),
    };
    if !filled.is_absolute() {
        return Err(format!(
            "the worktree location {} is not an absolute path",
            filled.display()
        ));
    }
    if filled.exists() {
        return Err(format!("{} already exists", filled.display()));
    }
    Ok(filled)
}

/// The modification times of a worktree's HEAD and index.
type Marks = (Option<SystemTime>, Option<SystemTime>);

fn marks(worktree: &Path) -> Marks {
    let gitdir = git_dir(worktree);
    let modified = |name: &str| {
        gitdir
            .as_ref()
            .and_then(|dir| std::fs::metadata(dir.join(name)).ok())
            .and_then(|metadata| metadata.modified().ok())
    };
    (modified("HEAD"), modified("index"))
}

/// A worktree's own Git dir: `.git` itself, or where its `.git` file points.
fn git_dir(worktree: &Path) -> Option<PathBuf> {
    let dot_git = worktree.join(".git");
    if dot_git.is_dir() {
        return Some(dot_git);
    }
    let text = std::fs::read_to_string(&dot_git).ok()?;
    let target = PathBuf::from(text.trim().strip_prefix("gitdir:")?.trim());
    Some(if target.is_absolute() {
        target
    } else {
        worktree.join(target)
    })
}

fn base_name(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_owned())
}

/// Plans by id, for the daemon.
pub(crate) type Plans = BTreeMap<u64, Plan>;

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn worktrees_go_next_to_the_repository_unless_config_says_otherwise() {
        let main = Path::new("/src/twyx");
        assert_eq!(
            worktree_path(None, main, "fix/login").unwrap(),
            PathBuf::from("/src/twyx.worktrees/fix/login")
        );
        assert_eq!(
            worktree_path(Some("/wt/{repo}-{branch}"), main, "x").unwrap(),
            PathBuf::from("/wt/twyx-x")
        );
        assert!(worktree_path(Some("rel/{branch}"), main, "x").is_err());
    }
}
