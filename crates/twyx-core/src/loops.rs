//! Loops: one agent CLI run as a series of steps, each a fresh agent
//! session with a prompt, until the agent reports `done` or the loop reaches
//! its step cap. The agent ends each step with `twyx step done`.

use serde::{Deserialize, Serialize};

/// What an agent reports at the end of a step.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Report {
    /// Start the next step, with `next` or the loop's prompt.
    Continue {
        next: Option<String>,
        note: Option<String>,
    },
    /// The loop is finished.
    Done { note: Option<String> },
    /// The step needs the user; the loop stops with the question.
    Blocked { question: String },
    /// The next step waits for the user's keypress, then runs `next` in
    /// `target`: this worktree when `None`.
    Approve {
        question: String,
        next: String,
        target: Option<Target>,
    },
}

/// Where an approved step runs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Target {
    /// The main worktree of the loop's project.
    Main,
    /// The worktree that holds this absolute path.
    Path(String),
}

impl Report {
    /// The outcome's word, as `twyx step done` takes it.
    pub fn name(&self) -> &'static str {
        match self {
            Report::Continue { .. } => "continue",
            Report::Done { .. } => "done",
            Report::Blocked { .. } => "blocked",
            Report::Approve { .. } => "approve",
        }
    }

    pub fn note(&self) -> Option<&str> {
        match self {
            Report::Continue { note, .. } | Report::Done { note } => note.as_deref(),
            Report::Blocked { .. } | Report::Approve { .. } => None,
        }
    }

    pub fn question(&self) -> Option<&str> {
        match self {
            Report::Blocked { question } | Report::Approve { question, .. } => Some(question),
            Report::Continue { .. } | Report::Done { .. } => None,
        }
    }

    /// The prompt the report names for the next step.
    pub fn next(&self) -> Option<&str> {
        match self {
            Report::Continue { next, .. } => next.as_deref(),
            Report::Approve { next, .. } => Some(next),
            Report::Done { .. } | Report::Blocked { .. } => None,
        }
    }

    /// Whether the gate checks must pass before the daemon acts on it.
    pub fn gated(&self) -> bool {
        !matches!(self, Report::Blocked { .. })
    }
}

/// Where a loop is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum State {
    /// A step runs.
    Running,
    /// A step reported, and the gate checks run.
    Gating,
    /// A step asked for approval of the next one.
    AwaitingApproval,
    /// The next step waits for its worktree's running step to report.
    Queued,
    /// A step needs the user.
    Blocked,
    /// Every step the cap grants has run.
    CapReached,
    /// A step reported `done`.
    Done,
    /// The user stopped the loop.
    Stopped,
    /// The branch is up, or merges with its base, and the loop waits for
    /// what comes of it.
    WaitingForCi,
}

impl State {
    pub fn name(self) -> &'static str {
        match self {
            State::Running => "running",
            State::Gating => "checking",
            State::AwaitingApproval => "waiting on approval",
            State::Queued => "queued",
            State::Blocked => "blocked",
            State::CapReached => "cap reached",
            State::Done => "done",
            State::Stopped => "stopped",
            State::WaitingForCi => "waiting for ci",
        }
    }

    /// Whether a step runs or its gate checks run: the worktree is busy.
    pub fn busy(self) -> bool {
        matches!(self, State::Running | State::Gating)
    }

    /// Whether the loop is over and takes no more steps.
    pub fn ended(self) -> bool {
        matches!(self, State::Done | State::Stopped)
    }

    /// Whether the inbox's continue key moves the loop on.
    pub fn continues(self) -> bool {
        matches!(
            self,
            State::AwaitingApproval | State::Blocked | State::CapReached
        )
    }
}

/// The lines every step prompt ends with.
pub fn footer(step: u32, cap: u32) -> String {
    format!(
        "You run in a twyx loop, step {step} of {cap}. When this step is finished, run exactly one of:\n\
         twyx step done continue [--next \"<prompt>\"] [--note \"<text>\"]\n\
         twyx step done done [--note \"<text>\"]\n\
         twyx step done blocked --question \"<text>\"\n\
         twyx step done approve --question \"<text>\" --next \"<prompt>\" [--in <worktree>]"
    )
}

/// A step's whole prompt: the user's answer, if any, the step's prompt, and
/// the footer.
pub fn prompt(text: &str, answer: Option<&str>, step: u32, cap: u32) -> String {
    let mut prompt = String::new();
    if let Some(answer) = answer {
        prompt.push_str(&format!("The user answered: {answer}\n\n"));
    }
    prompt.push_str(text.trim_end());
    prompt.push_str("\n\n");
    prompt.push_str(&footer(step, cap));
    prompt
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_step_prompt_carries_the_answer_and_ends_with_the_footer() {
        let text = prompt("Fix it.\n", Some("use v2"), 4, 10);
        assert!(text.starts_with("The user answered: use v2\n\nFix it.\n\n"));
        assert!(text.contains("step 4 of 10"));
        assert!(text.ends_with("[--in <worktree>]"));
    }
}
