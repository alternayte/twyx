//! Reading a pane's text, and waiting for text in it, for `pane.read` and
//! `pane.wait`.
//!
//! The text comes from the pane's holder, whose engine has the screen and
//! the history: soft-wrapped lines joined, as the copy path has them. A
//! wait reads the pane again each time it shows new output, one read at a
//! time, and matches each line against its pattern, so text that is
//! already there counts.
//!
//! A holder goes once its command ends and the daemon has the exit. Before
//! it goes, the daemon reads the pane's last lines, so an ended pane can
//! still be read, as plain text, until it closes or the daemon stops.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use regex::Regex;

use twyx_core::agent::AgentState;
use twyx_core::pane::PaneId;
use twyx_core::tuning;
use twyx_protocol::client::{FromDaemon, PaneState};
use twyx_protocol::holder::ToHolder;

use crate::daemon::Daemon;
use crate::holders::HolderLink;

#[derive(Debug, Default)]
pub(crate) struct Reads {
    next: u64,
    /// Reads a holder has yet to answer, by id.
    asked: BTreeMap<u64, Asked>,
    waits: Vec<Wait>,
    states: Vec<StateWait>,
    /// The last lines of panes whose command ended.
    ended: BTreeMap<PaneId, String>,
    /// The holders of ended panes, kept until they give their last lines.
    last: BTreeMap<PaneId, HolderLink>,
}

#[derive(Debug)]
enum Asked {
    /// For a client's `ReadPane`.
    Read {
        client: u64,
        token: u64,
        pane: PaneId,
    },
    /// For the wait with this id.
    Wait(u64),
    /// An ended pane's last lines.
    Last(PaneId),
}

#[derive(Debug)]
struct Wait {
    id: u64,
    client: u64,
    token: u64,
    pane: PaneId,
    pattern: Regex,
    lines: u32,
    timeout: Duration,
    deadline: Instant,
    /// A read is on its way.
    reading: bool,
    /// Output came while it was.
    again: bool,
}

/// A wait for an agent state.
#[derive(Debug)]
struct StateWait {
    client: u64,
    token: u64,
    pane: PaneId,
    state: AgentState,
    timeout: Duration,
    deadline: Instant,
    /// The pane had an agent, whose end ends the wait.
    had: bool,
}

/// The newest line of `text` that `pattern` matches.
fn matching_line(text: &str, pattern: &Regex) -> Option<String> {
    text.lines()
        .rev()
        .find(|line| pattern.is_match(line))
        .map(str::to_owned)
}

/// The last `lines` lines of `text`.
fn last_lines(text: &str, lines: usize) -> String {
    let all: Vec<&str> = text.lines().collect();
    all[all.len().saturating_sub(lines)..].join("\n")
}

impl Daemon {
    fn pane_text(
        &self,
        client: u64,
        token: u64,
        pane: PaneId,
        result: Result<(String, bool), String>,
    ) {
        if let Some(entry) = self.clients.get(&client) {
            self.post(
                &entry.out,
                FromDaemon::PaneText {
                    token,
                    pane: pane.raw(),
                    result,
                },
            );
        }
    }

    /// The holder that can read a pane: its own, or the one of an ended
    /// pane that has yet to give its last lines. An error says why none
    /// can.
    fn reader(&self, pane: PaneId) -> Result<Option<&HolderLink>, String> {
        let Some(entry) = self.panes.get(&pane) else {
            return Err(format!("no pane {pane}"));
        };
        match entry.link.as_ref().or_else(|| self.reads.last.get(&pane)) {
            Some(link) if link.selects() => Ok(Some(link)),
            Some(_) => Err(format!(
                "pane {pane} runs in a holder from before twyx 0.3.0, which cannot be read; \
                 it can once the pane runs again"
            )),
            None => Ok(None),
        }
    }

    fn ask(&mut self, link: &HolderLink, asked: Asked, lines: Option<u32>, ansi: bool) {
        self.reads.next += 1;
        let id = self.reads.next;
        self.reads.asked.insert(id, asked);
        link.send(ToHolder::Read { id, lines, ansi });
    }

    /// `ReadPane`: the screen, or the last `lines` lines.
    pub(crate) fn read_pane(
        &mut self,
        client: u64,
        token: u64,
        pane: PaneId,
        lines: Option<u32>,
        ansi: bool,
    ) {
        match self.reader(pane) {
            Err(reason) => self.pane_text(client, token, pane, Err(reason)),
            Ok(Some(link)) => {
                let link = link.clone();
                self.ask(
                    &link,
                    Asked::Read {
                        client,
                        token,
                        pane,
                    },
                    lines,
                    ansi,
                );
            }
            Ok(None) => {
                let result = match self.reads.ended.get(&pane) {
                    Some(text) => {
                        let rows = self.panes.get(&pane).map_or(24, |entry| entry.rows);
                        let count = lines.unwrap_or(u32::from(rows));
                        Ok((last_lines(text, count as usize), false))
                    }
                    None => Err(format!(
                        "pane {pane} has no screen to read: its process is gone"
                    )),
                };
                self.pane_text(client, token, pane, result);
            }
        }
    }

    /// `WaitPane`: answered once a line of the pane matches.
    pub(crate) fn wait_pane(
        &mut self,
        client: u64,
        token: u64,
        pane: PaneId,
        pattern: &str,
        lines: u32,
        timeout: Duration,
    ) {
        let pattern = match Regex::new(pattern) {
            Ok(pattern) => pattern,
            Err(error) => {
                self.pane_text(client, token, pane, Err(format!("{error}")));
                return;
            }
        };
        let link = match self.reader(pane) {
            Err(reason) => {
                self.pane_text(client, token, pane, Err(reason));
                return;
            }
            Ok(Some(link)) => link.clone(),
            Ok(None) => {
                let found = self
                    .reads
                    .ended
                    .get(&pane)
                    .map(|text| last_lines(text, lines as usize))
                    .and_then(|text| matching_line(&text, &pattern));
                let result = found.map(|line| (line, false)).ok_or_else(|| {
                    format!("pane {pane} has ended, and no line of it matches {pattern}")
                });
                self.pane_text(client, token, pane, result);
                return;
            }
        };
        self.reads.next += 1;
        let id = self.reads.next;
        self.reads.waits.push(Wait {
            id,
            client,
            token,
            pane,
            pattern,
            lines,
            timeout,
            deadline: Instant::now() + timeout,
            reading: true,
            again: false,
        });
        self.ask(&link, Asked::Wait(id), Some(lines), false);
    }

    /// `WaitState`: answered once the pane's agent is in the state.
    pub(crate) fn wait_state(
        &mut self,
        client: u64,
        token: u64,
        pane: PaneId,
        state: AgentState,
        timeout: Duration,
    ) {
        self.reads.states.push(StateWait {
            client,
            token,
            pane,
            state,
            timeout,
            deadline: Instant::now() + timeout,
            had: false,
        });
        self.settle_state_waits();
    }

    /// Answers each wait for a state that its pane reached, or that can no
    /// longer come.
    pub(crate) fn settle_state_waits(&mut self) {
        let now = Instant::now();
        for mut wait in std::mem::take(&mut self.reads.states) {
            let (pane, wanted) = (wait.pane, wait.state.name());
            let seen = self.pane_agent_state(pane);
            let running = self
                .panes
                .get(&pane)
                .is_some_and(|entry| entry.state == PaneState::Running);
            let result = if seen == Some(wait.state) {
                Ok((wanted.to_owned(), false))
            } else if !self.panes.contains_key(&pane) {
                Err(format!("no pane {pane}"))
            } else if !running {
                Err(format!("pane {pane} has ended before it was {wanted}"))
            } else if seen.is_none() && wait.had {
                Err(format!(
                    "the agent in pane {pane} ended before it was {wanted}"
                ))
            } else if now >= wait.deadline {
                Err(format!(
                    "pane {pane} was not {wanted} in {} s; it is {}",
                    wait.timeout.as_secs_f64(),
                    seen.map_or("without an agent", AgentState::name)
                ))
            } else {
                wait.had = seen.is_some();
                self.reads.states.push(wait);
                continue;
            };
            self.pane_text(wait.client, wait.token, pane, result);
        }
    }

    /// The pane showed new output: each wait on it reads it again.
    pub(crate) fn pane_output(&mut self, pane: PaneId) {
        if !self.reads.waits.iter().any(|wait| wait.pane == pane) {
            return;
        }
        let Ok(Some(link)) = self.reader(pane).map(|link| link.cloned()) else {
            return;
        };
        let mut asks = Vec::new();
        for wait in self.reads.waits.iter_mut().filter(|wait| wait.pane == pane) {
            if wait.reading {
                wait.again = true;
            } else {
                wait.reading = true;
                asks.push((wait.id, wait.lines));
            }
        }
        for (id, lines) in asks {
            self.ask(&link, Asked::Wait(id), Some(lines), false);
        }
    }

    /// A holder's `Read`.
    pub(crate) fn holder_read(&mut self, id: u64, text: String, truncated: bool) {
        match self.reads.asked.remove(&id) {
            Some(Asked::Read {
                client,
                token,
                pane,
            }) => self.pane_text(client, token, pane, Ok((text, truncated))),
            Some(Asked::Wait(wait)) => self.waited(wait, &text),
            Some(Asked::Last(pane)) => {
                if let Some(link) = self.reads.last.remove(&pane) {
                    link.send(ToHolder::AckExit);
                }
                self.settle_waits(pane, Some(&text), "has ended");
                self.reads.ended.insert(pane, text);
            }
            None => {}
        }
    }

    fn waited(&mut self, id: u64, text: &str) {
        let Some(index) = self.reads.waits.iter().position(|wait| wait.id == id) else {
            return;
        };
        let wait = &mut self.reads.waits[index];
        wait.reading = false;
        if let Some(line) = matching_line(text, &wait.pattern) {
            let wait = self.reads.waits.remove(index);
            self.pane_text(wait.client, wait.token, wait.pane, Ok((line, false)));
            return;
        }
        if Instant::now() >= wait.deadline {
            let wait = self.reads.waits.remove(index);
            self.wait_timed_out(&wait);
            return;
        }
        if std::mem::take(&mut wait.again) {
            wait.reading = true;
            let (pane, lines) = (wait.pane, wait.lines);
            if let Ok(Some(link)) = self.reader(pane).map(|link| link.cloned()) {
                self.ask(&link, Asked::Wait(id), Some(lines), false);
            }
        }
    }

    fn wait_timed_out(&self, wait: &Wait) {
        self.pane_text(
            wait.client,
            wait.token,
            wait.pane,
            Err(format!(
                "no line of pane {} matched {} in {} s",
                wait.pane,
                wait.pattern,
                wait.timeout.as_secs_f64()
            )),
        );
    }

    /// Answers every wait on a pane that can no longer show new output:
    /// with a line of its last text that matches, else with why not.
    fn settle_waits(&mut self, pane: PaneId, text: Option<&str>, why: &str) {
        let (settled, kept): (Vec<Wait>, Vec<Wait>) = std::mem::take(&mut self.reads.waits)
            .into_iter()
            .partition(|wait| wait.pane == pane);
        self.reads.waits = kept;
        for wait in settled {
            let found = text
                .map(|text| last_lines(text, wait.lines as usize))
                .and_then(|text| matching_line(&text, &wait.pattern));
            let result = found
                .map(|line| (line, false))
                .ok_or_else(|| format!("pane {pane} {why} before a line matched {}", wait.pattern));
            self.pane_text(wait.client, wait.token, pane, result);
        }
    }

    /// A pane's command ended and the daemon has the exit: its holder may
    /// go once it gave the pane's last lines.
    pub(crate) fn keep_last_lines(&mut self, pane: PaneId, link: HolderLink, keep: bool) {
        if !keep || !link.selects() {
            link.send(ToHolder::AckExit);
            self.settle_waits(pane, None, "has ended");
            return;
        }
        self.ask(
            &link,
            Asked::Last(pane),
            Some(tuning::PANE_ENDED_LINES),
            false,
        );
        self.reads.last.insert(pane, link);
    }

    /// A pane's holder is gone, or the pane closed: nothing more to read.
    pub(crate) fn reads_pane_gone(&mut self, pane: PaneId, closed: bool) {
        if let Some(link) = self.reads.last.remove(&pane) {
            link.send(ToHolder::AckExit);
        }
        if closed {
            self.reads.ended.remove(&pane);
        }
        let ended = self
            .panes
            .get(&pane)
            .is_some_and(|entry| entry.state != PaneState::Running);
        let why = match (closed, ended) {
            (true, _) => "closed",
            (false, true) => "has ended",
            (false, false) => "lost its holder",
        };
        // A read its holder will not answer now is answered here.
        let unanswered: Vec<u64> = self
            .reads
            .asked
            .iter()
            .filter(|(_, asked)| matches!(asked, Asked::Read { pane: of, .. } if *of == pane))
            .map(|(id, _)| *id)
            .collect();
        for id in unanswered {
            if let Some(Asked::Read { client, token, .. }) = self.reads.asked.remove(&id) {
                self.pane_text(client, token, pane, Err(format!("pane {pane} {why}")));
            }
        }
        let text = self.reads.ended.get(&pane).cloned();
        self.settle_waits(pane, text.as_deref(), why);
    }

    /// Answers each wait whose time is up.
    pub(crate) fn reads_due(&mut self) {
        let now = Instant::now();
        let (due, kept): (Vec<Wait>, Vec<Wait>) = std::mem::take(&mut self.reads.waits)
            .into_iter()
            .partition(|wait| now >= wait.deadline);
        self.reads.waits = kept;
        for wait in due {
            self.wait_timed_out(&wait);
        }
        self.settle_state_waits();
    }

    /// A client went: its reads and waits go with it.
    pub(crate) fn reads_client_gone(&mut self, client: u64) {
        self.reads.waits.retain(|wait| wait.client != client);
        self.reads.states.retain(|wait| wait.client != client);
        self.reads.asked.retain(|_, asked| match asked {
            Asked::Read { client: asker, .. } => *asker != client,
            Asked::Wait(_) | Asked::Last(_) => true,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wait_takes_the_newest_line_that_matches() {
        let text = "build started\ntest result: ok. 3 passed\nmore\ntest result: FAILED\n$";
        let pattern = Regex::new("^test result: ").expect("a pattern");
        assert_eq!(
            matching_line(text, &pattern).as_deref(),
            Some("test result: FAILED")
        );
        let none = Regex::new("panicked").expect("a pattern");
        assert_eq!(matching_line(text, &none), None);
    }

    #[test]
    fn the_last_lines_of_a_text_are_its_end() {
        assert_eq!(last_lines("a\nb\nc", 2), "b\nc");
        assert_eq!(last_lines("a\nb\nc", 10), "a\nb\nc");
        assert_eq!(last_lines("a\nb\nc", 0), "");
    }
}
