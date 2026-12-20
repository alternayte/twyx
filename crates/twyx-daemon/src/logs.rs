//! Logs: the daemon's errors, and each holder's, go to files in the state
//! directory, so a crash or a pane that dies leaves a trace. Each file is
//! moved aside to `<name>.1` once it passes [`tuning::LOG_BYTES`].

use std::fs::{File, OpenOptions};
use std::io::IsTerminal;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use anyhow::{Context, Result};

use twyx_core::pane::PaneId;
use twyx_core::paths::Paths;
use twyx_core::tuning;

/// Opens a log for appending, first moving aside one that grew too large.
pub(crate) fn open(path: &Path) -> Result<File> {
    if let Some(parent) = path.parent() {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(parent)
            .with_context(|| format!("create {}", parent.display()))?;
    }
    if too_large(path) {
        let _ = std::fs::rename(path, aside(path));
    }
    OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(path)
        .with_context(|| format!("open {}", path.display()))
}

/// Sends the daemon's errors to its log. A daemon run on a terminal keeps
/// writing there, for whoever runs it by hand.
pub(crate) fn to_daemon_log(paths: &Paths) {
    if std::io::stderr().is_terminal() {
        return;
    }
    match open(&paths.daemon_log()) {
        Ok(log) => {
            if let Err(error) = rustix::stdio::dup2_stderr(&log) {
                eprintln!("twyx daemon: write errors to the log: {error}");
            }
        }
        Err(error) => eprintln!("twyx daemon: {error:#}"),
    }
}

/// Keeps the daemon's own log under its cap while the daemon runs: the
/// file is copied aside and emptied. Its errors keep appending at the new
/// end.
pub(crate) fn trim(path: &Path) {
    if !too_large(path) {
        return;
    }
    if std::fs::copy(path, aside(path)).is_ok()
        && let Ok(file) = OpenOptions::new().write(true).open(path)
    {
        let _ = file.set_len(0);
    }
}

/// Deletes the logs of panes that no longer exist: an empty one at once,
/// and any other once it is older than [`tuning::PANE_LOG_AGE`], so the
/// trace of a crash outlives a restart.
pub(crate) fn sweep_panes(paths: &Paths, known: impl Fn(PaneId) -> bool) {
    let Ok(entries) = std::fs::read_dir(paths.logs()) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(pane) = name
            .to_str()
            .and_then(|name| name.strip_prefix("pane-"))
            .and_then(|name| name.split('.').next())
            .and_then(|stem| stem.parse::<PaneId>().ok())
        else {
            continue;
        };
        if known(pane) {
            continue;
        }
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        let old = metadata
            .modified()
            .ok()
            .and_then(|modified| SystemTime::now().duration_since(modified).ok())
            .is_some_and(|age| age >= tuning::PANE_LOG_AGE);
        if metadata.len() == 0 || old {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// Deletes a pane's log when its holder wrote nothing to it.
pub(crate) fn forget_empty(paths: &Paths, pane: PaneId) {
    let path = paths.pane_log(pane);
    if std::fs::metadata(&path).is_ok_and(|metadata| metadata.len() == 0) {
        let _ = std::fs::remove_file(path);
    }
}

fn too_large(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|metadata| metadata.len() > tuning::LOG_BYTES)
}

fn aside(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".1");
    PathBuf::from(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn scratch(name: &str) -> Paths {
        let root = std::env::temp_dir().join(format!("twyx-logs-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        Paths {
            runtime: root.join("run"),
            state: root.join("state"),
            config: root.join("config"),
        }
    }

    #[test]
    fn a_log_past_its_cap_is_moved_aside_when_opened_again() {
        let paths = scratch("cap");
        let path = paths.daemon_log();
        let mut log = open(&path).unwrap();
        log.write_all(&vec![b'x'; tuning::LOG_BYTES as usize + 1])
            .unwrap();
        drop(log);
        let mut log = open(&path).unwrap();
        log.write_all(b"fresh\n").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "fresh\n");
        assert!(std::fs::metadata(aside(&path)).unwrap().len() > tuning::LOG_BYTES);
        let _ = std::fs::remove_dir_all(paths.state.parent().unwrap());
    }

    #[test]
    fn only_empty_logs_of_panes_that_are_gone_go_at_once() {
        let paths = scratch("sweep");
        let kept = PaneId::from_raw(1);
        let crashed = PaneId::from_raw(2);
        let quiet = PaneId::from_raw(3);
        for pane in [kept, crashed, quiet] {
            open(&paths.pane_log(pane)).unwrap();
        }
        std::fs::write(paths.pane_log(crashed), "holder panicked\n").unwrap();
        sweep_panes(&paths, |pane| pane == kept);
        assert!(paths.pane_log(kept).exists());
        assert!(paths.pane_log(crashed).exists(), "a crash's trace stays");
        assert!(!paths.pane_log(quiet).exists());
        let _ = std::fs::remove_dir_all(paths.state.parent().unwrap());
    }
}
