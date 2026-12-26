//! The command palette and the workspace switcher both clients show: what
//! they offer, how typing narrows it, and what a choice sends.

use twyx_core::keys::{Chord, Command, Key, Keymap};
use twyx_core::layout::{Leaf, LeafId};
use twyx_core::palette::{Found, search};

use crate::client::{Overview, ToDaemon, WorkspaceInfo};
use crate::field::{Edit, Field};
use crate::sidebar::Target;

/// What a palette entry does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Choice {
    Command(Command),
    Tab(u64),
    Leaf(LeafId),
    /// Show a pane: its leaf, or a new tab for a pane without one.
    Pane(u64),
    /// Show a workspace, or open a worktree that has none.
    Go(Target),
    /// Open a file of the shown workspace in Neovim.
    File(String),
    /// Something on a machine that is not in view; `None` is the client's
    /// own.
    On {
        machine: Option<String>,
        choice: Box<Choice>,
    },
}

impl Choice {
    /// The request a choice sends to its machine; a command runs in the
    /// client instead.
    pub fn request(&self) -> Option<ToDaemon> {
        Some(match self {
            Choice::Command(_) | Choice::Go(Target::Machine) => return None,
            Choice::On { choice, .. } => return choice.request(),
            Choice::Tab(tab) => ToDaemon::SelectTab { tab: *tab },
            Choice::Leaf(leaf) => ToDaemon::FocusLeaf { leaf: *leaf },
            Choice::Pane(pane) => ToDaemon::ShowPane { pane: *pane },
            Choice::Go(Target::Workspace(workspace)) => ToDaemon::SwitchWorkspace {
                workspace: *workspace,
            },
            Choice::Go(Target::Open(path)) => ToDaemon::Open {
                path: path.clone(),
                switch: true,
            },
            Choice::Go(Target::Pane(leaf)) => ToDaemon::FocusLeaf { leaf: *leaf },
            Choice::File(path) => crate::files::open(path.clone()),
        })
    }
}

/// One line of the palette, before the query narrows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub label: String,
    /// What the entry is, or the keys of a command.
    pub kind: String,
    pub choice: Choice,
}

/// What a picker offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Scope {
    /// Everything.
    #[default]
    Palette,
    /// The projects, worktrees, workspaces and agent sessions alone.
    Switcher,
    /// The files of the shown workspace alone: quick open.
    Files,
}

impl Scope {
    pub fn title(self) -> &'static str {
        match self {
            Scope::Palette => "palette",
            Scope::Switcher => "workspaces",
            Scope::Files => "open file",
        }
    }
}

/// The palette, the switcher or quick open while it is open.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Picker {
    pub query: Field,
    pub selected: usize,
    pub scope: Scope,
}

/// What one key in the palette comes to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pick {
    Stay,
    Close,
    Choose(Choice),
}

impl Picker {
    pub fn palette() -> Self {
        Self::default()
    }

    pub fn switcher() -> Self {
        Self {
            scope: Scope::Switcher,
            ..Self::default()
        }
    }

    pub fn files() -> Self {
        Self {
            scope: Scope::Files,
            ..Self::default()
        }
    }

    /// The entries the query keeps, best first.
    pub fn found(&self, entries: &[Entry]) -> Vec<Found> {
        search(
            entries.iter().map(|entry| entry.label.as_str()),
            self.query.as_str(),
        )
    }

    /// Typing edits the query, up and down move the choice, enter takes
    /// it, and esc closes.
    pub fn key(&mut self, chord: Chord, entries: &[Entry]) -> Pick {
        let found = self.found(entries);
        match chord.key {
            Key::Escape => Pick::Close,
            Key::Enter => found.get(self.selected).map_or(Pick::Close, |found| {
                Pick::Choose(entries[found.index].choice.clone())
            }),
            Key::Up => {
                self.selected = self.selected.saturating_sub(1);
                Pick::Stay
            }
            Key::Down => {
                self.selected = (self.selected + 1).min(found.len().saturating_sub(1));
                Pick::Stay
            }
            _ => {
                if self.query.key(chord) == Edit::Changed {
                    self.selected = 0;
                }
                Pick::Stay
            }
        }
    }

    /// Pasted text goes into the query, as one line.
    pub fn paste(&mut self, text: &str) {
        self.query.paste(text);
        self.selected = 0;
    }
}

/// What a client knows of a machine whose workspaces it lists.
#[derive(Debug, Clone, Copy)]
pub struct Listed<'a> {
    /// `None` is the client's own.
    pub machine: Option<&'a str>,
    pub overview: &'a Overview,
    /// Whether it is out of reach, so all of this may be old.
    pub offline: bool,
}

/// Everything the palette offers: the commands with their keys, the tabs
/// of this workspace, the projects, worktrees and workspaces, the panes
/// and agent sessions of every workspace, and `files`. The switcher leaves
/// out the commands, tabs, panes and files; quick open has the files alone.
/// `here` is the machine in view and `others` the rest; what is on another
/// machine than the client's own has that machine's name before it.
#[allow(clippy::too_many_arguments)]
pub fn entries(
    keymap: &Keymap,
    workspace: Option<&WorkspaceInfo>,
    here: Option<&str>,
    overview: Option<&Overview>,
    others: &[Listed<'_>],
    leaf_title: impl Fn(&Leaf) -> String,
    pane_title: impl Fn(u64) -> String,
    files: &[String],
    scope: Scope,
) -> Vec<Entry> {
    let file_entries = || {
        files.iter().map(|path| Entry {
            label: path.clone(),
            kind: "file".to_owned(),
            choice: Choice::File(path.clone()),
        })
    };
    if scope == Scope::Files {
        return file_entries().collect();
    }
    let switcher = scope == Scope::Switcher;
    let mut lines = Vec::new();
    if !switcher {
        lines.extend(
            Command::every()
                .into_iter()
                .filter(|command| {
                    !matches!(
                        command,
                        Command::Enter(_)
                            | Command::GoToTab(_)
                            | Command::GoToWorkspace(_)
                            | Command::Palette
                    )
                })
                // Every command stays in reach of the keyboard, bound or not;
                // copy motions act only inside copy mode.
                .filter(|command| !matches!(command, Command::CopyMove(_)))
                .map(|command| Entry {
                    label: command.name().replace('-', " "),
                    kind: keymap
                        .keys_for(command)
                        .unwrap_or_else(|| "command".to_owned()),
                    choice: Choice::Command(command),
                }),
        );
        if let Some(workspace) = workspace {
            for (number, tab) in workspace.tabs.iter().enumerate() {
                lines.push(Entry {
                    label: format!("tab {} {}", number + 1, tab.label(&leaf_title)),
                    kind: "tab".to_owned(),
                    choice: Choice::Tab(tab.tab),
                });
            }
        }
    }
    match overview {
        Some(overview) => listed(
            &mut lines,
            Listed {
                machine: here,
                overview,
                offline: false,
            },
            &pane_title,
            switcher,
        ),
        // Before the first overview, this workspace's panes.
        None => {
            for leaf in workspace
                .filter(|_| !switcher)
                .iter()
                .flat_map(|workspace| &workspace.tabs)
                .flat_map(|tab| tab.layout.leaves())
            {
                lines.push(Entry {
                    label: leaf_title(&leaf),
                    kind: "pane".to_owned(),
                    choice: Choice::Leaf(leaf.id),
                });
            }
        }
    }
    for other in others {
        let from = lines.len();
        let name = |pane: u64| {
            other
                .overview
                .workspaces
                .iter()
                .flat_map(|workspace| &workspace.panes)
                .find(|each| each.pane == pane)
                .map(|each| each.name.clone())
                .unwrap_or_default()
        };
        listed(&mut lines, *other, &name, switcher);
        for entry in &mut lines[from..] {
            let choice = std::mem::replace(&mut entry.choice, Choice::Go(Target::Machine));
            entry.choice = Choice::On {
                machine: other.machine.map(str::to_owned),
                choice: Box::new(choice),
            };
            if other.offline {
                entry.kind = "offline".to_owned();
            }
        }
    }
    if !switcher {
        lines.extend(file_entries());
    }
    lines
}

/// The projects, worktrees, workspaces, panes and agent sessions of one
/// machine.
fn listed(
    lines: &mut Vec<Entry>,
    of: Listed<'_>,
    pane_title: &dyn Fn(u64) -> String,
    switcher: bool,
) {
    let overview = of.overview;
    let on = of
        .machine
        .map_or(String::new(), |machine| format!("{machine}: "));
    for project in overview.projects.iter().filter(|project| project.git) {
        for worktree in &project.worktrees {
            let target = match worktree.workspace {
                Some(workspace) => Target::Workspace(workspace),
                None => Target::Open(worktree.path.clone()),
            };
            lines.push(Entry {
                label: format!("{on}{} / {}", project.name, worktree.name),
                kind: "worktree".to_owned(),
                choice: Choice::Go(target),
            });
        }
    }
    for summary in &overview.workspaces {
        if summary.worktree.is_some() {
            continue;
        }
        let is_project = summary.project.is_some_and(|project| {
            overview
                .projects
                .iter()
                .any(|entry| entry.project == project && !entry.git)
        });
        lines.push(Entry {
            label: format!("{on}{}", summary.name),
            kind: if is_project { "project" } else { "workspace" }.to_owned(),
            choice: Choice::Go(Target::Workspace(summary.workspace)),
        });
    }
    for summary in &overview.workspaces {
        for pane in &summary.panes {
            let name = pane_title(pane.pane);
            if !switcher {
                lines.push(Entry {
                    label: format!("{on}{name} · {}", summary.name),
                    kind: "pane".to_owned(),
                    choice: Choice::Leaf(pane.leaf),
                });
            }
            if let Some(agent) = &pane.agent {
                // An old state must not look like a present one.
                let state = match pane.mark {
                    Some(mark) if !of.offline => format!(" {}", mark.word()),
                    _ => String::new(),
                };
                let place = if name == *agent {
                    summary.name.clone()
                } else {
                    format!("{name} · {}", summary.name)
                };
                lines.push(Entry {
                    label: format!("{on}{agent}{state} · {place}"),
                    kind: "agent session".to_owned(),
                    choice: Choice::Leaf(pane.leaf),
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(label: &str) -> Entry {
        Entry {
            label: label.to_owned(),
            kind: "file".to_owned(),
            choice: Choice::File(label.to_owned()),
        }
    }

    #[test]
    fn the_query_is_a_text_field_and_an_edit_takes_the_choice_back_to_the_top() {
        let entries = [entry("src/main.rs"), entry("src/lib.rs"), entry("README")];
        let mut picker = Picker::files();
        for ch in "srcmain".chars() {
            picker.key(Chord::plain(Key::Char(ch)), &entries);
        }
        assert_eq!(picker.query.as_str(), "srcmain");
        // Back over `main`, to put the slash in.
        for _ in 0..4 {
            picker.key(Chord::plain(Key::Left), &entries);
        }
        picker.key(Chord::plain(Key::Char('/')), &entries);
        assert_eq!(picker.query.as_str(), "src/main");
        assert_eq!(picker.query.before(), "src/");

        picker.key(Chord::ctrl(Key::Char('k')), &entries);
        assert_eq!(picker.found(&entries).len(), 2);
        picker.key(Chord::plain(Key::Down), &entries);
        assert_eq!(picker.selected, 1, "down still moves the choice");
        picker.key(Chord::plain(Key::Home), &entries);
        assert_eq!(picker.selected, 1, "a move keeps the choice");
        picker.key(Chord::ctrl(Key::Char('d')), &entries);
        assert_eq!(picker.query.as_str(), "rc/");
        assert_eq!(picker.selected, 0, "an edit takes it back to the top");

        picker.key(Chord::ctrl(Key::Char('e')), &entries);
        picker.key(Chord::ctrl(Key::Char('w')), &entries);
        assert!(picker.query.is_empty());
        picker.paste("READ\nME\n");
        assert_eq!(picker.query.as_str(), "READ ME");
        assert_eq!(
            picker.key(Chord::plain(Key::Enter), &entries),
            Pick::Choose(Choice::File("README".to_owned()))
        );
    }
}
