//! The landing view both clients share: its rows, its keys, and the
//! questions it asks before it merges, pushes or tells an agent anything.

use twyx_core::check::Outcome;
use twyx_core::keys::{Chord, Key};
use twyx_core::landing::{Ci, Mergeable, Method, PullRequest, Review, Stage, State, short};
use twyx_core::text;
use twyx_core::theme::AgentState as Mark;

use crate::client::{LandCheck, LandingInfo};
use crate::dialog::{Dialog, Purpose};
use crate::lists::typed;

/// One line of the view: how that part stands, its text, and what it is
/// about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    /// `None` for a line that says neither good nor bad.
    pub mark: Option<Mark>,
    pub text: String,
    pub detail: String,
    /// The comment thread the row stands for.
    pub thread: Option<usize>,
}

/// What a key in the landing view asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LandingKey {
    Stay,
    Close,
    Merge,
    Watch,
    /// Send the failure to the worktree's agent.
    Fix,
    /// Send the open comments to the worktree's agent.
    Comments,
    /// Send this one thread.
    Thread(usize),
    UntilReady,
    /// Push the branch, or the base after a landing.
    Push,
    OpenPull,
    CleanUp,
}

/// Takes a key in the landing view, with `selected` its cursor.
pub fn key(selected: &mut usize, info: Option<&LandingInfo>, chord: Chord) -> LandingKey {
    if chord.key == Key::Escape {
        return LandingKey::Close;
    }
    let Some(info) = info else {
        return LandingKey::Stay;
    };
    let rows = rows(info);
    let last = rows.len().saturating_sub(1);
    *selected = (*selected).min(last);
    match (chord.key, typed(chord)) {
        (Key::Up, _) | (_, Some('k')) => *selected = selected.saturating_sub(1),
        (Key::Down, _) | (_, Some('j')) => *selected = (*selected + 1).min(last),
        (Key::Enter, _) => {
            if let Some(thread) = rows.get(*selected).and_then(|row| row.thread) {
                return LandingKey::Thread(thread);
            }
        }
        (_, Some('m')) => return LandingKey::Merge,
        (_, Some('w')) => return LandingKey::Watch,
        (_, Some('f')) => return LandingKey::Fix,
        (_, Some('c')) => return LandingKey::Comments,
        (_, Some('u')) => return LandingKey::UntilReady,
        (_, Some('P')) => return LandingKey::Push,
        (_, Some('O')) => return LandingKey::OpenPull,
        (_, Some('x')) => return LandingKey::CleanUp,
        _ => {}
    }
    LandingKey::Stay
}

/// The keys that do something now, for the hint line: the way out first,
/// and two spaces between hints.
pub fn keys(info: Option<&LandingInfo>) -> String {
    let mut keys = vec!["esc close"];
    let Some(info) = info else {
        return keys.concat();
    };
    if info.merged.is_some() {
        keys.push("x remove the worktree");
        if info.push_base.as_ref().is_some_and(|(_, ahead)| *ahead > 0) {
            keys.push("P push the base");
        }
        return keys.join("  ");
    }
    if info.base.is_none() {
        return keys.concat();
    }
    keys.push("m merge");
    if info.failure.is_some() {
        keys.push("f send the failure");
    }
    if info.threads.iter().any(|thread| thread.open) {
        keys.push("c send the comments");
    }
    if info.fixing.is_none() {
        keys.push("u fix until ready");
    }
    keys.push(if info.watching {
        "w unwatch"
    } else {
        "w watch"
    });
    keys.push("P push");
    if open_pull(info).is_none() {
        keys.push("O pull request");
    }
    keys.join("  ")
}

/// The branch's pull request while it can still merge.
fn open_pull(info: &LandingInfo) -> Option<&PullRequest> {
    info.pull.as_ref().filter(|pull| pull.stage == Stage::Open)
}

fn counted(count: usize, one: &str) -> String {
    format!("{count} {one}{}", if count == 1 { "" } else { "s" })
}

fn check(check: &LandCheck) -> (Option<Mark>, String) {
    let text = match check.outcome {
        _ if check.running => "running".to_owned(),
        None => "never run".to_owned(),
        Some((outcome, stale)) => twyx_core::check::label(outcome, stale),
    };
    let mark = match check.outcome {
        _ if check.running => Some(Mark::Working),
        Some((Outcome::Pass, false)) => Some(Mark::Done),
        Some((_, false)) => Some(Mark::Failed),
        None | Some((_, true)) => check.land.then_some(Mark::NeedsAnswer),
    };
    (mark, text)
}

/// The lines of the view, from the worktree outward.
pub fn rows(info: &LandingInfo) -> Vec<Row> {
    let mut rows = Vec::new();
    let mut row = |mark: Option<Mark>, text: String, detail: String| {
        rows.push(Row {
            mark,
            text: text::honest(&text).replace('\n', " "),
            detail: text::honest(&detail).replace('\n', " "),
            thread: None,
        });
    };
    let good = |good: bool| Some(if good { Mark::Done } else { Mark::Failed });
    let branch = info.branch.as_deref().unwrap_or("detached HEAD");
    let Some(base) = &info.base else {
        row(
            None,
            format!("{branch} has no base to land on"),
            String::new(),
        );
        if let Some(error) = &info.error {
            row(Some(Mark::Failed), error.clone(), String::new());
        }
        return rows;
    };
    row(
        info.state.map(State::mark),
        format!(
            "{branch} → {base}: {}",
            info.state.map_or("not ready", State::word)
        ),
        counted(info.commits as usize, "commit"),
    );
    if let Some(error) = &info.error {
        row(Some(Mark::Failed), error.clone(), String::new());
    }
    if let Some(merged) = &info.merged {
        row(
            Some(Mark::Done),
            format!("landed as {}", merged.how),
            String::new(),
        );
        if let Some((remote, ahead)) = info.push_base.as_ref().filter(|(_, ahead)| *ahead > 0) {
            row(
                None,
                format!("{base} has {} to push", counted(*ahead as usize, "commit")),
                remote.clone(),
            );
        }
        return rows;
    }
    if let Some(doing) = &info.doing {
        row(Some(Mark::Working), doing.clone(), String::new());
    }
    if let Some((steps, granted)) = info.fixing {
        row(
            Some(Mark::Working),
            "an agent fixes it until it is ready".to_owned(),
            format!("step {steps} of {granted}"),
        );
    }
    row(
        good(info.dirty == 0),
        match info.dirty {
            0 => "everything is committed".to_owned(),
            count => format!("{} not committed", counted(count as usize, "change")),
        },
        String::new(),
    );
    match info.unreviewed {
        Some(0) => row(
            good(true),
            "every hunk is reviewed".to_owned(),
            String::new(),
        ),
        Some(count) => row(
            Some(Mark::NeedsAnswer),
            format!("{} not reviewed", counted(count as usize, "hunk")),
            String::new(),
        ),
        None => row(
            None,
            "the review could not be read".to_owned(),
            String::new(),
        ),
    }
    if info.conflicts.is_empty() {
        row(good(true), format!("merges with {base}"), String::new());
    } else {
        row(
            good(false),
            format!("conflicts with {base}"),
            info.conflicts.join(", "),
        );
    }
    for each in &info.checks {
        let (mark, text) = check(each);
        row(
            mark,
            format!("check {}: {text}", each.name),
            if each.land { "land" } else { "" }.to_owned(),
        );
    }
    if !info.checks.iter().any(|check| check.land) && open_pull(info).is_none() {
        row(
            None,
            "no check has land = true: nothing tests the merged source".to_owned(),
            String::new(),
        );
    }
    let Some(pull) = &info.pull else {
        return rows;
    };
    row(
        match pull.stage {
            Stage::Merged => good(true),
            Stage::Closed => good(false),
            Stage::Open => None,
        },
        format!(
            "#{} {}{}",
            pull.number,
            pull.title,
            match (pull.stage, pull.draft) {
                (Stage::Merged, _) => " (merged)",
                (Stage::Closed, _) => " (closed)",
                (Stage::Open, true) => " (draft)",
                (Stage::Open, false) => "",
            }
        ),
        if info.watching {
            pull.url.clone()
        } else {
            format!("{} · not watched", pull.url)
        },
    );
    if info.unpushed > 0 {
        row(
            Some(Mark::NeedsAnswer),
            format!(
                "{} not in the pull request",
                counted(info.unpushed as usize, "commit")
            ),
            String::new(),
        );
    }
    if pull.stage == Stage::Open {
        let mark = match pull.mergeable {
            Mergeable::Conflict => good(false),
            _ if pull.allowed() => good(true),
            _ => None,
        };
        row(mark, format!("GitHub: {}", pull.rules), String::new());
    }
    let passed = pull.jobs.iter().filter(|job| job.ci == Ci::Passed).count();
    for job in pull.jobs.iter().filter(|job| job.ci != Ci::Passed) {
        let (mark, word) = match job.ci {
            Ci::Running => (Mark::Working, "running"),
            _ => (Mark::Failed, "failed"),
        };
        row(
            Some(mark),
            format!("ci {}: {word}", job.name),
            job.link.clone().unwrap_or_default(),
        );
    }
    if passed > 0 {
        row(
            good(true),
            format!("ci: {} passed", counted(passed, "job")),
            String::new(),
        );
    }
    match pull.review {
        Review::None => {}
        Review::Required => row(None, "a review is required".to_owned(), String::new()),
        Review::ChangesAsked => row(
            Some(Mark::NeedsAnswer),
            "a review asks for changes".to_owned(),
            String::new(),
        ),
        Review::Approved => row(good(true), "approved".to_owned(), String::new()),
    }
    for (at, thread) in info.threads.iter().enumerate() {
        let (author, body) = thread
            .comments
            .first()
            .map_or(("", ""), |(author, body)| (author, body));
        rows.push(Row {
            mark: thread.open.then_some(Mark::NeedsAnswer),
            text: text::honest(&format!("@{author}: {}", body.trim())).replace('\n', " "),
            detail: text::honest(&thread.place),
            thread: Some(at),
        });
    }
    rows
}

/// What is not in order for a merge, in the user's words.
pub fn open_points(info: &LandingInfo) -> Vec<String> {
    let mut points = Vec::new();
    if info.dirty > 0 {
        points.push(format!(
            "{} not committed",
            counted(info.dirty as usize, "change")
        ));
    }
    match info.unreviewed {
        Some(0) => {}
        Some(count) => points.push(format!("{} not reviewed", counted(count as usize, "hunk"))),
        None => points.push("the review could not be read".to_owned()),
    }
    if !info.conflicts.is_empty() {
        points.push(format!(
            "conflicts with {}: {}",
            info.base.as_deref().unwrap_or("the base"),
            info.conflicts.join(", ")
        ));
    }
    for each in &info.checks {
        let (_, text) = check(each);
        let failed = matches!(each.outcome, Some((outcome, false)) if outcome != Outcome::Pass);
        let passed = matches!(each.outcome, Some((Outcome::Pass, false)));
        if each.running || failed || (each.land && !passed) {
            points.push(format!("check {}: {text}", each.name));
        }
    }
    let Some(pull) = open_pull(info) else {
        return points.iter().map(|point| text::honest(point)).collect();
    };
    if info.unpushed > 0 {
        points.push(format!(
            "{} not in the pull request",
            counted(info.unpushed as usize, "commit")
        ));
    }
    if pull.draft {
        points.push("it is a draft".to_owned());
    }
    if pull.mergeable == Mergeable::Conflict && info.conflicts.is_empty() {
        points.push(format!("GitHub finds a conflict with {}", pull.base));
    }
    if !pull.allowed() {
        points.push(format!("GitHub: {}", pull.rules));
    }
    for job in pull.jobs.iter().filter(|job| job.ci != Ci::Passed) {
        points.push(format!(
            "ci {}: {}",
            job.name,
            if job.ci == Ci::Running {
                "running"
            } else {
                "failed"
            }
        ));
    }
    match pull.review {
        Review::Required => points.push("a review is required".to_owned()),
        Review::ChangesAsked => points.push("a review asks for changes".to_owned()),
        Review::None | Review::Approved => {}
    }
    let open = info.threads.iter().filter(|thread| thread.open).count();
    if open > 0 {
        points.push(format!("{} not resolved", counted(open, "comment")));
    }
    points.iter().map(|point| text::honest(point)).collect()
}

/// The question before a merge: what it does, and what is not in order.
/// `Err` says why there is nothing to ask.
pub fn merge(info: &LandingInfo) -> Result<Dialog, String> {
    let branch = info.branch.as_deref().unwrap_or("HEAD");
    if let Some(merged) = &info.merged {
        return Err(format!("{branch} landed as {}", merged.how));
    }
    let Some(base) = &info.base else {
        return Err(format!("{branch} has no base to land on"));
    };
    if info.doing.is_some() {
        return Err(format!("{branch} lands now"));
    }
    let commits = counted(info.commits as usize, "commit");
    let how = match info.method {
        Method::Squash => "as one commit",
        Method::Merge => "with a merge commit",
        Method::Rebase => "commit by commit",
    };
    let (mut lines, head, pull) = match open_pull(info) {
        Some(pull) => (
            vec![
                format!(
                    "Merges #{} {} into {}, {how}.",
                    pull.number, pull.title, pull.base
                ),
                format!(
                    "Runs gh in a tab, for commit {} only. GitHub's rules decide.",
                    short(&pull.head)
                ),
            ],
            pull.head.clone(),
            Some(pull.number),
        ),
        None => {
            if let Some(why) = &info.fixed {
                return Err(why.clone());
            }
            let needed: Vec<&str> = info
                .checks
                .iter()
                .filter(|check| check.land)
                .map(|check| check.name.as_str())
                .collect();
            (
                vec![
                    format!("Lands {commits} of {branch} on {base}, {how}."),
                    match needed.as_slice() {
                        [] => format!(
                            "Merges {base} into {branch}, then moves {base} to that source. No check has land = true, so nothing tests it."
                        ),
                        needed => format!(
                            "Merges {base} into {branch}, runs {}, then moves {base} to the source they passed on.",
                            needed.join(", ")
                        ),
                    },
                ],
                info.head.clone(),
                None,
            )
        }
    };
    lines = lines.iter().map(|line| text::honest(line)).collect();
    let points = open_points(info);
    if points.is_empty() {
        lines.push("Everything is in order.".to_owned());
    } else {
        lines.push("Not in order:".to_owned());
        lines.extend(points.into_iter().map(|point| format!("  {point}")));
    }
    Ok(Dialog::Confirm {
        title: "merge".to_owned(),
        lines,
        keys: vec![('y', "merge".to_owned())],
        purpose: Purpose::Land {
            worktree: info.worktree,
            head,
            pull,
        },
    })
}

/// What to do once a landing moved the base.
pub fn landed(worktree: u64, base: &str, commit: &str, push: Option<&str>) -> Dialog {
    let mut keys = Vec::new();
    if let Some(remote) = push {
        keys.push(('p', format!("push {base} to {remote}")));
    }
    keys.push(('x', "remove the worktree".to_owned()));
    Dialog::Confirm {
        title: "landed".to_owned(),
        lines: vec![format!("{base} is at {commit}.")],
        keys,
        purpose: Purpose::Landed { worktree },
    }
}

/// The question before the base goes to its remote.
pub fn push_base(worktree: u64, base: &str, remote: &str, ahead: u32) -> Dialog {
    Dialog::Confirm {
        title: "push".to_owned(),
        lines: vec![format!(
            "Push {} of {base} to {remote}.",
            counted(ahead as usize, "commit")
        )],
        keys: vec![('p', "push".to_owned())],
        purpose: Purpose::Landed { worktree },
    }
}

/// The choice of agent pane for `text`, below the lines to read first.
pub fn send(title: &str, lines: &[String], text: &str, agents: &[(u64, String)]) -> Dialog {
    let mut lines = lines.to_vec();
    if !lines.is_empty() {
        lines.push(String::new());
    }
    lines.extend(
        agents
            .iter()
            .enumerate()
            .map(|(at, (pane, kind))| format!("{} {kind} · pane {pane}", at + 1)),
    );
    Dialog::Confirm {
        title: title.to_owned(),
        lines,
        keys: (1..=agents.len())
            .map(|number| (char::from(b'0' + number as u8), format!("agent {number}")))
            .collect(),
        purpose: Purpose::SendText {
            text: text.to_owned(),
            panes: agents.iter().map(|(pane, _)| *pane).collect(),
        },
    }
}
