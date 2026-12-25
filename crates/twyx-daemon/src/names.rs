//! What every client calls a pane: the agent session's title, else the
//! foreground program, else the shell's directory. Two panes of one workspace
//! never share a name.

use std::collections::{HashMap, HashSet};

use twyx_core::agent::process_name;
use twyx_core::pane::PaneId;
use twyx_protocol::client::{Launch, PaneState};

use crate::daemon::{Daemon, Pane};

/// Programs that show their directory and not their own name.
const SHELLS: &[&str] = &[
    "sh", "bash", "zsh", "fish", "dash", "ksh", "tcsh", "csh", "nu", "elvish", "xonsh", "pwsh",
];

impl Daemon {
    /// Names every pane again, and tells the clients about each new name.
    /// Panes with the same name are numbered in the order of the workspace's
    /// tabs, from the second one on.
    pub(crate) fn name_panes(&mut self) {
        let mut taken: HashMap<u64, HashSet<String>> = HashMap::new();
        let mut renamed = Vec::new();
        let placed: Vec<(u64, PaneId)> = self
            .tabs
            .iter()
            .flat_map(|(_, tab)| {
                tab.layout
                    .leaves()
                    .into_iter()
                    .filter_map(|leaf| Some((tab.workspace, leaf.terminal()?)))
            })
            .collect();
        for (workspace, pane) in placed {
            let Some(entry) = self.panes.get_mut(&pane) else {
                continue;
            };
            let name = distinct(entry.own_name(), taken.entry(workspace).or_default());
            if entry.name != name {
                entry.name = name;
                renamed.push(pane);
            }
        }
        for pane in renamed {
            self.broadcast_pane(pane);
        }
    }
}

/// `name`, or `name 2` and on when it is taken.
fn distinct(name: String, taken: &mut HashSet<String>) -> String {
    let mut unique = name.clone();
    let mut number = 2;
    while !taken.insert(unique.clone()) {
        unique = format!("{name} {number}");
        number += 1;
    }
    unique
}

impl Pane {
    /// The pane's name before panes with the same one are numbered.
    pub(crate) fn own_name(&self) -> String {
        let title = plain(&self.title);
        if !title.is_empty() {
            return title.to_owned();
        }
        let agent = self.agent.session.as_ref().or(self.agent.ended.as_ref());
        if let Some(session) = agent {
            return session.kind.clone();
        }
        let program = match (self.agent.foreground(), &self.launch) {
            (Some((_, name)), _) if self.state == PaneState::Running => name.to_owned(),
            (_, Launch::Command(argv)) => process_name(argv),
            _ => String::new(),
        };
        if !program.is_empty() && !is_shell(&program) {
            return program;
        }
        let directory = self.last_cwd.as_deref().unwrap_or(&self.cwd);
        match directory.trim_end_matches('/').rsplit('/').next() {
            Some(last) if !last.is_empty() => last.to_owned(),
            _ if directory.starts_with('/') => "/".to_owned(),
            // A holder adopted with no record of its start says nothing yet.
            _ => "recovered".to_owned(),
        }
    }
}

/// An agent's title without the mark it starts with: the mark turns while the
/// agent works, and twyx shows the state itself.
fn plain(title: &str) -> &str {
    title
        .trim_start_matches(|ch: char| !ch.is_ascii() && !ch.is_alphanumeric())
        .trim()
}

fn is_shell(program: &str) -> bool {
    SHELLS.contains(&program)
        || std::env::var("SHELL").is_ok_and(|shell| process_name(&[shell]) == program)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_number_never_makes_a_second_pane_with_one_name() {
        let mut taken = HashSet::new();
        let names: Vec<String> = ["api", "api 2", "api", "api"]
            .iter()
            .map(|name| distinct((*name).to_owned(), &mut taken))
            .collect();
        assert_eq!(names, ["api", "api 2", "api 3", "api 4"]);
    }

    #[test]
    fn a_turning_mark_does_not_change_an_agents_name() {
        assert_eq!(plain("✳ Fix the login"), "Fix the login");
        assert_eq!(plain("⠂ Fix the login"), "Fix the login");
        assert_eq!(plain("> élan"), "> élan");
        assert_eq!(plain("élan"), "élan");
        assert_eq!(plain("✳"), "");
    }
}
