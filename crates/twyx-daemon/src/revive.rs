//! Shells that come back: a shell pane whose holder is gone, after a reboot
//! or a crash, starts again in its leaf, in the directory it was last seen
//! in, with its old output above. A command pane waits for "run again", and
//! a shell that ran an agent keeps its offer to resume the agent.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Instant;

use twyx_core::layout::LeafId;
use twyx_core::pane::PaneId;
use twyx_core::tuning;
use twyx_protocol::client::{Launch, PaneState};

use crate::daemon::Daemon;

/// When each leaf last had its shell started again, so a shell that dies
/// at once does not come back without end.
pub(crate) type Revived = BTreeMap<LeafId, Instant>;

impl Daemon {
    /// Starts again every shell pane that lost its holder while no daemon
    /// ran, such as across a reboot.
    pub(crate) fn revive_shells(&mut self) {
        let lost: Vec<PaneId> = self
            .panes
            .iter()
            .filter(|(pane, entry)| {
                entry.state == PaneState::Lost
                    && entry.link.is_none()
                    && !self.busy.holders.contains_key(pane)
            })
            .map(|(pane, _)| *pane)
            .collect();
        for pane in lost {
            self.revive(pane, true);
        }
    }

    /// Whether a lost pane is a shell that comes back by itself: it has a
    /// leaf, no agent session to resume, and its leaf has not just had its
    /// shell started again.
    pub(crate) fn revivable(&self, pane: PaneId) -> bool {
        let Some(entry) = self.panes.get(&pane) else {
            return false;
        };
        if entry.launch != Launch::Shell
            || self.resume_argv(pane).is_some()
            || self.held_by_legacy(pane)
        {
            return false;
        }
        self.leaf_of(pane).is_some_and(|(_, leaf)| {
            self.revived
                .get(&leaf.id)
                .is_none_or(|last| last.elapsed() >= tuning::SHELL_REVIVE_GAP)
        })
    }

    /// Whether a holder too old to adopt still runs the pane: its shell and
    /// jobs live on, and the user decides when it goes.
    fn held_by_legacy(&self, pane: PaneId) -> bool {
        self.legacy.iter().any(|holder| {
            Path::new(&holder.socket)
                .file_stem()
                .and_then(|stem| stem.to_str())
                .and_then(|stem| stem.parse::<PaneId>().ok())
                == Some(pane)
        })
    }

    /// Starts a lost shell pane again in its leaf. False when the pane is
    /// not one that comes back by itself.
    pub(crate) fn revive(&mut self, pane: PaneId, at_start: bool) -> bool {
        if !self.revivable(pane) {
            return false;
        }
        let directory = self.revive_directory(pane);
        let Some((new, tab, leaf)) = self.replace_ended(
            pane,
            Launch::Shell,
            crate::agents::PaneAgent::default(),
            Some(directory.clone()),
        ) else {
            return false;
        };
        eprintln!(
            "twyx daemon: pane {pane} lost its holder; its shell runs again as {new} in {directory}"
        );
        self.revived.insert(leaf, Instant::now());
        // At start-up the first client's lease sizes the tabs; the pane
        // keeps its last size until then.
        if !at_start {
            self.apply_size(tab);
        }
        self.broadcast_workspace();
        true
    }

    /// A shell whose holder vanished while the daemon ran comes back after
    /// [`tuning::SHELL_CRASH_REVIVE_DELAY`]. When the whole system is going
    /// down, the daemon ends in that time too, and the shell's history is
    /// left for the next start, rather than given to a holder that dies
    /// before it writes it.
    pub(crate) fn revive_later(&mut self, pane: PaneId) {
        self.revive_due
            .insert(pane, Instant::now() + tuning::SHELL_CRASH_REVIVE_DELAY);
    }

    /// Starts again each shell whose wait is over. One that cannot start
    /// is shown as lost.
    pub(crate) fn revive_due_shells(&mut self) {
        let now = Instant::now();
        let due: Vec<PaneId> = self
            .revive_due
            .iter()
            .filter(|(_, at)| **at <= now)
            .map(|(pane, _)| *pane)
            .collect();
        for pane in due {
            self.revive_due.remove(&pane);
            let lost = self
                .panes
                .get(&pane)
                .is_some_and(|entry| entry.state == PaneState::Lost && entry.link.is_none());
            if lost && !self.revive(pane, false) && self.panes.contains_key(&pane) {
                self.lost_for_good(pane);
            }
        }
    }

    /// The directory a lost shell starts again in: the one it was last seen
    /// in, else the one it started in, else its workspace's, else home.
    fn revive_directory(&self, pane: PaneId) -> String {
        let entry = self.panes.get(&pane);
        let workspace = entry
            .and_then(|entry| self.workspaces.get(&entry.workspace))
            .map(|workspace| workspace.directory.clone());
        entry
            .and_then(|entry| entry.last_cwd.clone())
            .into_iter()
            .chain(entry.map(|entry| entry.cwd.clone()))
            .chain(workspace)
            .find(|directory| !directory.is_empty() && Path::new(directory).is_dir())
            .unwrap_or_else(|| std::env::var("HOME").unwrap_or_else(|_| "/".to_owned()))
    }

    /// A pane's shell reported its directory with OSC 7.
    pub(crate) fn working_directory(&mut self, pane: PaneId, url: &str) {
        if let Some(directory) = file_url_path(url) {
            self.seen_in(pane, directory);
        }
    }

    /// Reads where the foreground process of each shell pane is, where the
    /// system says, for shells that do not report it.
    pub(crate) fn look_for_directories(&mut self) {
        if !cfg!(target_os = "linux") {
            return;
        }
        let seen: Vec<(PaneId, String)> = self
            .panes
            .iter()
            .filter(|(_, entry)| entry.state == PaneState::Running && entry.launch == Launch::Shell)
            .filter_map(|(pane, entry)| {
                let (pid, _) = entry.agent.foreground()?;
                let directory = std::fs::read_link(format!("/proc/{pid}/cwd")).ok()?;
                Some((*pane, directory.to_str()?.to_owned()))
            })
            .collect();
        let mut changed = false;
        for (pane, directory) in seen {
            changed |= self.seen_in(pane, directory);
        }
        // Ticks are not written by themselves.
        if changed {
            self.save();
        }
    }

    fn seen_in(&mut self, pane: PaneId, directory: String) -> bool {
        match self.panes.get_mut(&pane) {
            Some(entry) if entry.last_cwd.as_deref() != Some(directory.as_str()) => {
                entry.last_cwd = Some(directory);
                true
            }
            _ => false,
        }
    }
}

/// The path of a `file://host/path` URL, with its escapes decoded.
fn file_url_path(url: &str) -> Option<String> {
    let rest = url.strip_prefix("file://")?;
    let path = &rest[rest.find('/')?..];
    let bytes = path.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        let escaped = (bytes[index] == b'%')
            .then(|| path.get(index + 1..index + 3))
            .flatten()
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        match escaped {
            Some(byte) => {
                decoded.push(byte);
                index += 3;
            }
            None => {
                decoded.push(bytes[index]);
                index += 1;
            }
        }
    }
    String::from_utf8(decoded).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_url_gives_its_decoded_path_without_the_host() {
        assert_eq!(
            file_url_path("file://laptop/home/n/my%20src").as_deref(),
            Some("/home/n/my src")
        );
        assert_eq!(file_url_path("file:///tmp").as_deref(), Some("/tmp"));
        assert_eq!(file_url_path("file://host/a%2"), Some("/a%2".to_owned()));
        assert_eq!(file_url_path("http://host/tmp"), None);
        assert_eq!(file_url_path("file://host"), None);
    }
}
