//! Review requests: each runs as a background job, one at a time per
//! worktree and in the order sent, since they share its review index and a
//! marking must land before the staging that follows it.

use std::sync::mpsc;

use twyx_core::layout::Content;
use twyx_protocol::client::{IndexState, ReviewFile, ReviewInfo, Reviewed, ShipReport};

use crate::daemon::{Daemon, Event};
use crate::git;
use crate::worktrees::Done;

pub(crate) type Job = Box<dyn FnOnce() -> Done + Send>;

impl Daemon {
    /// Shows the review leaf of a worktree to the client: the one its
    /// workspace has, or a new one in a tab of its own.
    pub(crate) fn open_review(&mut self, client: u64, worktree: Option<u64>) {
        let worktree = worktree.or_else(|| {
            let workspace = self.client_workspace(client);
            self.workspaces.get(&workspace)?.worktree
        });
        let Some(worktree) = worktree.filter(|worktree| self.worktrees.contains_key(worktree))
        else {
            self.refuse(client, "not in a Git worktree".to_owned());
            return;
        };
        self.review_seen(worktree);
        let workspace = match self.worktree_workspace(worktree) {
            Ok(workspace) => workspace,
            Err(error) => {
                self.refuse(client, format!("{error:#}"));
                return;
            }
        };
        let existing = self.workspace_tabs(workspace).into_iter().find_map(|tab| {
            self.tab(tab)?
                .layout
                .leaves()
                .into_iter()
                .find(|leaf| leaf.content == Content::Review(worktree))
                .map(|leaf| leaf.id)
        });
        let leaf = match existing {
            Some(leaf) => leaf,
            None => {
                let Some(tab) = self.add_tab(workspace, "review".to_owned()) else {
                    self.refuse(client, "could not record a new tab".to_owned());
                    return;
                };
                let leaf = self.new_review_leaf(worktree);
                let id = leaf.id;
                if let Some(entry) = self.tab_mut(tab) {
                    entry.layout.split(None, leaf, twyx_core::layout::Axis::Row);
                    entry.focus = Some(id);
                }
                id
            }
        };
        self.show_leaf(client, workspace, leaf);
    }

    /// What a job on a worktree's review needs: its path, its name and the
    /// project's base branch.
    pub(crate) fn review_place(
        &self,
        worktree: u64,
    ) -> Option<(std::path::PathBuf, String, Option<String>)> {
        let entry = self.worktrees.get(&worktree)?;
        Some((
            std::path::PathBuf::from(&entry.path),
            entry.admin.clone(),
            self.projects
                .get(&entry.project)
                .and_then(|project| project.base_branch.clone()),
        ))
    }

    /// Sends a worktree's review, after `change`.
    pub(crate) fn review(&mut self, client: u64, worktree: u64, change: Option<Change>) {
        let Some((path, name, base_branch)) = self.review_place(worktree) else {
            self.refuse(client, format!("no worktree {worktree}"));
            return;
        };
        let job: Job = Box::new(move || {
            let (failed, shipped) = match change {
                Some(change) => apply(&path, &name, base_branch.as_deref(), worktree, change),
                None => (None, None),
            };
            let mut review = match git::review::state(&path, &name, base_branch.as_deref()) {
                Ok(state) => info(worktree, state, git::ship::index_paths(&path).ok()),
                Err(error) => ReviewInfo {
                    worktree,
                    base_ref: String::new(),
                    base: String::new(),
                    files: Vec::new(),
                    error: Some(format!("{error:#}")),
                },
            };
            if let Some(error) = failed {
                review.error = Some(format!("{error:#}"));
            }
            Done::Reviewed {
                client,
                review,
                shipped,
            }
        });
        self.review_job(worktree, job);
    }

    /// Runs a job on a worktree's review index: one at a time and in order,
    /// on a thread of their own.
    pub(crate) fn review_job(&mut self, worktree: u64, job: Job) {
        if !self.review_queues.contains_key(&worktree) {
            let (queue, jobs) = mpsc::channel::<Job>();
            let events = self.events.clone();
            let started = std::thread::Builder::new()
                .name("twyx-daemon-review".to_owned())
                .spawn(move || {
                    for job in jobs {
                        let _ = events.send(Event::Git(Box::new(job())));
                    }
                });
            match started {
                Ok(_) => {
                    self.review_queues.insert(worktree, queue);
                }
                // Without a thread this review runs here; the next one
                // tries to start the thread again.
                Err(error) => {
                    eprintln!(
                        "twyx daemon: start a thread for the review of worktree {worktree}, so it runs on the daemon's own: {error}"
                    );
                    let _ = self.events.send(Event::Git(Box::new(job())));
                    return;
                }
            }
        }
        if let Some(queue) = self.review_queues.get(&worktree) {
            let _ = queue.send(job);
        }
    }
}

/// A change to make before a review is read.
#[derive(Debug)]
pub(crate) enum Change {
    /// Mark a file's hunks reviewed, or all of it.
    Mark(String, Option<Vec<u64>>),
    /// Stage or unstage a file's hunks, a file, or everything.
    Stage {
        path: Option<String>,
        hunks: Option<Vec<u64>>,
        unstage: bool,
    },
    /// Stage the files whose changes are all reviewed.
    StageReviewed,
}

/// Makes `change`: a marking that failed, or what a staging step ran.
fn apply(
    path: &std::path::Path,
    name: &str,
    base_branch: Option<&str>,
    worktree: u64,
    change: Change,
) -> (Option<anyhow::Error>, Option<ShipReport>) {
    let staged = match change {
        Change::Mark(file, hunks) => {
            return (
                git::review::mark(path, name, base_branch, &file, hunks.as_deref()).err(),
                None,
            );
        }
        Change::Stage {
            path: Some(file),
            hunks: Some(hunks),
            unstage,
        } => git::review::state(path, name, base_branch).and_then(|state| {
            let chosen: Vec<_> = state
                .unreviewed
                .iter()
                .filter(|diff| diff.path == file)
                .flat_map(|diff| &diff.hunks)
                .filter(|hunk| hunks.contains(&hunk.id()))
                .cloned()
                .collect();
            if chosen.is_empty() {
                anyhow::bail!("those hunks of {file} changed; look again");
            }
            git::ship::stage_hunks(path, &file, &chosen, unstage)
        }),
        Change::Stage {
            path: file,
            unstage,
            ..
        } => git::ship::stage_paths(path, &file.into_iter().collect::<Vec<_>>(), unstage),
        Change::StageReviewed => git::review::state(path, name, base_branch).and_then(|state| {
            let done: Vec<String> = state
                .reviewed
                .into_iter()
                .filter(|file| !state.unreviewed.iter().any(|diff| &diff.path == file))
                .collect();
            if done.is_empty() {
                anyhow::bail!("no file has all its changes reviewed");
            }
            git::ship::stage_paths(path, &done, false)
        }),
    };
    let report = match staged {
        Ok(shown) => ShipReport {
            worktree,
            command: shown.command,
            output: shown.output,
            result: Some(Ok(())),
            pane: None,
        },
        Err(error) => ShipReport {
            worktree,
            command: String::new(),
            output: String::new(),
            result: Some(Err(format!("{error:#}"))),
            pane: None,
        },
    };
    (None, Some(report))
}

fn index_state(
    path: &str,
    paths: Option<&(
        std::collections::BTreeSet<String>,
        std::collections::BTreeSet<String>,
    )>,
) -> IndexState {
    let Some((staged, unstaged)) = paths else {
        return IndexState::Unstaged;
    };
    match (staged.contains(path), unstaged.contains(path)) {
        (false, false) => IndexState::Committed,
        (false, true) => IndexState::Unstaged,
        (true, false) => IndexState::Staged,
        (true, true) => IndexState::Partly,
    }
}

fn info(
    worktree: u64,
    state: git::review::State,
    paths: Option<(
        std::collections::BTreeSet<String>,
        std::collections::BTreeSet<String>,
    )>,
) -> ReviewInfo {
    let paths = paths.as_ref();
    let mut files: Vec<ReviewFile> = state
        .unreviewed
        .into_iter()
        .map(|diff| ReviewFile {
            path: diff.path.clone(),
            reviewed: if state.reviewed.contains(&diff.path) {
                Reviewed::Partly
            } else {
                Reviewed::No
            },
            index: index_state(&diff.path, paths),
            diff: Some(diff),
        })
        .collect();
    files.extend(state.too_large.into_iter().map(|path| ReviewFile {
        index: index_state(&path, paths),
        path,
        reviewed: Reviewed::TooLarge,
        diff: None,
    }));
    let done: Vec<ReviewFile> = state
        .reviewed
        .into_iter()
        .filter(|path| !files.iter().any(|file| &file.path == path))
        .map(|path| ReviewFile {
            index: index_state(&path, paths),
            path,
            reviewed: Reviewed::Yes,
            diff: None,
        })
        .collect();
    files.extend(done);
    ReviewInfo {
        worktree,
        base_ref: state.base_ref,
        base: state.base,
        files,
        error: None,
    }
}
