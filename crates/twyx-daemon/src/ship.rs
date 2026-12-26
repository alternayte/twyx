//! Commit, push and pull request: each runs in a pane in a tab of its
//! own, so the user watches the hooks and answers any prompt. The pane's
//! exit and last lines go back to the client that asked. twyx runs none of
//! them without that client's request.

use std::path::{Path, PathBuf};

use twyx_core::pane::PaneId;
use twyx_core::tuning;
use twyx_protocol::client::{Fix, FromDaemon, Launch, PaneState, ShipReport};
use twyx_protocol::holder::ToHolder;

use crate::daemon::{Daemon, Pane};
use crate::git;
use crate::holders::HolderLink;
use crate::worktrees::Done;

/// A step running in a pane.
#[derive(Debug)]
pub(crate) struct Ship {
    client: u64,
    worktree: u64,
    command: String,
    exit: Option<u32>,
    link: Option<HolderLink>,
    after: After,
}

/// What a step that ends well leads to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum After {
    Nothing,
    /// Commits went to a remote.
    Moved,
    /// A pull request exists: watch it, and fix it until it is ready.
    Opened {
        fix: Option<Fix>,
    },
    /// GitHub merged the pull request, or queued it.
    Merged,
    /// A loop's commits, up to `head`, are on the remote.
    LoopPushed {
        id: u64,
        head: String,
    },
}

/// The command as the user would type it.
fn line(argv: &[String]) -> String {
    argv.iter()
        .map(|word| {
            if word.is_empty()
                || word.contains(|ch: char| ch.is_whitespace() || "'\"$`\\".contains(ch))
            {
                format!("'{}'", word.replace('\'', "'\\''"))
            } else {
                word.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn pull_request_argv(
    worktree: &Path,
    title: &str,
    body: &str,
    base: Option<&str>,
) -> anyhow::Result<Vec<String>> {
    if !crate::github::on_path("gh") {
        anyhow::bail!(
            "opening a pull request needs the GitHub CLI: install gh (https://cli.github.com), then run gh auth login"
        );
    }
    let signed_in = std::process::Command::new("gh")
        .args(["auth", "status"])
        .current_dir(worktree)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success());
    if !signed_in {
        anyhow::bail!("gh is not signed in: run gh auth login in a pane, then try again");
    }
    let branch = git::ship::branch(worktree)?;
    let mut argv: Vec<String> = [
        "gh", "pr", "create", "--head", &branch, "--title", title, "--body", body,
    ]
    .map(str::to_owned)
    .to_vec();
    if let Some(base) = base {
        argv.extend(["--base".to_owned(), base.to_owned()]);
    }
    Ok(argv)
}

impl Daemon {
    fn ship_path(&self, client: u64, worktree: u64) -> Option<PathBuf> {
        match self.worktrees.get(&worktree) {
            Some(entry) => Some(PathBuf::from(&entry.path)),
            None => {
                self.refuse(client, format!("no worktree {worktree}"));
                None
            }
        }
    }

    pub(crate) fn commit(&mut self, client: u64, worktree: u64, message: String) {
        if message.trim().is_empty() {
            self.refuse(client, "a commit needs a message".to_owned());
            return;
        }
        let argv = ["git", "commit", "--message", &message]
            .map(str::to_owned)
            .to_vec();
        self.ship_ready(client, worktree, Ok(argv), After::Nothing);
    }

    pub(crate) fn push(&mut self, client: u64, worktree: u64) {
        let Some(path) = self.ship_path(client, worktree) else {
            return;
        };
        self.job(move || Done::ShipReady {
            client,
            worktree,
            argv: git::ship::push_argv(&path).map_err(|error| format!("{error:#}")),
            after: After::Moved,
        });
    }

    pub(crate) fn open_pull_request(
        &mut self,
        client: u64,
        worktree: u64,
        title: String,
        body: String,
        fix: Option<Fix>,
    ) {
        if title.trim().is_empty() {
            self.refuse(client, "a pull request needs a title".to_owned());
            return;
        }
        let Some(path) = self.ship_path(client, worktree) else {
            return;
        };
        // Better now than once the pull request is open.
        if let Some(fix) = &fix
            && let Err(reason) = self.may_fix(worktree, fix)
        {
            self.refuse(client, reason);
            return;
        }
        let base = self.wanted_base(worktree);
        let body = self.pull_body(worktree, body);
        self.job(move || Done::ShipReady {
            client,
            worktree,
            argv: pull_request_argv(&path, &title, &body, base.as_deref())
                .map_err(|error| format!("{error:#}")),
            after: After::Opened { fix },
        });
    }

    /// Starts a step's command in a new tab of the worktree's workspace.
    pub(crate) fn ship_ready(
        &mut self,
        client: u64,
        worktree: u64,
        argv: Result<Vec<String>, String>,
        after: After,
    ) {
        let argv = match argv {
            Ok(argv) => argv,
            Err(error) => {
                self.landing_shipped(client, worktree, after, &Err(error.clone()));
                self.reply(
                    client,
                    FromDaemon::Shipped(ShipReport {
                        worktree,
                        command: String::new(),
                        output: String::new(),
                        result: Some(Err(error)),
                        pane: None,
                    }),
                );
                return;
            }
        };
        let workspace = match self.worktree_workspace(worktree) {
            Ok(workspace) => workspace,
            Err(error) => {
                let error = format!("{error:#}");
                self.landing_shipped(client, worktree, after, &Err(error.clone()));
                self.refuse(client, error);
                return;
            }
        };
        let Some(cwd) = self
            .worktrees
            .get(&worktree)
            .map(|entry| entry.path.clone())
        else {
            return;
        };
        let command = line(&argv);
        let name = argv.get(1).cloned().unwrap_or_default();
        let record = Pane {
            agent: crate::agents::PaneAgent::default(),
            link: None,
            cols: 80,
            rows: 24,
            state: PaneState::Running,
            screen: None,
            launch: Launch::Command(argv),
            spawn_worktree: Some(worktree),
            cwd,
            last_cwd: None,
            title: command.clone(),
            name: String::new(),
            history: self.config.history,
            workspace,
            env: Vec::new(),
        };
        let tab_name = match name.as_str() {
            "pr" => "pull request".to_owned(),
            other => other.to_owned(),
        };
        match self.command_tab(workspace, &tab_name, record) {
            Ok(pane) => {
                self.ships.insert(
                    pane,
                    Ship {
                        client,
                        worktree,
                        command: command.clone(),
                        exit: None,
                        link: None,
                        after,
                    },
                );
                self.reply(
                    client,
                    FromDaemon::Shipped(ShipReport {
                        worktree,
                        command,
                        output: String::new(),
                        result: None,
                        pane: Some(pane.raw()),
                    }),
                );
            }
            Err(error) => {
                self.landing_shipped(client, worktree, after, &Err(error.clone()));
                self.refuse(client, error);
            }
        }
    }

    /// A step's pane exited: ask for its last lines, then report. Returns
    /// the link back when the pane is no step's.
    pub(crate) fn ship_exited(
        &mut self,
        pane: PaneId,
        exit: Option<u32>,
        link: Option<HolderLink>,
    ) -> Option<HolderLink> {
        let Some(ship) = self.ships.get_mut(&pane) else {
            return link;
        };
        ship.exit = exit;
        match link {
            Some(link) if link.has_groups() => {
                link.send(ToHolder::Tail {
                    lines: tuning::CHECK_TAIL_LINES,
                });
                ship.link = Some(link);
            }
            link => {
                if let Some(link) = link {
                    link.send(ToHolder::AckExit);
                }
                self.ship_tail(pane, String::new());
            }
        }
        None
    }

    /// Whether a holder's `Tail` is a step's.
    pub(crate) fn ships(&self, pane: PaneId) -> bool {
        self.ships.contains_key(&pane)
    }

    pub(crate) fn ship_tail(&mut self, pane: PaneId, tail: String) {
        let Some(ship) = self.ships.remove(&pane) else {
            return;
        };
        if let Some(link) = ship.link {
            link.send(ToHolder::AckExit);
        }
        let result = match ship.exit {
            Some(0) => Ok(()),
            Some(code) => Err(format!("exited {code}")),
            None => Err("ended by a signal".to_owned()),
        };
        // A loop pushes after every step: only a failed push keeps its tab.
        if matches!(ship.after, After::LoopPushed { .. })
            && result.is_ok()
            && let Some((tab, leaf)) = self.leaf_of(pane)
        {
            self.close_leaf(tab, leaf.id);
        }
        let last = tail.lines().rev().find(|line| !line.trim().is_empty());
        let outcome = result.clone().map_err(|error| match last {
            Some(last) => format!("{}: {error}: {}", ship.command, last.trim()),
            None => format!("{}: {error}", ship.command),
        });
        self.landing_shipped(ship.client, ship.worktree, ship.after, &outcome);
        self.reply(
            ship.client,
            FromDaemon::Shipped(ShipReport {
                worktree: ship.worktree,
                command: ship.command,
                output: tail,
                result: Some(result),
                pane: Some(pane.raw()),
            }),
        );
    }

    /// A step's pane closed before it exited.
    pub(crate) fn ship_gone(&mut self, pane: PaneId) {
        if self
            .ships
            .get(&pane)
            .is_some_and(|ship| ship.exit.is_none())
        {
            self.ship_tail(pane, String::new());
        }
    }
}
