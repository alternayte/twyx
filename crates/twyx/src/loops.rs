//! `twyx loop`: start, list, show, stop and continue loops; `twyx step
//! done`: a step's report, from the pane it runs in.

use anyhow::{Context, Result, bail};
use clap::{Subcommand, ValueEnum};
use serde::Deserialize;
use serde_json::Value;

use twyx_core::loops::{Report, Target};
use twyx_core::paths::Paths;
use twyx_protocol::api;
use twyx_protocol::client::{LoopInfo, StepInfo};

use crate::projects::{connect, print_json};

#[derive(Debug, Subcommand)]
pub(crate) enum LoopCommand {
    /// Start a loop in a new tab of the current worktree: each step a fresh
    /// session of the agent with the prompt, until the agent reports done
    /// or the loop reaches its cap.
    Start {
        /// The agent kind.
        #[arg(long)]
        agent: String,
        /// What each step does, unless a step names the next one.
        #[arg(long)]
        prompt: String,
        /// The most steps the loop runs before it waits for you.
        #[arg(long)]
        cap: u32,
        /// A check that must pass on the worktree's source key before the
        /// loop acts on a step's report. Repeat it for more checks.
        #[arg(long = "check")]
        checks: Vec<String>,
        #[arg(long)]
        json: bool,
    },
    /// List the loops, newest first.
    List {
        #[arg(long)]
        json: bool,
    },
    /// Show a loop's steps: each prompt, report, source key and gate result.
    Show {
        /// The loop's id, as `twyx loop list` shows it.
        id: u64,
        #[arg(long)]
        json: bool,
    },
    /// End a loop after its running step. The agent keeps running in its
    /// pane.
    Stop {
        /// The loop's id, as `twyx loop list` shows it.
        id: u64,
        /// End the agent's process too.
        #[arg(long)]
        now: bool,
        #[arg(long)]
        json: bool,
    },
    /// Move a waiting loop on, as the inbox's continue key does: run the
    /// approved step, or a fresh step after a block or the cap.
    Continue {
        /// The loop's id, as `twyx loop list` shows it.
        id: u64,
        /// Text the next step's prompt starts with.
        #[arg(long)]
        answer: Option<String>,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Subcommand)]
pub(crate) enum StepCommand {
    /// Report how this step ended. The loop acts on it when the agent's turn
    /// ends.
    Done {
        #[arg(value_enum)]
        outcome: Outcome,
        /// The prompt for the next step, in place of the loop's prompt.
        #[arg(long)]
        next: Option<String>,
        /// What the step did, for `twyx loop show`.
        #[arg(long)]
        note: Option<String>,
        /// What the user must answer or approve.
        #[arg(long)]
        question: Option<String>,
        /// For approve: the worktree the next step runs in, as a path or
        /// `main`. This worktree when left out.
        #[arg(long = "in")]
        target: Option<String>,
    },
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub(crate) enum Outcome {
    Continue,
    Done,
    Blocked,
    Approve,
}

pub(crate) fn command(command: LoopCommand) -> Result<()> {
    let paths = Paths::discover()?;
    let mut connection = connect(&paths)?;
    match command {
        LoopCommand::Start {
            agent,
            prompt,
            cap,
            checks,
            json,
        } => {
            let worktree = crate::recipes::here_worktree(&mut connection)?;
            #[derive(Deserialize, serde::Serialize)]
            struct Started {
                id: u64,
                pane: u64,
                note: Option<String>,
            }
            let started: Started = connection.call(
                "loop.start",
                &api::StartLoop {
                    worktree,
                    agent,
                    prompt,
                    cap,
                    checks,
                },
            )?;
            if json {
                return print_json(&started);
            }
            say!("loop {} runs in pane {}", started.id, started.pane);
            if let Some(note) = started.note {
                say!("  {note}");
            }
            Ok(())
        }
        LoopCommand::List { json } => {
            let loops: Vec<LoopInfo> = connection.call("loop.list", &Value::Null)?;
            if json {
                return print_json(&loops);
            }
            if loops.is_empty() {
                say!("no loops");
            }
            for info in &loops {
                say!("{}", line(info));
            }
            Ok(())
        }
        LoopCommand::Show { id, json } => {
            #[derive(Deserialize, serde::Serialize)]
            struct Shown {
                #[serde(rename = "loop")]
                info: LoopInfo,
                steps: Vec<StepInfo>,
            }
            let shown: Shown = connection.call("loop.show", &api::LoopRef { id })?;
            if json {
                return print_json(&shown);
            }
            say!("{}", line(&shown.info));
            say!("  prompt: {}", first_line(&shown.info.prompt));
            for step in &shown.steps {
                let outcome = match (&step.report, &step.ending) {
                    (_, Some(ending)) => ending.clone(),
                    (Some(report), None) => report.name().to_owned(),
                    (None, None) if step.ended_ms.is_none() => "running".to_owned(),
                    (None, None) => "-".to_owned(),
                };
                say!("step {}  {outcome}  {}", step.number, step.worktree);
                if let Some(report) = &step.report {
                    for (label, text) in [
                        ("note", report.note()),
                        ("question", report.question()),
                        ("next", report.next()),
                    ] {
                        if let Some(text) = text {
                            say!("  {label}: {}", first_line(text));
                        }
                    }
                }
                if let Some(key) = &step.key {
                    say!("  source key {key}");
                }
                for (name, outcome) in &step.gates {
                    say!("  check {name}: {}", outcome.name());
                }
            }
            Ok(())
        }
        LoopCommand::Stop { id, now, json } => {
            let () = connection.call("loop.stop", &api::StopLoop { id, now })?;
            if json {
                return print_json(&Value::Null);
            }
            say!(
                "{}",
                if now {
                    format!("stopped loop {id}")
                } else {
                    format!("loop {id} stops after its running step")
                }
            );
            Ok(())
        }
        LoopCommand::Continue { id, answer, json } => {
            let () = connection.call("loop.continue", &api::ContinueLoop { id, answer })?;
            if json {
                return print_json(&Value::Null);
            }
            say!("loop {id} goes on");
            Ok(())
        }
    }
}

fn line(info: &LoopInfo) -> String {
    let pane = info
        .pane
        .map_or_else(|| "-".to_owned(), |pane| format!("pane {pane}"));
    let checks = if info.checks.is_empty() {
        String::new()
    } else {
        format!("  checks {}", info.checks.join(","))
    };
    let detail = info
        .detail
        .as_deref()
        .map_or_else(String::new, |detail| format!("  {}", first_line(detail)));
    format!(
        "{}  {}  {}{}  {}/{}  {pane}  {}{checks}{detail}",
        info.id,
        info.state.name(),
        info.agent,
        if info.headless { " (headless)" } else { "" },
        info.steps,
        info.granted,
        info.worktree,
    )
}

fn first_line(text: &str) -> String {
    let mut lines = text.lines();
    let first = lines.next().unwrap_or_default().to_owned();
    if lines.next().is_some() {
        format!("{first} …")
    } else {
        first
    }
}

/// Sends a step's report to the daemon of the pane this runs in. It never
/// starts a daemon.
pub(crate) fn step(command: StepCommand) -> Result<()> {
    let StepCommand::Done {
        outcome,
        next,
        note,
        question,
        target,
    } = command;
    let pane = std::env::var("TWYX_PANE_ID")
        .context("not in a twyx pane: TWYX_PANE_ID is not set")?
        .parse::<twyx_core::pane::PaneId>()
        .context("TWYX_PANE_ID")?
        .raw();
    let socket =
        std::env::var_os("TWYX_SOCKET").context("not in a twyx pane: TWYX_SOCKET is not set")?;
    let given = |text: Option<String>| text.filter(|text| !text.trim().is_empty());
    let (next, note, question) = (given(next), given(note), given(question));
    let report = match outcome {
        Outcome::Continue => Report::Continue { next, note },
        Outcome::Done => Report::Done { note },
        Outcome::Blocked => Report::Blocked {
            question: question.context("blocked needs --question")?,
        },
        Outcome::Approve => Report::Approve {
            question: question.context("approve needs --question")?,
            next: next.context("approve needs --next")?,
            target: match target.as_deref() {
                None => None,
                Some("main") => Some(Target::Main),
                Some(path) => Some(Target::Path(
                    std::path::absolute(path)
                        .with_context(|| format!("the path {path}"))?
                        .to_string_lossy()
                        .into_owned(),
                )),
            },
        },
    };
    if !matches!(outcome, Outcome::Approve) && target.is_some() {
        bail!("--in goes with approve");
    }
    let mut connection = api::Client::connect(std::path::Path::new(&socket))?;
    let () = connection.call("loop.report", &api::ReportStep { pane, report })?;
    say!("reported; the loop acts on it when this turn ends");
    Ok(())
}
