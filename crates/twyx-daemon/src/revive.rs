//! Shells that come back: a shell pane whose holder is gone, after a reboot
//! or a crash, starts again in its leaf, in the directory it was last seen
//! in, with its old output above. A command pane waits for "run again", and
//! a shell that ran an agent keeps its offer to resume the agent, which
//! [`crate::resume`] takes by itself when the setting says so.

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
    /// ran, such as across a reboot, and then the agent panes that resume
    /// by themselves.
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
        self.bring_back(lost);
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
    pub(crate) fn held_by_legacy(&self, pane: PaneId) -> bool {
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

    /// The directory a lost shell starts again in, and a lost agent
    /// resumes in: the one it was last seen in, else the one it started
    /// in, else its workspace's, else home.
    pub(crate) fn revive_directory(&self, pane: PaneId) -> String {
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

    /// A pane's shell reported its directory with OSC 7. A directory on
    /// another machine, as from a shell over SSH, means nothing here.
    pub(crate) fn working_directory(&mut self, pane: PaneId, url: &str) {
        let Some((host, directory)) = file_url(url) else {
            return;
        };
        if !this_machine(host) {
            return;
        }
        if let Some(entry) = self.panes.get_mut(&pane) {
            entry.agent.reported_directory = Some(directory.clone());
        }
        self.seen_in(pane, directory);
    }

    /// The directory a pane is in now, where a pane started beside it
    /// starts: the one its foreground process last reported with OSC 7,
    /// else the one the system reports for that process, else the one it
    /// was last seen in, else the one it started in. Only a directory that
    /// exists counts.
    pub(crate) fn current_directory(&self, pane: PaneId) -> String {
        let Some(entry) = self.panes.get(&pane) else {
            return String::new();
        };
        let running = entry.state == PaneState::Running;
        let reported = running
            .then(|| entry.agent.reported_directory.clone())
            .flatten();
        let foreground = running
            .then(|| entry.agent.foreground())
            .flatten()
            .and_then(|(pid, _)| directory_of(pid));
        reported
            .into_iter()
            .chain(foreground)
            .chain(entry.last_cwd.clone())
            .find(|directory| Path::new(directory).is_dir())
            .unwrap_or_else(|| entry.cwd.clone())
    }

    /// Reads where the foreground process of each shell pane and each
    /// agent pane is, where the system says, for those that do not report
    /// it.
    pub(crate) fn look_for_directories(&mut self) {
        let seen: Vec<(PaneId, String)> = self
            .panes
            .iter()
            .filter(|(_, entry)| {
                entry.state == PaneState::Running
                    && (entry.launch == Launch::Shell || entry.agent.session.is_some())
            })
            .filter_map(|(pane, entry)| {
                let (pid, _) = entry.agent.foreground()?;
                Some((*pane, directory_of(pid)?))
            })
            .collect();
        let mut changed = false;
        for (pane, directory) in seen {
            changed |= self.seen_in(pane, directory);
        }
        // Ticks are not written by themselves.
        if changed {
            self.name_panes();
            self.send_overview();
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

/// The working directory of process `pid`, as the system says.
#[cfg(target_os = "linux")]
fn directory_of(pid: u32) -> Option<String> {
    let directory = std::fs::read_link(format!("/proc/{pid}/cwd")).ok()?;
    Some(directory.to_str()?.to_owned())
}

/// The working directory of process `pid`, as the system says. macOS has no
/// `/proc`; libproc reports it, and the daemon asks every second, so this is
/// one call rather than a process like `lsof`.
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
fn directory_of(pid: u32) -> Option<String> {
    let pid = libc::c_int::try_from(pid).ok()?;
    let size = libc::c_int::try_from(size_of::<libc::proc_vnodepathinfo>()).ok()?;
    let mut info = std::mem::MaybeUninit::<libc::proc_vnodepathinfo>::zeroed();
    // SAFETY: the buffer is `size` bytes, the most proc_pidinfo writes.
    let written = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDVNODEPATHINFO,
            0,
            info.as_mut_ptr().cast(),
            size,
        )
    };
    if written != size {
        return None;
    }
    // SAFETY: zeroed is a valid value of this plain C struct, and the call
    // filled it.
    let info = unsafe { info.assume_init() };
    let path: Vec<u8> = info
        .pvi_cdir
        .vip_path
        .iter()
        .flatten()
        .map(|byte| byte.to_ne_bytes()[0])
        .take_while(|byte| *byte != 0)
        .collect();
    String::from_utf8(path).ok().filter(|path| !path.is_empty())
}

/// Elsewhere only a shell that reports its directory with OSC 7 is followed.
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn directory_of(_pid: u32) -> Option<String> {
    None
}

/// Whether a `file://` URL's host names this machine: no host,
/// `localhost`, or this machine's name, with or without its domain.
fn this_machine(host: &str) -> bool {
    if host.is_empty() || host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    let short = |name: &str| {
        name.split('.')
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase()
    };
    let uname = rustix::system::uname();
    let ours = uname.nodename().to_string_lossy();
    short(host) == short(&ours)
}

/// The host and path of a `file://host/path` URL, the path with its
/// escapes decoded.
fn file_url(url: &str) -> Option<(&str, String)> {
    let rest = url.strip_prefix("file://")?;
    let slash = rest.find('/')?;
    let host = &rest[..slash];
    let path = &rest[slash..];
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
    Some((host, String::from_utf8(decoded).ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_url_gives_its_host_and_decoded_path() {
        assert_eq!(
            file_url("file://laptop/home/n/my%20src"),
            Some(("laptop", "/home/n/my src".to_owned()))
        );
        assert_eq!(file_url("file:///tmp"), Some(("", "/tmp".to_owned())));
        assert_eq!(
            file_url("file://host/a%2"),
            Some(("host", "/a%2".to_owned()))
        );
        assert_eq!(file_url("http://host/tmp"), None);
        assert_eq!(file_url("file://host"), None);
    }

    #[test]
    fn only_a_url_of_this_machine_is_a_directory_here() {
        let uname = rustix::system::uname();
        let ours = uname.nodename().to_string_lossy().into_owned();
        assert!(this_machine(""));
        assert!(this_machine("localhost"));
        assert!(this_machine(&ours));
        assert!(this_machine(&ours.to_ascii_uppercase()));
        assert!(this_machine(&format!("{ours}.example.org")));
        assert!(!this_machine("twyx-test-elsewhere"));
    }
}
