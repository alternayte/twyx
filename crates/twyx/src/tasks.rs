//! `twyx task new`: a worktree per agent from one start ref, then each agent
//! with the prompt.

use anyhow::{Result, bail};
use clap::Subcommand;
use twyx_core::paths::Paths;
use twyx_core::task::{Item, Kind};
use twyx_protocol::api;

use crate::projects::{connect, print_json};

#[derive(Debug, Subcommand)]
pub(crate) enum TaskCommand {
    /// Start a task in the repository of the current directory.
    New {
        /// The task name; the branch is its slug. Made from the prompt when
        /// left out.
        #[arg(long)]
        name: Option<String>,
        /// The start ref: a branch, a commit or a remote branch. The base
        /// branch when left out.
        #[arg(long = "from")]
        start: Option<String>,
        /// Start from a GitHub issue, by number or URL: it names the
        /// branch, its text follows --prompt, and the task's pull request
        /// closes it.
        #[arg(long, conflicts_with = "pr")]
        issue: Option<String>,
        /// Start from a pull request, by number or URL: the worktree has
        /// its branch, and twyx watches it.
        #[arg(long, conflicts_with_all = ["start", "name"])]
        pr: Option<String>,
        /// The agent kind, or `shell`. Give it once per worktree to run
        /// different agents; the last one fills the rest of `--count`.
        #[arg(long = "agent")]
        agents: Vec<String>,
        /// How many worktrees, each with the same prompt.
        #[arg(long, default_value_t = 1)]
        count: usize,
        /// The first message for the agent; with --loop, what each step
        /// does.
        #[arg(long)]
        prompt: Option<String>,
        /// Run each agent as a loop with the prompt, after setup.
        #[arg(long = "loop", requires = "cap")]
        looping: bool,
        /// With --loop: the most steps each loop runs before it waits for
        /// you.
        #[arg(long, requires = "looping")]
        cap: Option<u32>,
        /// With --loop: a check that must pass before a loop acts on a
        /// step's report. Repeat it for more checks.
        #[arg(long = "check", requires = "looping")]
        checks: Vec<String>,
        #[arg(long)]
        json: bool,
    },
}

pub(crate) fn task(command: TaskCommand) -> Result<()> {
    let TaskCommand::New {
        mut name,
        start,
        issue,
        pr,
        agents,
        count,
        mut prompt,
        looping,
        cap,
        checks,
        json,
    } = command;
    let paths = Paths::discover()?;
    let default = twyx_core::config::load(&paths.config.join("config.toml"))?.default_agent;
    let agents = twyx_core::task::per_worktree(&agents, count, default);
    let mut connection = connect(&paths)?;
    let workspace = crate::recipes::here(&mut connection)?;
    if let Some(reference) = &issue {
        let item: Item = connection.call(
            "task.item",
            &api::TaskItem {
                workspace,
                item: reference.clone(),
            },
        )?;
        if item.kind == Kind::Pull {
            bail!("#{} is a pull request: use --pr", item.number);
        }
        name.get_or_insert_with(|| item.name());
        let whole = item.prompt(prompt.as_deref().unwrap_or_default());
        // The text can come from a stranger, so the user sees all of it.
        eprintln!("the prompt:\n\n{whole}\n");
        prompt = Some(whole);
    }
    let added: Vec<serde_json::Value> = connection.call(
        "task.new",
        &api::NewTask {
            workspace,
            name: name.unwrap_or_default(),
            start,
            agents,
            prompt,
            looping: looping.then(|| twyx_protocol::client::LoopSpec {
                cap: cap.unwrap_or_default(),
                checks,
            }),
            issue,
            pull: pr,
        },
    )?;
    if json {
        return print_json(&added);
    }
    for added in added {
        let crate::projects::Added {
            worktree, setup, ..
        } = serde_json::from_value(added)?;
        let path = worktree.path;
        say!("created {path}");
        if setup.untrusted {
            say!("  its setup file is not trusted, so setup did not run: twyx worktree setup");
        } else if setup.pane.is_some() && looping {
            say!("  the loop starts when setup ends with exit 0");
        } else if setup.pane.is_some() {
            say!("  the agent starts when setup ends with exit 0");
        }
        for error in &setup.errors {
            say!("  setup: {error}");
        }
    }
    Ok(())
}
