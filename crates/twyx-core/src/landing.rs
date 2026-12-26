//! Landing: getting a worktree's branch into its base branch, with a GitHub
//! pull request or without one.

use serde::{Deserialize, Serialize};

use crate::theme::AgentState as Mark;

/// `[landing] method`: the commits a landing puts on the base.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Method {
    /// One commit with all of the branch's changes.
    #[default]
    Squash,
    /// A merge commit.
    Merge,
    /// The branch's own commits, made again on the base.
    Rebase,
}

impl Method {
    pub fn name(self) -> &'static str {
        match self {
            Method::Squash => "squash",
            Method::Merge => "merge",
            Method::Rebase => "rebase",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        [Method::Squash, Method::Merge, Method::Rebase]
            .into_iter()
            .find(|method| method.name() == name)
    }
}

/// Where a worktree's landing is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum State {
    CiRunning,
    CiFailed,
    Conflict,
    ChangesAsked,
    Ready,
    Merged,
}

impl State {
    pub fn word(self) -> &'static str {
        match self {
            State::CiRunning => "ci running",
            State::CiFailed => "ci failed",
            State::Conflict => "conflict",
            State::ChangesAsked => "changes asked",
            State::Ready => "ready",
            State::Merged => "merged",
        }
    }

    /// Whether it raises an inbox item: the moments that need the user.
    pub fn needs_user(self) -> bool {
        self != State::CiRunning
    }

    /// Whether an agent can fix it.
    pub fn failing(self) -> bool {
        matches!(self, State::CiFailed | State::Conflict)
    }

    /// The mark whose glyph and tone stand for it.
    pub fn mark(self) -> Mark {
        match self {
            State::CiRunning => Mark::Working,
            State::CiFailed | State::Conflict => Mark::Failed,
            State::ChangesAsked => Mark::NeedsAnswer,
            State::Ready | State::Merged => Mark::Done,
        }
    }
}

/// How one CI job, or all of them, went.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Ci {
    Running,
    Failed,
    Passed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Job {
    pub name: String,
    pub ci: Ci,
    pub link: Option<String>,
}

/// Whether the branch and its base merge without a conflict, as GitHub says.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Mergeable {
    Yes,
    Conflict,
    /// GitHub has not worked it out yet.
    Unknown,
}

/// Comments on a pull request that belong together. Anyone can write them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Thread {
    /// Such as `src/main.rs line 12`, `review` or `comment`.
    pub place: String,
    pub link: String,
    /// Who wrote what, oldest first.
    pub comments: Vec<(String, String)>,
    /// It asks for something: a thread nobody resolved, or a review that
    /// asks for changes.
    pub open: bool,
}

/// What the reviews of a pull request come to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Review {
    None,
    Required,
    ChangesAsked,
    Approved,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Stage {
    Open,
    Merged,
    Closed,
}

/// A pull request as GitHub last gave it. Its text is anyone's: untrusted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullRequest {
    pub number: u64,
    pub url: String,
    pub title: String,
    pub stage: Stage,
    pub draft: bool,
    /// The commit all of this is about.
    pub head: String,
    /// The branch it merges into.
    pub base: String,
    pub mergeable: Mergeable,
    /// GitHub's word on whether its rules let it merge, such as `clean`,
    /// `blocked` or `behind`.
    pub rules: String,
    pub review: Review,
    pub jobs: Vec<Job>,
    /// The commit on the base, once merged.
    pub commit: Option<String>,
}

impl PullRequest {
    /// The jobs together; `None` without any.
    pub fn ci(&self) -> Option<Ci> {
        let any = |ci| self.jobs.iter().any(|job| job.ci == ci);
        if any(Ci::Failed) {
            Some(Ci::Failed)
        } else if any(Ci::Running) {
            Some(Ci::Running)
        } else {
            (!self.jobs.is_empty()).then_some(Ci::Passed)
        }
    }

    /// Whether GitHub's rules let it merge.
    pub fn allowed(&self) -> bool {
        matches!(self.rules.as_str(), "clean" | "unstable" | "has_hooks")
    }

    /// The landing state it stands for. `settled` says that its head has
    /// been up long enough for CI to have started: until then, no job means
    /// nothing. `None` for a closed one, and for one that waits on
    /// something with no word of its own, such as a first review.
    pub fn state(&self, settled: bool) -> Option<State> {
        match self.stage {
            Stage::Merged => return Some(State::Merged),
            Stage::Closed => return None,
            Stage::Open => {}
        }
        if self.mergeable == Mergeable::Conflict {
            return Some(State::Conflict);
        }
        let ci = self.ci();
        if ci == Some(Ci::Failed) {
            return Some(State::CiFailed);
        }
        if self.review == Review::ChangesAsked {
            return Some(State::ChangesAsked);
        }
        if ci == Some(Ci::Running) {
            return Some(State::CiRunning);
        }
        let ready = !self.draft
            && self.allowed()
            && self.mergeable == Mergeable::Yes
            && (settled || ci.is_some());
        ready.then_some(State::Ready)
    }
}

/// A branch that landed, and the commit it was at: that commit and those
/// before it are in the base, whatever Git's history says.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Merged {
    pub head: String,
    /// Such as `pull request #12` or `4be1c0de on main`.
    pub how: String,
}

/// Text from GitHub or a file name, with nothing in it hidden.
fn shown(text: &str) -> String {
    crate::text::honest(&text.replace("\r\n", "\n"))
}

/// The prompt for the agent when CI failed: the jobs with their links.
pub fn ci_prompt(pull: &PullRequest) -> String {
    let mut text = format!(
        "CI failed on pull request #{} ({}) at commit {}. The failed jobs:\n",
        pull.number,
        shown(&pull.url),
        short(&pull.head)
    );
    for job in pull.jobs.iter().filter(|job| job.ci == Ci::Failed) {
        text.push_str(&format!("- {}", shown(&job.name)));
        if let Some(link) = &job.link {
            text.push_str(&format!(": {}", shown(link)));
        }
        text.push('\n');
    }
    text.push_str("Read the logs with gh, fix the cause and commit.");
    text
}

/// The prompt for the agent when the branch and its base conflict.
pub fn conflict_prompt(base: &str, files: &[String], fetch: bool) -> String {
    let mut text = format!("This branch conflicts with {}.", shown(base));
    if !files.is_empty() {
        text.push_str(" The files in conflict:\n");
        for file in files {
            text.push_str(&format!("- {}\n", shown(file)));
        }
    } else {
        text.push('\n');
    }
    text.push_str(&format!(
        "{} it into this branch with git merge, resolve the conflicts and commit. Do not rebase, and do not force a push.",
        if fetch { "Fetch the base and merge" } else { "Merge" }
    ));
    text
}

/// The prompt for the agent when a check that landing needs did not pass.
pub fn check_prompt(name: &str, command: &str, outcome: &str, tail: &str) -> String {
    let mut text = format!(
        "The check {} ({}) ended with: {outcome}.",
        shown(name),
        shown(command)
    );
    let tail = shown(tail.trim_end());
    if !tail.is_empty() {
        text.push_str(&format!(" Its last lines:\n{tail}\n"));
    } else {
        text.push('\n');
    }
    text.push_str("Fix the cause and commit.");
    text
}

/// One review thread as the prompt shows it to the user and as the agent
/// then gets it: where it is, and each author with their text.
pub fn thread_text(thread: &Thread) -> String {
    let mut text = shown(&thread.place);
    for (author, body) in &thread.comments {
        text.push_str(&format!("\n@{}: {}", shown(author), shown(body.trim())));
    }
    text
}

/// The commit a squash makes: the branch's one commit's own message, else
/// its name with the subjects of its commits.
pub fn squash_message(branch: &str, messages: &[String]) -> String {
    if let [one] = messages {
        return one.trim().to_owned();
    }
    let subjects: Vec<String> = messages
        .iter()
        .filter_map(|message| message.lines().next())
        .map(|subject| format!("* {subject}"))
        .collect();
    format!("{branch}\n\n{}", subjects.join("\n"))
        .trim_end()
        .to_owned()
}

/// The first characters of a commit's name.
pub fn short(oid: &str) -> &str {
    oid.get(..8).unwrap_or(oid)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pull(jobs: &[Ci]) -> PullRequest {
        PullRequest {
            number: 12,
            url: "https://github.com/o/r/pull/12".to_owned(),
            title: "Fix it".to_owned(),
            stage: Stage::Open,
            draft: false,
            head: "0123456789".to_owned(),
            base: "main".to_owned(),
            mergeable: Mergeable::Yes,
            rules: "clean".to_owned(),
            review: Review::None,
            jobs: jobs
                .iter()
                .map(|ci| Job {
                    name: "test".to_owned(),
                    ci: *ci,
                    link: Some("https://github.com/o/r/actions/runs/1".to_owned()),
                })
                .collect(),
            commit: None,
        }
    }

    #[test]
    fn a_pull_request_is_ready_only_when_nothing_is_left_to_wait_for() {
        assert_eq!(pull(&[]).state(false), None, "CI may not have started");
        assert_eq!(pull(&[]).state(true), Some(State::Ready));
        assert_eq!(
            pull(&[Ci::Passed, Ci::Running]).state(true),
            Some(State::CiRunning)
        );
        assert_eq!(
            pull(&[Ci::Running, Ci::Failed]).state(true),
            Some(State::CiFailed),
            "one failure is enough"
        );
        let passed = || pull(&[Ci::Passed]);
        assert_eq!(passed().state(false), Some(State::Ready));
        for waits in [
            PullRequest {
                draft: true,
                ..passed()
            },
            PullRequest {
                rules: "blocked".to_owned(),
                ..passed()
            },
            PullRequest {
                mergeable: Mergeable::Unknown,
                ..passed()
            },
            PullRequest {
                stage: Stage::Closed,
                ..passed()
            },
        ] {
            assert_eq!(waits.state(true), None, "{waits:?}");
        }
        let conflict = PullRequest {
            mergeable: Mergeable::Conflict,
            ..pull(&[Ci::Failed])
        };
        assert_eq!(conflict.state(true), Some(State::Conflict));
    }

    #[test]
    fn a_ci_prompt_names_the_failed_jobs_and_hides_nothing() {
        let mut pull = pull(&[Ci::Failed, Ci::Passed]);
        pull.jobs[0].name = "te\u{202e}st\u{1b}[8m".to_owned();
        let text = ci_prompt(&pull);
        assert_eq!(text.matches("actions/runs/1").count(), 1, "{text}");
        assert!(
            !text.contains('\u{1b}') && !text.contains('\u{202e}'),
            "{text}"
        );
    }

    #[test]
    fn a_squash_keeps_the_message_of_a_single_commit() {
        assert_eq!(
            squash_message("fix", &["Fix it\n\nWhy.\n".to_owned()]),
            "Fix it\n\nWhy."
        );
        assert_eq!(
            squash_message("fix", &["one\n\nx".to_owned(), "two".to_owned()]),
            "fix\n\n* one\n* two"
        );
    }
}
