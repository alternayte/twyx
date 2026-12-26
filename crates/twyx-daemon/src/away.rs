//! The user's own command for an inbox item while nobody is at a client.
//!
//! What a pane or an agent wrote reaches the command only through its
//! environment, never through its text.

use std::io::Read;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

use rustix::process::{Pid, Signal, kill_process_group};
use twyx_core::inbox::{Reason, plain};
use twyx_core::pane::PaneId;
use twyx_core::tuning;
use twyx_protocol::client::InboxItem;

use crate::daemon::{Client, Daemon, Event, run_aside};

impl Client {
    /// The user gave this client input `ago` before now, in its panes or
    /// anywhere else in it.
    pub(crate) fn touched(&mut self, ago: Duration) {
        self.active = Instant::now().checked_sub(ago);
    }
}

impl Daemon {
    /// Whether nobody is at a client: none is attached, or none had input
    /// for as long as the config says.
    fn nobody_here(&self) -> bool {
        let after = self.config.notifications.away_after;
        !self
            .clients
            .values()
            .filter(|client| client.attended())
            .filter_map(|client| client.active)
            .any(|active| active.elapsed() < after)
    }

    /// Runs the user's command for an inbox item, when they set one and
    /// nobody is at a client. Whether it ran.
    pub(crate) fn tell_away(&self, id: u64) -> bool {
        let Some(command) = self.config.notifications.command.clone() else {
            return false;
        };
        if !self.nobody_here() {
            return false;
        }
        let Some(item) = self.inbox_items().into_iter().find(|item| item.item == id) else {
            return false;
        };
        let environment = self.away_environment(&item);
        let events = self.events.clone();
        run_aside("away-command", move || {
            if let Err(why) = run(&command, &environment, tuning::AWAY_COMMAND) {
                let _ = events.send(Event::AwayFailed(why));
            }
        });
        true
    }

    fn away_environment(&self, item: &InboxItem) -> [(&'static str, String); 5] {
        let entry = item
            .pane
            .and_then(|pane| self.panes.get(&PaneId::from_raw(pane)));
        let agent = match (&item.review, entry) {
            (Some(review), _) => review.agent.clone(),
            (None, Some(entry)) => entry
                .agent
                .session
                .as_ref()
                .or(entry.agent.ended.as_ref())
                .map(|session| session.kind.clone())
                .unwrap_or_default(),
            (None, None) => String::new(),
        };
        let message = match (&item.looped, &item.review, &item.landing) {
            (Some(looped), _, _) => format!("loop {}: {}", looped.state.name(), looped.detail),
            (_, Some(review), _) => twyx_core::review::summary(review.findings, review.changed),
            (_, _, Some(landing)) => format!("{}: {}", landing.state.word(), item.title),
            // A check's pane title carries its name and result.
            _ if item.reason == Reason::CheckEnded => {
                entry.map(|entry| entry.title.clone()).unwrap_or_default()
            }
            _ => item.message.clone().unwrap_or_default(),
        };
        let place = item
            .workspace
            .and_then(|workspace| self.workspaces.get(&workspace))
            .map(|workspace| workspace.name.clone());
        [
            ("TWYX_ITEM_KIND", item.reason.name().to_owned()),
            (
                "TWYX_ITEM_PROJECT",
                item.project.clone().or(place).unwrap_or_default(),
            ),
            (
                "TWYX_ITEM_WORKTREE",
                item.worktree.clone().unwrap_or_default(),
            ),
            ("TWYX_ITEM_AGENT", agent),
            ("TWYX_ITEM_MESSAGE", message),
        ]
        .map(|(name, value)| (name, plain(&value, tuning::NOTIFY_TEXT_MAX)))
    }

    /// The command did not do its work: the log says so, and so does the
    /// status bar of each client, and of each that comes until the user
    /// is back.
    pub(crate) fn away_failed(&mut self, why: String) {
        eprintln!("twyx daemon: {why}");
        self.away_error = Some(why);
        let attended: Vec<u64> = self
            .clients
            .iter()
            .filter(|(_, client)| client.attended())
            .map(|(id, _)| *id)
            .collect();
        for client in attended {
            self.tell_away_error(client);
        }
    }

    pub(crate) fn tell_away_error(&self, client: u64) {
        if let Some(why) = &self.away_error {
            self.refuse(client, why.clone());
        }
    }
}

/// Runs a shell command in a process group of its own, which ends with it
/// or at `limit`.
fn run(command: &str, environment: &[(&str, String)], limit: Duration) -> Result<(), String> {
    let failed = |why: String| format!("the notification command {why}");
    let mut child = Command::new("/bin/sh")
        .arg("-c")
        .arg(command)
        .envs(environment.iter().map(|(name, value)| (name, value)))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .process_group(0)
        .spawn()
        .map_err(|error| failed(format!("did not start: {error}")))?;
    let (said, words) = channel();
    if let Some(mut pipe) = child.stderr.take() {
        run_aside("away-words", move || {
            let mut last = Vec::new();
            let mut chunk = [0; 1024];
            while let Ok(count) = pipe.read(&mut chunk)
                && count > 0
            {
                last.extend_from_slice(&chunk[..count]);
                let over = last.len().saturating_sub(tuning::NOTIFY_TEXT_MAX * 4);
                last.drain(..over);
            }
            let _ = said.send(last);
        });
    }
    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if start.elapsed() >= limit => {
                if let Some(group) = i32::try_from(child.id()).ok().and_then(Pid::from_raw) {
                    let _ = kill_process_group(group, Signal::KILL);
                }
                let _ = child.wait();
                return Err(failed(format!(
                    "ran for more than {} seconds and was stopped",
                    limit.as_secs()
                )));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(error) => return Err(failed(format!("is lost: {error}"))),
        }
    };
    if status.success() {
        return Ok(());
    }
    // A process it left behind may keep the pipe open.
    let words = words
        .recv_timeout(Duration::from_millis(500))
        .unwrap_or_default();
    let words = String::from_utf8_lossy(&words);
    let last = words.lines().rfind(|line| !line.trim().is_empty());
    let last = plain(last.unwrap_or_default(), tuning::NOTIFY_TEXT_MAX);
    let how = match status.code() {
        Some(code) => format!("ended with exit {code}"),
        None => "was killed".to_owned(),
    };
    Err(failed(if last.is_empty() {
        how
    } else {
        format!("{how}: {last}")
    }))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn directory(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("twyx-away-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_message_is_never_shell_code() {
        let dir = directory("message");
        let (marker, out) = (dir.join("ran"), dir.join("out"));
        let message = format!("$(touch {0}) `touch {0}`; touch {0}", marker.display());
        let command = format!(r#"printf %s "$TWYX_ITEM_MESSAGE" > {}"#, out.display());
        let environment = [("TWYX_ITEM_MESSAGE", message.clone())];
        run(&command, &environment, Duration::from_secs(10)).unwrap();
        assert_eq!(std::fs::read_to_string(out).unwrap(), message);
        assert!(!marker.exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_command_that_fails_or_hangs_says_so_and_leaves_nothing_running() {
        let why = run("echo no route >&2; exit 7", &[], Duration::from_secs(10)).unwrap_err();
        assert_eq!(why, "the notification command ended with exit 7: no route");
        let dir = directory("late");
        let late = dir.join("late");
        let command = format!("(sleep 2; touch {}) & wait", late.display());
        let why = run(&command, &[], Duration::from_secs(1)).unwrap_err();
        assert_eq!(
            why,
            "the notification command ran for more than 1 seconds and was stopped"
        );
        std::thread::sleep(Duration::from_millis(1500));
        assert!(!late.exists());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
