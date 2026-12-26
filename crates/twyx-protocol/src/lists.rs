//! The inbox and checks lists both clients share: their keys and the text
//! of each row.

use twyx_core::inbox::Reason;
use twyx_core::keys::{Chord, Key};
use twyx_core::landing::State;
use twyx_core::text::width;

use crate::client::{CheckInfo, InboxItem, Overview, ToDaemon};

/// What a key in the inbox list asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InboxKey {
    Stay,
    Close,
    /// Show the item's pane.
    Jump(u64),
    /// Show the landing of the item's worktree.
    Landing(u64),
    /// Show the review of this worktree, which an agent reviewed.
    Review(u64),
    /// Ask to remove the item's worktree, whose branch landed.
    CleanUp(u64),
    Unread(u64),
    Dismiss(u64),
    /// Move the item's loop on: the approved step, or a fresh step.
    Continue(u64),
    /// Type an answer for the next step of the item's loop.
    Answer(u64),
}

/// Takes a key in the inbox list, with `selected` its cursor.
pub fn inbox_key(selected: &mut usize, items: &[InboxItem], chord: Chord) -> InboxKey {
    *selected = (*selected).min(items.len().saturating_sub(1));
    let item = items.get(*selected);
    match (chord.key, typed(chord)) {
        (Key::Escape, _) => InboxKey::Close,
        (Key::Up, _) | (_, Some('k')) => {
            *selected = selected.saturating_sub(1);
            InboxKey::Stay
        }
        (Key::Down, _) | (_, Some('j')) => {
            *selected = (*selected + 1).min(items.len().saturating_sub(1));
            InboxKey::Stay
        }
        (Key::Enter, _) => item.map_or(InboxKey::Stay, open),
        (_, Some('u')) => item.map_or(InboxKey::Stay, |item| InboxKey::Unread(item.item)),
        (_, Some('x')) => item.map_or(InboxKey::Stay, |item| InboxKey::Dismiss(item.item)),
        (_, Some('c')) => item
            .and_then(|item| item.looped.as_ref())
            .filter(|looped| looped.state.continues())
            .map_or(InboxKey::Stay, |looped| InboxKey::Continue(looped.id)),
        (_, Some('a')) => item
            .and_then(|item| item.looped.as_ref())
            .filter(|looped| looped.answers && looped.state.continues())
            .map_or(InboxKey::Stay, |looped| InboxKey::Answer(looped.id)),
        _ => InboxKey::Stay,
    }
}

/// What choosing an inbox item does: its pane shows, or its landing, or the
/// review an agent made, or
/// the cleanup of a branch that landed.
pub fn open(item: &InboxItem) -> InboxKey {
    if let Some(review) = &item.review {
        return InboxKey::Review(review.worktree);
    }
    match (&item.landing, item.pane) {
        (Some(landing), _) if landing.state == State::Merged => InboxKey::CleanUp(landing.worktree),
        (Some(landing), _) => InboxKey::Landing(landing.worktree),
        (None, Some(pane)) => InboxKey::Jump(pane),
        (None, None) => InboxKey::Stay,
    }
}

/// What shows an inbox item's pane: its leaf, wherever it is, or a new tab
/// for a pane without one.
pub fn jump(pane: u64, overview: Option<&Overview>) -> ToDaemon {
    overview
        .into_iter()
        .flat_map(|overview| &overview.workspaces)
        .flat_map(|workspace| &workspace.panes)
        .find(|each| each.pane == pane)
        .map_or(ToDaemon::ShowPane { pane }, |each| ToDaemon::FocusLeaf {
            leaf: each.leaf,
        })
}

/// The keys of the inbox list, for its hint line: the way out first, and two
/// spaces between hints.
pub const INBOX_KEYS: &str = "esc close  enter open  c continue  a answer  u unread  x dismiss";

/// The hints of a hint line that fit whole in `room` cells.
pub fn fitting(hints: &str, room: usize) -> &str {
    let mut end = hints.len();
    while width(&hints[..end]) > room {
        match hints[..end].rfind("  ") {
            Some(before) => end = before,
            None => return "",
        }
    }
    &hints[..end]
}

/// What a key in the checks list asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckKey {
    Stay,
    Close,
    Run(String),
    /// Show the check's last run.
    Show(String),
    Cancel(String),
    /// Ask to trust the repository check file.
    Trust,
}

/// Takes a key in the checks list, with `selected` its cursor.
pub fn checks_key(selected: &mut usize, checks: &[CheckInfo], chord: Chord) -> CheckKey {
    *selected = (*selected).min(checks.len().saturating_sub(1));
    let name = checks.get(*selected).map(|entry| entry.check.name.clone());
    match (chord.key, typed(chord)) {
        (Key::Escape, _) => CheckKey::Close,
        (Key::Up, _) | (_, Some('k')) => {
            *selected = selected.saturating_sub(1);
            CheckKey::Stay
        }
        (Key::Down, _) | (_, Some('j')) => {
            *selected = (*selected + 1).min(checks.len().saturating_sub(1));
            CheckKey::Stay
        }
        (Key::Enter, _) | (_, Some('r')) => name.map_or(CheckKey::Stay, CheckKey::Run),
        (_, Some('o')) => name.map_or(CheckKey::Stay, CheckKey::Show),
        (_, Some('x')) => name.map_or(CheckKey::Stay, CheckKey::Cancel),
        (_, Some('t')) => CheckKey::Trust,
        _ => CheckKey::Stay,
    }
}

/// The keys of the checks list, for its hint line.
pub fn checks_keys(untrusted: bool) -> &'static str {
    if untrusted {
        "esc close  enter run  o output  x cancel  t trust checks"
    } else {
        "esc close  enter run  o output  x cancel"
    }
}

pub(crate) fn typed(chord: Chord) -> Option<char> {
    match chord.key {
        Key::Char(ch) if !chord.ctrl && !chord.alt => Some(ch),
        _ => None,
    }
}

/// Milliseconds since the Unix epoch.
pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_millis() as u64)
}

/// An age in the largest whole unit.
pub fn age(ms: u64) -> String {
    let seconds = ms / 1000;
    match seconds {
        0..60 => format!("{seconds}s"),
        60..3600 => format!("{}m", seconds / 60),
        3600..86_400 => format!("{}h", seconds / 3600),
        _ => format!("{}d", seconds / 86_400),
    }
}

/// Where an inbox item is: ` · project / worktree`, after the machine when
/// it is not this one; or nothing.
pub fn place(item: &InboxItem) -> String {
    let place = match (&item.project, &item.worktree) {
        (Some(project), Some(worktree)) => format!(" · {project} / {worktree}"),
        (Some(project), None) => format!(" · {project}"),
        (None, _) => String::new(),
    };
    match &item.machine {
        Some(machine) => format!(" · {machine}{place}"),
        None => place,
    }
}

/// What an inbox item says: its loop's state and detail, else its pane's
/// name with what the agent or program in it says.
pub fn summary(item: &InboxItem) -> String {
    if let Some(review) = &item.review {
        return format!(
            "{}: {}",
            review.agent,
            twyx_core::review::summary(review.findings, review.changed)
        );
    }
    match (&item.looped, &item.message) {
        (Some(looped), _) => format!("loop {}: {}", looped.state.name(), looped.detail),
        (None, Some(message)) => format!(
            "{}: {}",
            item.title,
            twyx_core::inbox::plain(message, twyx_core::tuning::NOTIFY_TEXT_MAX)
        ),
        (None, None) => item.title.clone(),
    }
}

/// An inbox item's state word: its mark's, else its reason's. A pane that
/// asked for the user and has no state now waits no longer; what an item on
/// a machine out of reach does now is not known.
pub fn state(item: &InboxItem) -> &'static str {
    if item.offline {
        return "offline";
    }
    if let Some(landing) = &item.landing {
        return landing.state.word();
    }
    if item.review.is_some() {
        return "review done";
    }
    match (item.mark, item.reason) {
        (Some(mark), _) => mark.word(),
        (None, Reason::NeedsApproval) => "no longer waits",
        (None, reason) => reason.name(),
    }
}

/// A check's last result and how long ago it ended, or what stands in for
/// them.
pub fn result(entry: &CheckInfo, now: u64) -> (String, String) {
    match &entry.run {
        None => ("never run".to_owned(), String::new()),
        Some(run) => match run.outcome {
            None => ("running".to_owned(), String::new()),
            Some(outcome) => (
                twyx_core::check::label(outcome, run.stale),
                age(now.saturating_sub(run.ended_ms.unwrap_or(now))),
            ),
        },
    }
}
