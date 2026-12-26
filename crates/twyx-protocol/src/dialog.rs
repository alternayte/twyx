//! The questions both clients put to the user: a line of text, a form, or
//! lines to read with the keys that answer them. Each client draws them in
//! its own style; the keys work the same in both.

use twyx_core::keys::{Chord, Key};

use crate::client::{FromDaemon, TaskItem, ToDaemon};
use crate::field::Field;
use crate::task::{Below, TaskForm};

/// What a prompt or a confirmation is for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Purpose {
    NewWorktree {
        project: u64,
    },
    RemoveWorktree {
        plan: u64,
    },
    TrustSetup {
        worktree: u64,
        hash: String,
    },
    /// Resume the focused pane's agent session, or all of the workspace's.
    Resume {
        this: u64,
        all: Vec<u64>,
    },
    Integrations,
    /// Start a task in this workspace's repository.
    NewTask {
        workspace: u64,
        /// The issue or pull request it starts from.
        item: Option<TaskItem>,
    },
    /// Start a loop in this worktree.
    NewLoop {
        worktree: u64,
    },
    /// An answer for the next step of a loop.
    LoopAnswer {
        id: u64,
    },
    /// A review note's text, for these lines.
    Note {
        worktree: u64,
        path: String,
        lines: (u32, u32),
    },
    /// The agent that reviews the worktree, and a line for its prompt.
    Reviewer {
        worktree: u64,
    },
    /// The new text of an agent's note, which keeps it.
    EditNote {
        note: u64,
    },
    /// A commit message for the worktree's staged changes.
    Commit {
        worktree: u64,
    },
    /// Push the worktree's branch.
    Push {
        worktree: u64,
    },
    /// A pull request's title and body.
    PullRequest {
        worktree: u64,
    },
    /// Trust a worktree's repository check file at this hash.
    TrustChecks {
        worktree: u64,
        hash: String,
    },
    /// A tab's new name; an empty one gives the tab its pane's title again.
    RenameTab {
        tab: u64,
    },
    /// Text to find in copy mode, as typed: down toward newer output, or
    /// up toward older output.
    CopySearch {
        down: bool,
    },
    /// Send a worktree's open notes to one of these agent panes, by digit.
    SendNotes {
        worktree: u64,
        panes: Vec<u64>,
    },
    /// Send this text to one of these agent panes, by digit.
    SendText {
        text: String,
        panes: Vec<u64>,
    },
    /// Land the branch at this commit, by its pull request or without one.
    Land {
        worktree: u64,
        head: String,
        pull: Option<u64>,
    },
    /// What to do after a landing: push the base, or remove the worktree.
    Landed {
        worktree: u64,
    },
    /// The agent and the cap of a loop that fixes a branch until it is
    /// ready to land.
    FixUntilReady {
        worktree: u64,
    },
    /// Open a link from pane output, after the user saw its target.
    OpenLink {
        target: String,
    },
    /// A directory to open as a project. On this machine tab completes it.
    OpenProject {
        completes: bool,
    },
    /// Open a pane where the user signs in on this machine.
    Reconnect {
        machine: String,
    },
    /// Open a pane that installs twyx on this machine.
    InstallOn {
        machine: String,
    },
    /// Close a pane or a tab whose panes run programs.
    Close {
        what: crate::client::Closing,
    },
}

impl Dialog {
    /// The question before a link from pane output opens (Invariant 14).
    pub fn open_link(target: &str) -> Self {
        Dialog::Confirm {
            title: "open link".to_owned(),
            lines: vec![twyx_core::text::printable(target)],
            keys: vec![('y', "open".to_owned())],
            purpose: Purpose::OpenLink {
                target: target.to_owned(),
            },
        }
    }
}

impl Purpose {
    /// Whether a prompt takes empty text.
    fn takes_empty(&self) -> bool {
        matches!(self, Purpose::RenameTab { .. })
    }

    /// Whether a prompt's text loses the spaces at its ends.
    fn trims(&self) -> bool {
        !matches!(self, Purpose::CopySearch { .. })
    }

    /// The line a form shows above its fields.
    pub fn hint(&self) -> Option<&'static str> {
        match self {
            Purpose::NewLoop { .. } => Some(
                "Each step is a fresh session with the prompt, until the agent reports done or the cap. Checks: names, comma separated; each step's report waits for them to pass.",
            ),
            Purpose::PullRequest { .. } => Some(
                "twyx watches the pull request. An agent kind in fix with starts a loop that fixes a failed CI run or a conflict and pushes, until it is ready or the cap.",
            ),
            Purpose::Reviewer { .. } => Some(
                "An agent of this kind reads the changes in a tab of its own and leaves its findings as proposed notes. The line goes at the end of its prompt.",
            ),
            Purpose::FixUntilReady { .. } => Some(
                "Each step is a fresh session with the failure, until the branch is ready to land or the cap. With a pull request, twyx pushes the branch after each step that passes the landing checks.",
            ),
            _ => None,
        }
    }

    /// What enter does in a form.
    pub fn submit(&self) -> &'static str {
        match self {
            Purpose::NewLoop { .. } | Purpose::FixUntilReady { .. } | Purpose::Reviewer { .. } => {
                "start"
            }
            _ => "create",
        }
    }
}

const NEW_TASK: &str = "From: a ref, or an issue or pull request by number, URL or from the list. Agents: kinds, comma separated, one worktree each; the last fills the count.";

/// A question that takes every key while it is open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Dialog {
    /// One line of text, such as a branch name.
    Prompt {
        title: String,
        text: Field,
        purpose: Purpose,
    },
    /// Fields to fill: label and value. Tab, up and down move between
    /// them, enter submits, esc declines.
    Form {
        title: String,
        fields: Vec<(String, Field)>,
        at: usize,
        purpose: Purpose,
    },
    /// The new task form.
    Task(Box<TaskForm>),
    /// Lines to read and the keys that answer them; esc declines.
    Confirm {
        title: String,
        lines: Vec<String>,
        keys: Vec<(char, String)>,
        purpose: Purpose,
    },
}

impl Dialog {
    pub fn title(&self) -> &str {
        match self {
            Dialog::Prompt { title, .. }
            | Dialog::Form { title, .. }
            | Dialog::Confirm { title, .. } => title,
            Dialog::Task(_) => "new task",
        }
    }

    /// What a form shows; `None` for the other questions.
    pub fn form(&self) -> Option<FormView> {
        let shown = |fields: &[(String, Field)]| {
            fields
                .iter()
                .map(|(label, value)| (label.clone(), value.line()))
                .collect()
        };
        match self {
            Dialog::Form {
                fields,
                at,
                purpose,
                ..
            } => Some(FormView {
                hint: purpose.hint(),
                fields: shown(fields),
                at: *at,
                below: Vec::new(),
                enter: purpose.submit(),
            }),
            Dialog::Task(form) => Some(FormView {
                hint: Some(NEW_TASK),
                fields: shown(form.fields()),
                at: form.at(),
                below: form.below(),
                enter: form.enter(),
            }),
            Dialog::Prompt { .. } | Dialog::Confirm { .. } => None,
        }
    }

    /// Tells the dialog the columns and rows a client has under a form's
    /// fields.
    pub fn fit(&mut self, cols: usize, rows: usize) {
        if let Dialog::Task(form) = self {
            form.fit(cols, rows);
        }
    }

    /// Takes what the daemon answered to an `Answer::Ask`.
    pub fn hear(&mut self, message: &FromDaemon) {
        if let Dialog::Task(form) = self {
            form.hear(message);
        }
    }
}

/// What a form shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormView {
    pub hint: Option<&'static str>,
    pub fields: Vec<(String, Field)>,
    /// The field being typed in.
    pub at: usize,
    pub below: Vec<Below>,
    /// What enter does.
    pub enter: &'static str,
}

/// What one key in a dialog comes to.
#[derive(Debug, Clone, PartialEq)]
pub enum Answer {
    Stay,
    /// Send this and keep the dialog, which hears the answer.
    Ask(ToDaemon),
    Close,
    Prompted {
        purpose: Purpose,
        text: String,
    },
    /// A form's values, in field order.
    Submitted {
        purpose: Purpose,
        values: Vec<String>,
    },
    /// A key the confirmation offered.
    Confirmed {
        purpose: Purpose,
        key: char,
    },
}

impl Dialog {
    pub fn key(&mut self, chord: Chord) -> Answer {
        let typed = match chord.key {
            Key::Char(ch) if !chord.ctrl && !chord.alt => Some(ch),
            _ => None,
        };
        match self {
            Dialog::Prompt { text, purpose, .. } => match chord.key {
                Key::Escape => Answer::Close,
                Key::Enter if purpose.takes_empty() || !text.as_str().trim().is_empty() => {
                    Answer::Prompted {
                        purpose: purpose.clone(),
                        text: if purpose.trims() {
                            text.as_str().trim().to_owned()
                        } else {
                            text.as_str().to_owned()
                        },
                    }
                }
                Key::Tab if *purpose == (Purpose::OpenProject { completes: true }) => {
                    text.set(crate::files::complete_directory(text.as_str()));
                    Answer::Stay
                }
                _ => {
                    text.key(chord);
                    Answer::Stay
                }
            },
            Dialog::Task(form) => form.key(chord),
            Dialog::Confirm { keys, purpose, .. } => match (chord.key, typed) {
                (Key::Escape, _) => Answer::Close,
                (_, Some(ch)) if keys.iter().any(|(key, _)| *key == ch) => Answer::Confirmed {
                    purpose: purpose.clone(),
                    key: ch,
                },
                _ => Answer::Stay,
            },
            Dialog::Form {
                fields,
                at,
                purpose,
                ..
            } => match chord.key {
                Key::Escape => Answer::Close,
                Key::Enter => Answer::Submitted {
                    purpose: purpose.clone(),
                    values: fields
                        .iter()
                        .map(|(_, value)| value.as_str().trim().to_owned())
                        .collect(),
                },
                Key::Tab if chord.shift => {
                    *at = (*at + fields.len() - 1) % fields.len().max(1);
                    Answer::Stay
                }
                Key::Tab | Key::Down => {
                    *at = (*at + 1) % fields.len().max(1);
                    Answer::Stay
                }
                Key::Up => {
                    *at = (*at + fields.len() - 1) % fields.len().max(1);
                    Answer::Stay
                }
                _ => {
                    if let Some((_, value)) = fields.get_mut(*at) {
                        value.key(chord);
                    }
                    Answer::Stay
                }
            },
        }
    }

    /// Pasted text goes where typing would, as one line.
    pub fn paste(&mut self, pasted: &str) {
        match self {
            Dialog::Prompt { text, .. } => {
                text.paste(pasted);
            }
            Dialog::Form { fields, at, .. } => {
                if let Some((_, value)) = fields.get_mut(*at) {
                    value.paste(pasted);
                }
            }
            Dialog::Task(form) => form.paste(pasted),
            Dialog::Confirm { .. } => {}
        }
    }
}

impl Dialog {
    /// The question before a pane or a tab closes with programs running
    /// in it: `y` closes, `n` and esc keep it.
    pub fn confirm_close(what: crate::client::Closing, programs: &[String]) -> Self {
        use crate::client::Closing;
        let tab = matches!(what, Closing::Tab(_) | Closing::FocusedTab);
        let names: Vec<String> = programs
            .iter()
            .map(|program| twyx_core::text::printable(program))
            .collect();
        let running = match names.as_slice() {
            [] => "a program".to_owned(),
            [one] => one.clone(),
            [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
        };
        Dialog::Confirm {
            title: if tab { "close tab" } else { "close pane" }.to_owned(),
            lines: vec![if tab {
                format!("Close the tab running {running}?")
            } else {
                format!("Close the pane running {running}?")
            }],
            keys: vec![('y', "close".to_owned()), ('n', "keep".to_owned())],
            purpose: Purpose::Close { what },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_form_field_is_a_text_field_and_a_value_filled_in_is_replaced() {
        let mut form = Dialog::Form {
            title: String::new(),
            fields: vec![
                ("name".to_owned(), Field::new()),
                ("count".to_owned(), Field::filled("1")),
            ],
            at: 0,
            purpose: Purpose::NewLoop { worktree: 1 },
        };
        let typed = |form: &mut Dialog, text: &str| {
            for ch in text.chars() {
                form.key(Chord::plain(Key::Char(ch)));
            }
        };
        typed(&mut form, "fix it");
        form.key(Chord::ctrl(Key::Char('w')));
        typed(&mut form, "bug");
        form.key(Chord::ctrl(Key::Char('a')));
        form.key(Chord::ctrl(Key::Char('d')));
        typed(&mut form, "F");
        form.key(Chord::plain(Key::Tab));
        typed(&mut form, "3");
        form.key(Chord::plain(Key::Up));
        form.key(Chord::plain(Key::End));
        form.paste("\tnow\n");
        assert_eq!(
            form.key(Chord::plain(Key::Enter)),
            Answer::Submitted {
                purpose: Purpose::NewLoop { worktree: 1 },
                values: vec!["Fix bug now".to_owned(), "3".to_owned()],
            }
        );
    }

    #[test]
    fn tab_in_the_open_project_prompt_completes_directories() {
        let root = std::env::temp_dir().join(format!("twyx-complete-{}", std::process::id()));
        for directory in ["alpha", "alpine", "beta", ".hidden"] {
            std::fs::create_dir_all(root.join(directory)).unwrap();
        }
        std::fs::write(root.join("bee.txt"), "").unwrap();
        let root = root.to_string_lossy().into_owned();
        let tab = |text: &str| {
            let mut dialog = Dialog::Prompt {
                title: String::new(),
                text: Field::with(text),
                purpose: Purpose::OpenProject { completes: true },
            };
            assert_eq!(dialog.key(Chord::plain(Key::Tab)), Answer::Stay);
            let Dialog::Prompt { text, .. } = dialog else {
                unreachable!()
            };
            text.as_str().to_owned()
        };
        assert_eq!(
            tab(&format!("{root}/b")),
            format!("{root}/beta/"),
            "files never complete"
        );
        assert_eq!(
            tab(&format!("{root}/al")),
            format!("{root}/alp"),
            "the common start"
        );
        assert_eq!(tab(&format!("{root}/alph")), format!("{root}/alpha/"));
        assert_eq!(tab(&format!("{root}/.h")), format!("{root}/.hidden/"));
        assert_eq!(
            tab(&format!("{root}/x")),
            format!("{root}/x"),
            "no match keeps the text"
        );
        std::fs::remove_dir_all(&root).unwrap();
    }
}
