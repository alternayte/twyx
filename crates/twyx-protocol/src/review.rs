//! The review leaf both clients share: what each worktree's review holds,
//! where the user is in each leaf, and what a key in a leaf asks for.

use std::collections::HashMap;
use std::time::Instant;

use twyx_core::diff::LineKind;
use twyx_core::keys::{Chord, Key};
use twyx_core::layout::LeafId;
use twyx_core::text;

use crate::client::{
    GitState, NoteDecision, NoteInfo, NoteState, Overview, PaneInfo, ReviewInfo, ToDaemon,
};
use crate::dialog::{Dialog, Purpose};
use crate::field::Field;

/// Where the user is in one review leaf.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Cursor {
    pub file: usize,
    pub hunk: usize,
    /// Whether to show the other layout than the width chooses: two sides
    /// when the diff is wide enough, else one.
    pub flip: bool,
    /// The proposed note chosen last.
    pub note: Option<u64>,
}

/// What a key in a review leaf asks for.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Send(ToDaemon),
    /// Ask for a note's text, for these lines of this file.
    Note {
        path: String,
        lines: (u32, u32),
    },
    /// Choose the agent pane that gets the open notes.
    SendNotes,
    /// Ask for the agent that reviews the changes.
    Reviewer,
    /// Edit an agent's note, which keeps it.
    EditNote {
        note: u64,
        body: String,
    },
    /// Ask for a commit message.
    Commit,
    /// Ask before pushing the branch.
    Push,
    /// Ask for a pull request's title and body.
    PullRequest,
}

impl Action {
    /// The question an action asks before it does anything; `None` for a
    /// request, and for sending notes, which needs the agent panes.
    pub fn dialog(&self, worktree: u64, default_agent: Option<&str>) -> Option<Dialog> {
        Some(match self {
            Action::Send(_) | Action::SendNotes => return None,
            Action::Note { path, lines } => Dialog::Prompt {
                title: format!("note on {path} lines {}-{}", lines.0, lines.1),
                text: Field::new(),
                purpose: Purpose::Note {
                    worktree,
                    path: path.clone(),
                    lines: *lines,
                },
            },
            Action::Reviewer => Dialog::Form {
                title: "review by an agent".to_owned(),
                fields: vec![
                    (
                        "agent".to_owned(),
                        default_agent.map_or_else(Field::new, Field::filled),
                    ),
                    ("line".to_owned(), Field::new()),
                ],
                at: 0,
                purpose: Purpose::Reviewer { worktree },
            },
            Action::EditNote { note, body } => Dialog::Prompt {
                title: "edit and keep the note".to_owned(),
                text: Field::with(body.clone()),
                purpose: Purpose::EditNote { note: *note },
            },
            Action::Commit => Dialog::Prompt {
                title: "commit message".to_owned(),
                text: Field::new(),
                purpose: Purpose::Commit { worktree },
            },
            Action::Push => Dialog::Confirm {
                title: "push".to_owned(),
                lines: vec![
                    "Push this worktree's branch to its remote. The first push sets the upstream."
                        .to_owned(),
                ],
                keys: vec![('y', "push".to_owned())],
                purpose: Purpose::Push { worktree },
            },
            Action::PullRequest => Dialog::Form {
                title: "pull request".to_owned(),
                fields: vec![
                    ("title".to_owned(), Field::new()),
                    ("body".to_owned(), Field::new()),
                    ("fix with".to_owned(), Field::new()),
                    ("cap".to_owned(), Field::new()),
                ],
                at: 0,
                purpose: Purpose::PullRequest { worktree },
            },
        })
    }
}

/// The choice of agent pane for a worktree's open notes: the first nine
/// agent panes of `panes`, or `None` when no agent runs there.
pub fn notes_target<'a>(
    worktree: u64,
    panes: impl IntoIterator<Item = &'a PaneInfo>,
) -> Option<Dialog> {
    let agents: Vec<&PaneInfo> = panes
        .into_iter()
        .filter(|info| info.agent.is_some())
        .take(9)
        .collect();
    if agents.is_empty() {
        return None;
    }
    let lines = agents
        .iter()
        .enumerate()
        .map(|(number, info)| {
            let kind = info.agent.as_ref().map_or("", |agent| agent.kind.as_str());
            format!("{} {kind} · {}", number + 1, info.name)
        })
        .collect();
    let keys = (1..=agents.len())
        .map(|number| (char::from(b'0' + number as u8), format!("pane {number}")))
        .collect();
    Some(Dialog::Confirm {
        title: "send the open notes to".to_owned(),
        lines,
        keys,
        purpose: Purpose::SendNotes {
            worktree,
            panes: agents.iter().map(|info| info.pane).collect(),
        },
    })
}

/// The keys of a focused review leaf, for its key line: rows of key
/// and word.
pub const KEYS: [&[(&str, &str)]; 3] = [
    &[
        ("j k", "file"),
        ("n p", "hunk"),
        ("space", "mark hunk"),
        ("f", "mark file"),
        ("s", "sides"),
        ("c", "note"),
        ("S", "send notes"),
        ("r", "reload"),
    ],
    &[
        ("a A", "stage hunk, file"),
        ("u U", "unstage hunk, file"),
        ("+ -", "stage, unstage all"),
        ("R", "stage reviewed"),
        ("C", "commit"),
        ("P", "push"),
        ("O", "pull request"),
    ],
    &[
        ("g", "review by an agent"),
        ("] [", "proposed note"),
        ("y", "keep"),
        ("e", "edit"),
        ("d", "dismiss"),
    ],
];

/// The proposed notes on a file, from its first line on.
pub fn proposed<'a>(notes: &'a [NoteInfo], path: &str) -> Vec<&'a NoteInfo> {
    let mut found: Vec<&NoteInfo> = notes
        .iter()
        .filter(|note| note.state == NoteState::Proposed && note.path == path)
        .collect();
    found.sort_by_key(|note| (note.lines, note.note));
    found
}

/// The proposed notes on the files of a review.
pub fn proposed_count(info: &ReviewInfo, notes: &[NoteInfo]) -> usize {
    info.files
        .iter()
        .map(|file| proposed(notes, &file.path).len())
        .sum()
}

/// The proposed note of a file that keep, edit and dismiss are about, which
/// both clients show whole: the one chosen last, else the file's first.
pub fn chosen<'a>(notes: &'a [NoteInfo], cursor: Cursor, path: &str) -> Option<&'a NoteInfo> {
    let found = proposed(notes, path);
    found
        .iter()
        .find(|note| Some(note.note) == cursor.note)
        .or(found.first())
        .copied()
}

/// A note as the user reads it: its lines, its author and state, and its
/// text with nothing hidden.
pub fn note_text(note: &NoteInfo) -> String {
    let agent = note.agent.as_ref().map(|agent| agent.kind.as_str());
    let state = match note.state {
        NoteState::Open | NoteState::Dismissed => None,
        NoteState::Sent => Some("sent"),
        NoteState::Outdated => Some("outdated"),
        NoteState::Proposed => Some("proposed"),
    };
    let words: Vec<&str> = agent.into_iter().chain(state).collect();
    let words = match words.is_empty() {
        true => String::new(),
        false => format!(" ({})", words.join(", ")),
    };
    let lines = match note.lines {
        (first, last) if first == last => first.to_string(),
        (first, last) => format!("{first}-{last}"),
    };
    format!("✎ {lines}{words}: {}", text::honest(&note.body))
}

#[derive(Debug, Default)]
pub struct Reviews {
    pub infos: HashMap<u64, ReviewInfo>,
    pub notes: HashMap<u64, Vec<NoteInfo>>,
    pub cursors: HashMap<LeafId, Cursor>,
    /// Each asked worktree's Git state when it was asked for, and when.
    asked: HashMap<u64, (Option<GitState>, Instant)>,
}

impl Reviews {
    /// Requests for the reviews that `shown` leaves need: not asked for
    /// yet, asked for before the worktree's Git state last changed, or
    /// asked for a refresh interval ago.
    pub fn wanted(&mut self, shown: &[u64], overview: Option<&Overview>) -> Vec<ToDaemon> {
        let mut requests = Vec::new();
        for worktree in shown {
            let git = overview
                .iter()
                .flat_map(|overview| &overview.projects)
                .flat_map(|project| &project.worktrees)
                .find(|each| each.worktree == *worktree)
                .and_then(|each| each.git.clone());
            let fresh = self.asked.get(worktree).is_some_and(|(seen, at)| {
                *seen == git && at.elapsed() < twyx_core::tuning::REVIEW_REFRESH
            });
            if !fresh {
                self.asked.insert(*worktree, (git, Instant::now()));
                requests.push(ToDaemon::Review {
                    worktree: *worktree,
                });
                requests.push(ToDaemon::Notes {
                    worktree: *worktree,
                });
            }
        }
        requests
    }

    pub fn answer(&mut self, info: ReviewInfo) {
        self.infos.insert(info.worktree, info);
    }

    /// The cursor of a leaf, kept inside the worktree's files.
    pub fn cursor(&self, leaf: LeafId, worktree: u64) -> Cursor {
        let mut cursor = self.cursors.get(&leaf).copied().unwrap_or_default();
        let files = self.infos.get(&worktree).map_or(0, |info| info.files.len());
        cursor.file = cursor.file.min(files.saturating_sub(1));
        cursor
    }

    /// Takes a key for the review leaf `leaf` of `worktree`.
    pub fn key(&mut self, leaf: LeafId, worktree: u64, chord: Chord) -> Option<Action> {
        let info = self.infos.get(&worktree)?;
        let cursor = self.cursors.entry(leaf).or_default();
        let files = &info.files;
        cursor.file = cursor.file.min(files.len().saturating_sub(1));
        let hunks = files
            .get(cursor.file)
            .and_then(|file| file.diff.as_ref())
            .map_or(0, |diff| diff.hunks.len());
        let typed = match chord.key {
            Key::Char(ch) if !chord.ctrl && !chord.alt => Some(ch),
            _ => None,
        };
        match (chord.key, typed) {
            (Key::Down, _) | (_, Some('j')) => {
                cursor.file = (cursor.file + 1).min(files.len().saturating_sub(1));
                cursor.hunk = 0;
            }
            (Key::Up, _) | (_, Some('k')) => {
                cursor.file = cursor.file.saturating_sub(1);
                cursor.hunk = 0;
            }
            (_, Some('n')) => cursor.hunk = (cursor.hunk + 1).min(hunks.saturating_sub(1)),
            (_, Some('p')) => cursor.hunk = cursor.hunk.saturating_sub(1),
            (_, Some('s')) => cursor.flip = !cursor.flip,
            (_, Some('r')) => return Some(Action::Send(ToDaemon::Review { worktree })),
            (Key::Enter, _) | (_, Some(' ')) => {
                let file = files.get(cursor.file)?;
                let hunk = file.diff.as_ref()?.hunks.get(cursor.hunk)?;
                return Some(Action::Send(ToDaemon::MarkReviewed {
                    worktree,
                    path: file.path.clone(),
                    hunks: Some(vec![hunk.id()]),
                }));
            }
            (_, Some('f')) => {
                let file = files.get(cursor.file).filter(|file| file.diff.is_some())?;
                return Some(Action::Send(ToDaemon::MarkReviewed {
                    worktree,
                    path: file.path.clone(),
                    hunks: None,
                }));
            }
            (_, Some('c')) => {
                let file = files.get(cursor.file)?;
                let hunk = file.diff.as_ref()?.hunks.get(cursor.hunk)?;
                let count = hunk
                    .lines
                    .iter()
                    .filter(|line| matches!(line.kind, LineKind::Context | LineKind::Added))
                    .count() as u32;
                let first = hunk.new_start.max(1);
                return Some(Action::Note {
                    path: file.path.clone(),
                    lines: (first, first + count.max(1) - 1),
                });
            }
            (_, Some('S')) => return Some(Action::SendNotes),
            (_, Some('g')) => return Some(Action::Reviewer),
            (_, Some(key @ (']' | '['))) => {
                let notes = self.notes.get(&worktree).map_or(&[][..], Vec::as_slice);
                let mut found: Vec<(usize, &NoteInfo)> = files
                    .iter()
                    .enumerate()
                    .flat_map(|(index, file)| {
                        proposed(notes, &file.path)
                            .into_iter()
                            .map(move |note| (index, note))
                    })
                    .collect();
                let place = |(file, note): &(usize, &NoteInfo)| (*file, note.lines, note.note);
                let at = files
                    .get(cursor.file)
                    .and_then(|file| chosen(notes, *cursor, &file.path))
                    .map_or((cursor.file, (0, 0), 0), |note| place(&(cursor.file, note)));
                // The first proposed note of a file is chosen before a key
                // goes to it; then the key goes on from there.
                if key == '[' {
                    found.reverse();
                }
                let next = found.iter().find(|each| match key {
                    '[' => place(each) < at,
                    _ => place(each) > at,
                });
                let (file, note) = next.or(found.first()).copied()?;
                cursor.file = file;
                cursor.note = Some(note.note);
                cursor.hunk = files[file].diff.as_ref().map_or(0, |diff| {
                    diff.hunks
                        .iter()
                        .rposition(|hunk| hunk.new_start <= note.lines.0)
                        .unwrap_or(0)
                });
            }
            (_, Some(key @ ('y' | 'e' | 'd'))) => {
                let notes = self.notes.get(&worktree)?;
                let note = chosen(notes, *cursor, &files.get(cursor.file)?.path)?;
                let decision = match key {
                    'y' => NoteDecision::Keep,
                    'd' => NoteDecision::Dismiss,
                    _ => {
                        return Some(Action::EditNote {
                            note: note.note,
                            body: note.body.clone(),
                        });
                    }
                };
                return Some(Action::Send(ToDaemon::DecideNote {
                    note: note.note,
                    decision,
                }));
            }
            (_, Some(key @ ('a' | 'u' | 'A' | 'U'))) => {
                let file = files.get(cursor.file)?;
                let hunk = file
                    .diff
                    .as_ref()
                    .and_then(|diff| diff.hunks.get(cursor.hunk))
                    .filter(|_| key.is_lowercase());
                return Some(Action::Send(ToDaemon::Stage {
                    worktree,
                    path: Some(file.path.clone()),
                    hunks: hunk.map(|hunk| vec![hunk.id()]),
                    unstage: key.eq_ignore_ascii_case(&'u'),
                }));
            }
            (_, Some(key @ ('+' | '-'))) => {
                return Some(Action::Send(ToDaemon::Stage {
                    worktree,
                    path: None,
                    hunks: None,
                    unstage: key == '-',
                }));
            }
            (_, Some('R')) => return Some(Action::Send(ToDaemon::StageReviewed { worktree })),
            (_, Some('C')) => return Some(Action::Commit),
            (_, Some('P')) => return Some(Action::Push),
            (_, Some('O')) => return Some(Action::PullRequest),
            _ => {}
        }
        None
    }

    /// Chooses a file of a leaf with the mouse.
    pub fn choose_file(&mut self, leaf: LeafId, file: usize) {
        let cursor = self.cursors.entry(leaf).or_default();
        if cursor.file != file {
            cursor.file = file;
            cursor.hunk = 0;
        }
    }

    /// Chooses a hunk of a leaf's file with the mouse.
    pub fn choose_hunk(&mut self, leaf: LeafId, hunk: usize) {
        self.cursors.entry(leaf).or_default().hunk = hunk;
    }
}

/// One line of one side: its index in the hunk, its number in the file,
/// and its text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SideLine<'a> {
    pub index: usize,
    pub number: u32,
    pub text: &'a str,
}

/// One row of a diff shown on two sides.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SideRow<'a> {
    /// A context line on both sides, with its old and new line numbers.
    Same {
        index: usize,
        old: u32,
        new: u32,
        text: &'a str,
    },
    /// A removed line and the added line beside it; either may be missing.
    Pair(Option<SideLine<'a>>, Option<SideLine<'a>>),
}

/// A hunk's lines as two sides: each run of removed lines beside the run of
/// added lines that follows it.
pub fn sides(hunk: &twyx_core::diff::Hunk) -> Vec<SideRow<'_>> {
    fn flush<'a>(
        rows: &mut Vec<SideRow<'a>>,
        removed: &mut Vec<SideLine<'a>>,
        added: &mut Vec<SideLine<'a>>,
    ) {
        for at in 0..removed.len().max(added.len()) {
            rows.push(SideRow::Pair(
                removed.get(at).copied(),
                added.get(at).copied(),
            ));
        }
        removed.clear();
        added.clear();
    }
    let mut rows = Vec::new();
    let mut removed = Vec::new();
    let mut added = Vec::new();
    for (index, (line, (old, new))) in hunk.lines.iter().zip(hunk.numbers()).enumerate() {
        let side = |number: Option<u32>| SideLine {
            index,
            number: number.unwrap_or(0),
            text: line.text.as_str(),
        };
        match line.kind {
            LineKind::Removed => removed.push(side(old)),
            LineKind::Added => added.push(side(new)),
            LineKind::Context => {
                flush(&mut rows, &mut removed, &mut added);
                rows.push(SideRow::Same {
                    index,
                    old: old.unwrap_or(0),
                    new: new.unwrap_or(0),
                    text: &line.text,
                });
            }
            LineKind::NoNewline => {}
        }
    }
    flush(&mut rows, &mut removed, &mut added);
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::{IndexState, ReviewFile, Reviewed};

    fn info() -> ReviewInfo {
        let diff = twyx_core::diff::parse(
            "diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n@@ -1,2 +1,2 @@\n-one\n+ONE\n two\n@@ -9,1 +9,2 @@\n nine\n+ten\n",
        );
        ReviewInfo {
            worktree: 3,
            base_ref: "refs/heads/main".to_owned(),
            base: "abc".to_owned(),
            files: vec![
                ReviewFile {
                    path: "a.txt".to_owned(),
                    reviewed: Reviewed::Partly,
                    diff: diff.into_iter().next(),
                    index: IndexState::Unstaged,
                },
                ReviewFile {
                    path: "b.txt".to_owned(),
                    reviewed: Reviewed::Yes,
                    diff: None,
                    index: IndexState::Committed,
                },
            ],
            error: None,
        }
    }

    #[test]
    fn keys_move_through_hunks_and_mark_the_chosen_one() {
        let mut reviews = Reviews::default();
        assert_eq!(
            reviews.wanted(&[3, 3], None).len(),
            2,
            "the review and its notes, asked once"
        );
        reviews.answer(info());
        let leaf = LeafId(1);
        let key = |ch| Chord::plain(Key::Char(ch));
        assert_eq!(reviews.key(leaf, 3, key('n')), None);
        let second = info().files[0].diff.as_ref().unwrap().hunks[1].id();
        assert_eq!(
            reviews.key(leaf, 3, key(' ')),
            Some(Action::Send(ToDaemon::MarkReviewed {
                worktree: 3,
                path: "a.txt".to_owned(),
                hunks: Some(vec![second]),
            }))
        );
        assert_eq!(
            reviews.key(leaf, 3, key('c')),
            Some(Action::Note {
                path: "a.txt".to_owned(),
                lines: (9, 10),
            }),
            "a note covers the hunk's lines in the file as it is now"
        );
        reviews.key(leaf, 3, key('j'));
        assert_eq!(
            reviews.key(leaf, 3, key('f')),
            None,
            "a reviewed file has nothing to mark"
        );
        assert_eq!(
            reviews.key(leaf, 3, key('r')),
            Some(Action::Send(ToDaemon::Review { worktree: 3 }))
        );
    }

    #[test]
    fn the_keys_go_through_the_proposed_notes_and_decide_on_the_shown_one() {
        let mut reviews = Reviews::default();
        reviews.answer(info());
        let note = |note, path: &str, line, state| NoteInfo {
            note,
            path: path.to_owned(),
            lines: (line, line),
            body: "why".to_owned(),
            state,
            agent: None,
        };
        reviews.notes.insert(
            3,
            vec![
                note(1, "b.txt", 1, NoteState::Proposed),
                note(2, "a.txt", 10, NoteState::Proposed),
                note(3, "a.txt", 1, NoteState::Open),
                note(4, "a.txt", 2, NoteState::Proposed),
            ],
        );
        let leaf = LeafId(1);
        let mut press = |ch| {
            let action = reviews.key(leaf, 3, Chord::plain(Key::Char(ch)));
            (action, reviews.cursor(leaf, 3))
        };
        let keep = |note| {
            Some(Action::Send(ToDaemon::DecideNote {
                note,
                decision: NoteDecision::Keep,
            }))
        };
        assert_eq!(press('y').0, keep(4), "the first one of the file shows");
        let (_, at) = press(']');
        assert_eq!((at.file, at.hunk, at.note), (0, 1, Some(2)));
        assert_eq!(press('y').0, keep(2));
        assert_eq!(press(']').1.note, Some(1), "on to the next file");
        assert_eq!(press(']').1.note, Some(4), "and round again");
        assert_eq!(press('[').1.note, Some(1));
    }

    #[test]
    fn two_sides_pair_removed_lines_with_the_added_lines_after_them() {
        let diff = twyx_core::diff::parse(
            "diff --git a/a b/a\n--- a/a\n+++ b/a\n@@ -1,3 +1,3 @@\n keep\n-old\n+new\n+more\n",
        );
        let hunk = &diff[0].hunks[0];
        assert_eq!(
            sides(hunk),
            vec![
                SideRow::Same {
                    index: 0,
                    old: 1,
                    new: 1,
                    text: "keep",
                },
                SideRow::Pair(
                    Some(SideLine {
                        index: 1,
                        number: 2,
                        text: "old",
                    }),
                    Some(SideLine {
                        index: 2,
                        number: 2,
                        text: "new",
                    }),
                ),
                SideRow::Pair(
                    None,
                    Some(SideLine {
                        index: 3,
                        number: 3,
                        text: "more",
                    }),
                ),
            ]
        );
    }
}
