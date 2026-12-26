//! New tasks: a worktree per agent from one start ref, its setup, then the
//! agent with the prompt.
//!
//! The agent starts once the setup pane ends with exit 0, or at once when
//! there is no setup to run. Closing or killing the setup pane skips it.
//! After a failed setup the agent waits; "Run again" carries the wait to
//! the new setup pane.

use twyx_core::pane::PaneId;
use twyx_core::task::{Reference, reference};
use twyx_protocol::client::{FromDaemon, Launch, LoopSpec, PaneState, TaskItem};

use crate::daemon::{Daemon, Pane};
use crate::worktrees::{Done, Then};

#[derive(Debug, Clone)]
pub(crate) struct Task {
    pub branch: String,
    /// The agent kind; `None` runs a shell.
    pub agent: Option<String>,
    pub prompt: Option<String>,
    /// Whether to show the task's workspace.
    pub switch: bool,
    /// Run the agent as a loop with the prompt.
    pub looping: Option<LoopSpec>,
    /// The issue its pull request closes, such as `#42`.
    pub closes: Option<String>,
}

/// A task waiting for its setup pane.
#[derive(Debug)]
pub(crate) struct Waiting {
    client: u64,
    workspace: u64,
    task: Task,
}

/// `text` as a branch name part: lower case letters, digits and single
/// dashes.
pub(crate) fn slug(text: &str) -> String {
    let mut slug = String::new();
    for ch in text.chars().flat_map(char::to_lowercase) {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch);
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let mut slug: String = slug.chars().take(40).collect();
    while slug.ends_with('-') {
        slug.pop();
    }
    slug
}

/// A name for a task with none: the prompt's first words, else the time.
fn made_name(prompt: Option<&str>) -> String {
    let words: Vec<&str> = prompt
        .unwrap_or_default()
        .split_whitespace()
        .take(5)
        .collect();
    let name = slug(&words.join(" "));
    if name.is_empty() {
        format!("task-{}", crate::agents::now_ms() / 1000)
    } else {
        name
    }
}

/// What a new task asks for: its name and start ref, one agent kind per
/// worktree, the prompt, and whether each agent runs as a loop.
#[derive(Debug)]
pub(crate) struct Request {
    pub name: String,
    pub start: Option<String>,
    pub agents: Vec<Option<String>>,
    pub prompt: Option<String>,
    pub looping: Option<LoopSpec>,
    pub item: Option<TaskItem>,
}

impl Daemon {
    pub(crate) fn new_task(&mut self, client: u64, project: u64, request: Request) {
        let Request {
            name,
            start,
            agents,
            prompt,
            looping,
            item,
        } = request;
        self.reload_config();
        let agents = if agents.is_empty() {
            vec![self.config.default_agent.clone()]
        } else {
            agents
        };
        if let Some(unknown) = agents
            .iter()
            .flatten()
            .find(|kind| self.agents.get(kind).is_none())
        {
            let kinds: Vec<&str> = self.agents.names().collect();
            self.refuse(
                client,
                format!(
                    "{unknown:?} is not an agent kind; the kinds are {}",
                    kinds.join(", ")
                ),
            );
            return;
        }
        let prompt = prompt.filter(|prompt| !prompt.trim().is_empty());
        if looping.is_some() {
            let refusal = if agents.iter().any(Option::is_none) {
                Some("a loop needs an agent kind, not a shell")
            } else if prompt.is_none() {
                Some("a loop needs a prompt")
            } else if looping.as_ref().is_some_and(|spec| spec.cap == 0) {
                Some("the cap is a number of steps, 1 or more")
            } else {
                None
            };
            if let Some(reason) = refusal {
                self.refuse(client, reason.to_owned());
                return;
            }
        }
        let issue = match item {
            None => None,
            Some(TaskItem::Issue(text)) => match reference(&text) {
                Some(issue) => Some(issue),
                None => {
                    self.refuse(
                        client,
                        format!("{text:?} is no number and no issue's address"),
                    );
                    return;
                }
            },
            Some(TaskItem::Pull(text)) => {
                let mut agents = agents.into_iter();
                let (Some(agent), None) = (agents.next(), agents.next()) else {
                    self.refuse(
                        client,
                        "a pull request's branch can be in one worktree; start one agent"
                            .to_owned(),
                    );
                    return;
                };
                if start.is_some() {
                    self.refuse(
                        client,
                        "a pull request has its own branch; leave the start ref out".to_owned(),
                    );
                    return;
                }
                let task = Task {
                    branch: String::new(),
                    agent,
                    prompt,
                    switch: true,
                    looping,
                    closes: None,
                };
                self.new_pull_worktree(client, project, text, task);
                return;
            }
        };
        let name = match (&issue, slug(&name).is_empty()) {
            (Some(issue), true) => issue.number.to_string(),
            _ => name,
        };
        let base = match slug(&name) {
            named if !named.is_empty() => named,
            _ => made_name(prompt.as_deref()),
        };
        let prefix = self.config.branch_prefix.clone().unwrap_or_default();
        for (number, agent) in agents.into_iter().enumerate() {
            let branch = match number {
                0 => format!("{prefix}{base}"),
                _ => format!("{prefix}{base}-{}", number + 1),
            };
            let task = Task {
                branch: branch.clone(),
                agent,
                prompt: prompt.clone(),
                switch: number == 0,
                looping: looping.clone(),
                closes: issue.as_ref().map(Reference::closes),
            };
            self.new_worktree(
                client,
                project,
                branch,
                start.clone(),
                Some(Then::Task(task)),
            );
        }
    }

    /// Reads what a task could start from, in the workspace's project.
    pub(crate) fn task_items(&mut self, client: u64, workspace: u64) {
        let dir = self.task_dir(workspace);
        self.job(move || Done::TaskItems {
            client,
            workspace,
            items: dir
                .and_then(|dir| crate::github::items(&dir).map_err(|error| format!("{error:#}"))),
        });
    }

    pub(crate) fn task_item(&mut self, client: u64, workspace: u64, reference: String) {
        let dir = self.task_dir(workspace);
        self.job(move || Done::TaskItem {
            client,
            item: dir.and_then(|dir| {
                crate::github::item(&dir, &reference).map_err(|error| format!("{error:#}"))
            }),
            reference,
        });
    }

    fn task_dir(&self, workspace: u64) -> Result<std::path::PathBuf, String> {
        self.workspaces
            .get(&workspace)
            .and_then(|entry| self.main_path(entry.project?))
            .ok_or_else(|| "this workspace is not in a Git repository".to_owned())
    }

    /// A task's worktree is set up, or its setup runs in `setup`.
    pub(crate) fn task_ready(
        &mut self,
        client: u64,
        workspace: u64,
        task: Task,
        setup: Option<PaneId>,
    ) {
        match setup {
            Some(pane) => {
                self.tasks.insert(
                    pane,
                    Waiting {
                        client,
                        workspace,
                        task,
                    },
                );
            }
            None => self.start_task(client, workspace, task),
        }
    }

    /// A setup pane ended, or the user closed it.
    pub(crate) fn setup_ended(&mut self, pane: PaneId, state: Option<&PaneState>) {
        let go = match state {
            Some(PaneState::Exited { code }) => *code == 0,
            Some(PaneState::Killed { .. }) | None => true,
            Some(PaneState::Running | PaneState::Lost) => false,
        };
        if go && let Some(waiting) = self.tasks.remove(&pane) {
            self.start_task(waiting.client, waiting.workspace, waiting.task);
        }
    }

    /// The setup pane `old` runs again as `new`; its task waits for it.
    pub(crate) fn setup_moved(&mut self, old: PaneId, new: PaneId) {
        if let Some(waiting) = self.tasks.remove(&old) {
            self.tasks.insert(new, waiting);
        }
    }

    /// Starts the task's agent: in the repository's trusted `default` recipe
    /// when it has an agent pane, else in a tab of its own. A loop task
    /// starts its loop in a tab of its own.
    fn start_task(&mut self, client: u64, workspace: u64, task: Task) {
        if let Some(spec) = task.looping.clone() {
            let worktree = self
                .workspaces
                .get(&workspace)
                .and_then(|entry| entry.worktree);
            let started = match (worktree, task.agent.clone(), task.prompt.clone()) {
                (Some(worktree), Some(agent), Some(prompt)) => {
                    self.new_loop(worktree, agent, prompt, spec)
                }
                _ => Err("a loop needs a worktree, an agent kind and a prompt".to_owned()),
            };
            match started {
                Ok((id, pane, note)) => {
                    if task.switch {
                        self.switch_for(client, workspace, true);
                    }
                    self.reply(
                        client,
                        FromDaemon::LoopStarted {
                            id,
                            pane: Some(pane.raw()),
                            note: note.clone(),
                        },
                    );
                    self.reply(
                        client,
                        FromDaemon::TaskStarted {
                            workspace,
                            branch: task.branch,
                            note,
                        },
                    );
                }
                Err(reason) => self.refuse(client, reason),
            }
            return;
        }
        let kind = task.agent.as_deref().and_then(|kind| self.agents.get(kind));
        let plain = kind.map_or(Launch::Shell, |kind| Launch::Command(kind.command.clone()));
        let prompted = match (kind, &task.prompt) {
            (Some(kind), Some(prompt)) => kind.launch_with_prompt(prompt).map(Launch::Command),
            _ => None,
        };
        let has_kind = kind.is_some();
        let launches = (prompted.clone().unwrap_or_else(|| plain.clone()), plain);
        let recipe = self
            .runnable(workspace, "default")
            .ok()
            .filter(|recipe| recipe.panes.values().any(|pane| pane.agent));
        let started = match recipe {
            Some(recipe) => self
                .recipe_tabs(workspace, &recipe, Some(&launches))
                .map(|_| None),
            None => self.agent_tab(workspace, &task, launches.0).map(Some),
        };
        // An agent that takes no prompt at start gets it at its first prompt,
        // under Invariant 5; a shell, or a recipe's pane, on the clipboard.
        let note = match (&task.prompt, &prompted, &started, has_kind) {
            (Some(prompt), None, Ok(Some(pane)), true) => {
                if let Some(entry) = self.panes.get_mut(pane) {
                    entry.agent.prompt = Some((prompt.clone(), client));
                }
                Some(format!(
                    "{} takes no prompt at start; twyx pastes it at its first prompt, else puts it on the clipboard",
                    task.agent.as_deref().unwrap_or("the agent")
                ))
            }
            (Some(prompt), None, _, _) => {
                let target = self.last_used_client();
                if let Some(target) = target.and_then(|id| self.clients.get(&id)) {
                    self.post(
                        &target.out,
                        FromDaemon::Clipboard {
                            pane: 0,
                            text: prompt.clone(),
                        },
                    );
                }
                Some(format!(
                    "{} takes no prompt at start; the prompt is on the clipboard",
                    task.agent.as_deref().unwrap_or("a shell")
                ))
            }
            _ => None,
        };
        if let Err(reason) = started {
            self.refuse(client, reason);
            return;
        }
        if task.switch {
            self.switch_for(client, workspace, true);
        }
        self.broadcast_workspace();
        self.reply(
            client,
            FromDaemon::TaskStarted {
                workspace,
                branch: task.branch,
                note,
            },
        );
    }

    fn agent_tab(&mut self, workspace: u64, task: &Task, launch: Launch) -> Result<PaneId, String> {
        let Some(directory) = self
            .workspaces
            .get(&workspace)
            .map(|entry| entry.directory.clone())
        else {
            return Err(format!("no workspace {workspace}"));
        };
        let record = Pane {
            agent: crate::agents::PaneAgent::default(),
            link: None,
            cols: 80,
            rows: 24,
            state: PaneState::Running,
            screen: None,
            launch,
            spawn_worktree: self.worktree_at(&directory),
            cwd: directory,
            last_cwd: None,
            title: String::new(),
            name: String::new(),
            history: self.config.history,
            workspace,
            env: Vec::new(),
        };
        self.command_tab(workspace, task.agent.as_deref().unwrap_or("shell"), record)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn task_names_become_branch_parts() {
        assert_eq!(slug("Fix the Login bug!"), "fix-the-login-bug");
        assert_eq!(slug("  --ünïcode__ok  "), "n-code-ok");
        assert_eq!(
            made_name(Some("Add a retry to the upload client please")),
            "add-a-retry-to-the"
        );
        assert!(made_name(None).starts_with("task-"));
    }
}
