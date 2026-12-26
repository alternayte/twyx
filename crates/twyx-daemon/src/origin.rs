//! Where a client runs: whether the process behind a connection is, or was
//! started by, an agent session in a pane. twyx looks at the process that
//! holds the socket and its parents, so an agent does not have to say it.
//! The pane a command names itself counts too, for a process that left its
//! parents.

use std::sync::mpsc::Sender;

use twyx_core::pane::PaneId;
use twyx_protocol::client::{NoteAgent, ToDaemon};

use crate::daemon::{Daemon, Event};

/// Finds a connection's processes once, before the first message that needs
/// them: the look at the system's processes must not hold the daemon up.
#[derive(Debug)]
pub(crate) struct Origin {
    pid: Option<u32>,
    told: bool,
}

impl Origin {
    pub(crate) fn new(pid: Option<u32>) -> Self {
        Self { pid, told: false }
    }

    pub(crate) fn before(&mut self, client: u64, message: &ToDaemon, events: &Sender<Event>) {
        if self.told
            || !matches!(
                message,
                ToDaemon::MarkReviewed { .. }
                    | ToDaemon::AddNote { .. }
                    | ToDaemon::DecideNote { .. }
            )
        {
            return;
        }
        self.told = true;
        if let Some(pid) = self.pid {
            let _ = events.send(Event::ClientOrigin {
                client,
                lineage: crate::reap::lineage(pid),
            });
        }
    }
}

impl Daemon {
    /// The agent session a client's process belongs to, and its pane.
    pub(crate) fn agent_behind(&self, client: u64) -> Option<(PaneId, NoteAgent)> {
        let client = self.clients.get(&client)?;
        self.panes.iter().find_map(|(id, pane)| {
            let session = pane.agent.session.as_ref()?;
            let from = client.runs_in == Some(*id)
                || session
                    .pid()
                    .is_some_and(|pid| client.lineage.contains(&pid));
            from.then(|| {
                (
                    *id,
                    NoteAgent {
                        kind: session.kind.clone(),
                        session: session.reference.clone(),
                    },
                )
            })
        })
    }

    /// Refuses what only the user decides, when an agent asks for it.
    pub(crate) fn refuse_agent(&mut self, client: u64, what: &str) -> bool {
        let Some((pane, agent)) = self.agent_behind(client) else {
            return false;
        };
        self.refuse(
            client,
            format!(
                "{what} is the user's to do, not {}'s in pane {pane}",
                agent.kind
            ),
        );
        true
    }
}
