//! A pane's bell and its notifications, for a pane with no agent session.
//!
//! The bell rings the outer terminal through a client. A bell or a
//! notification the user did not see marks the pane until it comes into
//! view in a focused client; the clients show the mark on the pane's tab
//! and in the sidebar. An agent session's bell and notifications are the
//! agent's: they move its state and its inbox item instead.

use std::time::Instant;

use twyx_core::inbox::plain;
use twyx_core::pane::PaneId;
use twyx_core::tuning;
use twyx_protocol::client::{BELL_MINOR, FromDaemon};

use crate::agents::Terminal;
use crate::daemon::Daemon;

impl Daemon {
    /// A pane rang its bell.
    pub(crate) fn bell(&mut self, pane: PaneId) {
        if self.has_agent(pane) {
            self.terminal(pane, Terminal::Attention);
            return;
        }
        self.unseen(pane);
        if self.config.bell_audible {
            self.ring(pane);
        }
    }

    /// A pane sent a notification, with OSC 9 or OSC 777.
    pub(crate) fn pane_notification(&mut self, pane: PaneId, title: &str, body: &str) {
        if self.has_agent(pane) {
            self.terminal(pane, Terminal::Attention);
            return;
        }
        self.unseen(pane);
        self.pane_notice(pane, title, body);
    }

    fn has_agent(&self, pane: PaneId) -> bool {
        self.panes
            .get(&pane)
            .is_some_and(|entry| entry.agent.session.is_some())
    }

    /// Marks a pane that is not in view in a focused client.
    fn unseen(&mut self, pane: PaneId) {
        if !self.in_view().contains(&pane) {
            self.bells.insert(pane);
        }
    }

    /// Rings the bell of the clients that show the pane's workspace, else
    /// of the client used last; each at most once a [`tuning::BELL_GAP`].
    fn ring(&mut self, pane: PaneId) {
        let Some(workspace) = self.panes.get(&pane).map(|entry| entry.workspace) else {
            return;
        };
        let ringing =
            |client: &crate::daemon::Client| client.attended() && client.minor >= BELL_MINOR;
        let mut chosen: Vec<u64> = self
            .clients
            .iter()
            .filter(|(_, client)| {
                ringing(client) && client.interactive && client.workspace == workspace
            })
            .map(|(id, _)| *id)
            .collect();
        if chosen.is_empty() {
            chosen.extend(
                self.clients
                    .iter()
                    .filter(|(_, client)| ringing(client))
                    .max_by_key(|(_, client)| (client.focused, client.used))
                    .map(|(id, _)| *id),
            );
        }
        let now = Instant::now();
        for id in chosen {
            let Some(client) = self.clients.get_mut(&id) else {
                continue;
            };
            if client
                .rang
                .is_some_and(|rang| now.duration_since(rang) < tuning::BELL_GAP)
            {
                continue;
            }
            client.rang = Some(now);
            let out = client.out.clone();
            self.post(&out, FromDaemon::Bell { pane: pane.raw() });
        }
    }

    /// Shows a pane's own notification on one client, as an agent's goes:
    /// never for a pane in view in a focused client, and not sooner than
    /// the notification gaps allow.
    fn pane_notice(&mut self, pane: PaneId, title: &str, body: &str) {
        if self.in_view().contains(&pane) {
            return;
        }
        let now = Instant::now();
        if self
            .notified
            .get(&pane)
            .is_some_and(|last| now.duration_since(*last) < tuning::NOTIFY_PANE_GAP)
            || self
                .last_notice
                .is_some_and(|last| now.duration_since(last) < tuning::NOTIFY_GAP)
        {
            return;
        }
        let Some(client) = self
            .clients
            .values()
            .filter(|client| client.attended())
            .max_by_key(|client| (client.focused, client.used))
        else {
            return;
        };
        let Some(entry) = self.panes.get(&pane) else {
            return;
        };
        let place = self
            .workspaces
            .get(&entry.workspace)
            .map(|workspace| workspace.name.clone())
            .unwrap_or_default();
        let title = match plain(title, tuning::NOTIFY_TEXT_MAX) {
            title if title.is_empty() => "twyx".to_owned(),
            title => title,
        };
        let body = plain(&format!("{body} · {place}"), tuning::NOTIFY_TEXT_MAX);
        self.post(
            &client.out,
            FromDaemon::Notify {
                title,
                body,
                sound: false,
                pane: Some(pane.raw()),
            },
        );
        self.notified.insert(pane, now);
        self.last_notice = Some(now);
    }

    /// Drops the marks of panes that came into view or are gone, and sends
    /// the marks to the clients that read them when they changed.
    pub(crate) fn settle_bells(&mut self) {
        if !self.bells.is_empty() {
            let view = self.in_view();
            let panes = &self.panes;
            self.bells
                .retain(|pane| panes.contains_key(pane) && !view.contains(pane));
        }
        let marked: Vec<u64> = self.bells.iter().map(|pane| pane.raw()).collect();
        if marked == self.bells_told {
            return;
        }
        self.bells_told.clone_from(&marked);
        for client in self
            .clients
            .values()
            .filter(|client| client.attended() && client.minor >= BELL_MINOR)
        {
            self.post(
                &client.out,
                FromDaemon::Bells {
                    panes: marked.clone(),
                },
            );
        }
    }

    /// Gives a client that just came the marks there are, even none: a
    /// client that comes back after a restart still shows the old ones.
    pub(crate) fn hello_bells(&self, client: u64) {
        let Some(client) = self.clients.get(&client) else {
            return;
        };
        if client.attended() && client.minor >= BELL_MINOR {
            self.post(
                &client.out,
                FromDaemon::Bells {
                    panes: self.bells_told.clone(),
                },
            );
        }
    }
}
