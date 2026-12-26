//! The inbox: one item per pane, and one per worktree's landing, that needs
//! the user, kept until the user dismisses it. A pane's item is read once
//! its pane comes into view in a focused client, and a landing's once its
//! landing view opens; "mark unread" holds until that happens again.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Instant;

use twyx_core::agent::Need;
use twyx_core::config::Notice;
use twyx_core::inbox::{Reason, mark, plain, waits};
use twyx_core::pane::PaneId;
use twyx_core::theme::AgentState as Mark;
use twyx_core::tuning;
use twyx_protocol::client::{FromDaemon, InboxItem, LandingItem, PaneState};
use twyx_protocol::holder::ProgramState;

use crate::agents::{Session, now_ms};
use crate::daemon::Daemon;
use crate::store::SavedItem;

/// What an item is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum About {
    Pane(PaneId),
    /// The landing of this worktree.
    Landing(u64),
}

#[derive(Debug, Clone)]
pub(crate) struct Item {
    pub about: About,
    pub reason: Reason,
    pub created_ms: u64,
    pub read: bool,
}

impl From<SavedItem> for Item {
    fn from(saved: SavedItem) -> Self {
        Self {
            about: saved.about,
            reason: saved.reason,
            created_ms: saved.created_ms,
            read: saved.read,
        }
    }
}

impl Daemon {
    /// A pane needs the user: its item comes back unread with this reason,
    /// or a new one appears. A pane in view in a focused client is seen.
    pub(crate) fn raise(&mut self, pane: PaneId, reason: Reason) {
        // A loop step's turns and exit are the loop's to act on.
        if matches!(reason, Reason::TurnFinished | Reason::Failed) && self.steps_in(pane) {
            return;
        }
        // A reviewer's end is the review's.
        if matches!(reason, Reason::TurnFinished | Reason::Failed) && self.review_ends(pane) {
            return;
        }
        self.reload_config();
        let notice = self.config.notifications.for_reason(reason);
        if notice == Notice::Off {
            return;
        }
        let existing = self
            .inbox
            .iter()
            .find(|(_, item)| item.about == About::Pane(pane))
            .map(|(id, _)| *id);
        let session = self
            .panes
            .get(&pane)
            .and_then(|entry| entry.agent.session.as_ref())
            .and_then(|session| session.to_saved())
            .map(|saved| saved.row);
        let created_ms = now_ms();
        let id =
            match self
                .store
                .raise_item(existing, About::Pane(pane), session, reason, created_ms)
            {
                Ok(id) => id,
                Err(error) => {
                    eprintln!("twyx daemon: {error:#}");
                    return;
                }
            };
        self.inbox.insert(
            id,
            Item {
                about: About::Pane(pane),
                reason,
                created_ms,
                read: false,
            },
        );
        // Invariant 23: a pane in view in a focused client is seen, and
        // never notifies.
        let seen = self.in_view().contains(&pane);
        if seen {
            self.set_read(id, true);
        }
        if matches!(notice, Notice::Notify | Notice::Sound) && !self.too_soon(Some(pane)) {
            // A client left open with the pane in view is no user.
            let told = self.tell_away(id);
            let sent = !seen && self.send_notice(pane, reason, notice == Notice::Sound);
            if told || sent {
                self.noticed(Some(pane));
            }
        }
        self.inbox_changed = true;
    }

    /// A landing reached a state that needs the user: its one item comes
    /// back unread, or a new one appears.
    pub(crate) fn raise_landing(&mut self, worktree: u64, body: &str) {
        self.reload_config();
        let notice = self.config.notifications.landing;
        if notice == Notice::Off {
            return;
        }
        let about = About::Landing(worktree);
        let existing = self.item_about(about);
        let created_ms = now_ms();
        let id = match self
            .store
            .raise_item(existing, about, None, Reason::Landing, created_ms)
        {
            Ok(id) => id,
            Err(error) => {
                eprintln!("twyx daemon: {error:#}");
                return;
            }
        };
        self.inbox.insert(
            id,
            Item {
                about,
                reason: Reason::Landing,
                created_ms,
                read: false,
            },
        );
        self.inbox_changed = true;
        if !matches!(notice, Notice::Notify | Notice::Sound) || self.too_soon(None) {
            return;
        }
        let told = self.tell_away(id);
        let client = self.notice_client();
        if let Some(client) = client {
            self.post(
                &client.out,
                FromDaemon::Notify {
                    title: "twyx".to_owned(),
                    body: plain(body, tuning::NOTIFY_TEXT_MAX),
                    sound: notice == Notice::Sound,
                    pane: None,
                },
            );
        }
        if told || client.is_some() {
            self.noticed(None);
        }
    }

    /// Whether a notification went out too short a time ago for another:
    /// one for this pane, or any.
    pub(crate) fn too_soon(&self, pane: Option<PaneId>) -> bool {
        let within = |last: Option<&Instant>, gap| last.is_some_and(|last| last.elapsed() < gap);
        within(
            pane.and_then(|pane| self.notified.get(&pane)),
            tuning::NOTIFY_PANE_GAP,
        ) || within(self.last_notice.as_ref(), tuning::NOTIFY_GAP)
    }

    /// A notification went out now, for this pane or for a landing.
    pub(crate) fn noticed(&mut self, pane: Option<PaneId>) {
        let now = Instant::now();
        if let Some(pane) = pane {
            self.notified.insert(pane, now);
        }
        self.last_notice = Some(now);
    }

    /// The item about a pane or a landing, if there is one.
    pub(crate) fn item_about(&self, about: About) -> Option<u64> {
        self.inbox
            .iter()
            .find(|(_, item)| item.about == about)
            .map(|(id, _)| *id)
    }

    /// The client that gets a notification: the focused one with the latest
    /// input, else any with the latest input.
    pub(crate) fn notice_client(&self) -> Option<&crate::daemon::Client> {
        self.clients
            .values()
            .filter(|client| client.attended())
            .max_by_key(|client| (client.focused, client.used))
    }

    /// Sends a notification to one client: the focused one with the latest
    /// input, else any with the latest input. Whether one is there.
    fn send_notice(&self, pane: PaneId, reason: Reason, sound: bool) -> bool {
        let Some(client) = self.notice_client() else {
            return false;
        };
        let Some(entry) = self.panes.get(&pane) else {
            return false;
        };
        let agent = entry
            .agent
            .session
            .as_ref()
            .or(entry.agent.ended.as_ref())
            .map(|session| session.kind.clone());
        let (need, message) = self.program_words(pane);
        let what = match reason {
            Reason::NeedsApproval => waits(need).word(),
            Reason::TurnFinished => "is done",
            Reason::Failed => "failed",
            Reason::CheckEnded | Reason::Loop | Reason::Landing | Reason::Review => "",
        };
        let place = self
            .workspaces
            .get(&entry.workspace)
            .map(|workspace| workspace.name.clone())
            .unwrap_or_default();
        let who = agent.unwrap_or_else(|| format!("pane {pane}"));
        let body = match reason {
            // A check's pane title carries its name and result.
            Reason::CheckEnded => format!("{} · {place}", entry.title),
            Reason::Loop => {
                let detail = self
                    .loop_item(pane)
                    .map(|looped| format!("loop {}: {}", looped.state.name(), looped.detail))
                    .unwrap_or_default();
                format!("{detail} · {place}")
            }
            Reason::Review => {
                let detail = self
                    .review_item(pane)
                    .map(|item| twyx_core::review::summary(item.findings, item.changed))
                    .unwrap_or_default();
                format!("{who}: {detail} · {place}")
            }
            _ => match message {
                Some(message) => format!("{who} {what} · {place}: {message}"),
                None => format!("{who} {what} · {place}"),
            },
        };
        let body = plain(&body, tuning::NOTIFY_TEXT_MAX);
        self.post(
            &client.out,
            FromDaemon::Notify {
                title: "twyx".to_owned(),
                body,
                sound,
                pane: Some(pane.raw()),
            },
        );
        true
    }

    pub(crate) fn set_read(&mut self, id: u64, read: bool) {
        let Some(item) = self.inbox.get_mut(&id) else {
            return;
        };
        if item.read == read {
            return;
        }
        item.read = read;
        if let Err(error) = self.store.read_item(id, read) {
            eprintln!("twyx daemon: {error:#}");
        }
        self.inbox_changed = true;
    }

    pub(crate) fn dismiss(&mut self, id: u64) {
        if self.inbox.remove(&id).is_none() {
            return;
        }
        if let Err(error) = self.store.dismiss_item(id) {
            eprintln!("twyx daemon: {error:#}");
        }
        self.inbox_changed = true;
    }

    /// The panes in view in each focused interactive client.
    fn views(&self) -> BTreeMap<u64, BTreeSet<PaneId>> {
        self.clients
            .iter()
            .filter(|(_, client)| client.interactive && client.focused)
            .map(|(id, client)| {
                if client.one_pane {
                    return (*id, self.focused_pane(*id).into_iter().collect());
                }
                let shown = client
                    .tab
                    .and_then(|tab| self.tab(tab))
                    .map(|tab| tab.layout.shown())
                    .unwrap_or_default();
                (*id, shown.into_iter().collect())
            })
            .collect()
    }

    pub(crate) fn in_view(&self) -> BTreeSet<PaneId> {
        self.views().into_values().flatten().collect()
    }

    /// Reads the items of panes that came into view since the last call,
    /// and sends the inbox to watching clients when it changed.
    pub(crate) fn settle_inbox(&mut self) {
        let views = self.views();
        let mut arrived = Vec::new();
        for (client, shown) in &views {
            let before = self.clients.get(client).map(|client| &client.seen);
            arrived.extend(
                shown
                    .iter()
                    .filter(|pane| before.is_none_or(|seen| !seen.contains(pane))),
            );
        }
        for client in self.clients.values_mut() {
            client.seen = BTreeSet::new();
        }
        for (client, shown) in views {
            if let Some(entry) = self.clients.get_mut(&client) {
                entry.seen = shown;
            }
        }
        let unread: Vec<u64> = self
            .inbox
            .iter()
            .filter(|(_, item)| {
                !item.read && matches!(&item.about, About::Pane(pane) if arrived.contains(pane))
            })
            .map(|(id, _)| *id)
            .collect();
        for id in unread {
            self.set_read(id, true);
        }
        if std::mem::take(&mut self.inbox_changed) {
            let items = self.inbox_items();
            for client in self.clients.values().filter(|client| client.watching) {
                self.post(&client.out, FromDaemon::Inbox(items.clone()));
            }
        }
    }

    /// What the pane's agent or program needs, and its own words for its
    /// state.
    fn program_words(&self, pane: PaneId) -> (Option<Need>, Option<String>) {
        let Some(entry) = self.panes.get(&pane) else {
            return (None, None);
        };
        match (&entry.agent.program, &entry.agent.session) {
            (Some(program), _) => (program.state.need(), program.message.clone()),
            (None, Some(session)) => {
                let info = session.info();
                (info.need, info.message)
            }
            (None, None) => (None, None),
        }
    }

    /// A pane's status mark.
    pub(crate) fn mark(&self, pane: PaneId) -> Option<Mark> {
        let entry = self.panes.get(&pane)?;
        let failed = match &entry.state {
            PaneState::Exited { code } => *code != 0,
            PaneState::Killed { .. } => true,
            PaneState::Running | PaneState::Lost => false,
        };
        let unread = self
            .inbox
            .values()
            .any(|item| item.about == About::Pane(pane) && !item.read);
        if let Some(program) = &entry.agent.program {
            let state = (program.state.agent(), program.state.need());
            let failed = failed || (unread && program.state == ProgramState::Error);
            // What it left stays until the user saw it.
            let shown = unread || program.state.ends_with_process();
            return mark(failed, shown.then_some(state), unread);
        }
        let session = entry.agent.session.as_ref();
        let failed = failed || (unread && session.is_some_and(Session::failed));
        let agent = session.map(|session| {
            let info = session.info();
            (info.state, info.need)
        });
        mark(failed, agent, unread)
    }

    pub(crate) fn inbox_items(&self) -> Vec<InboxItem> {
        let mut items: Vec<InboxItem> = self
            .inbox
            .iter()
            .filter_map(|(id, item)| {
                let pane = match item.about {
                    About::Pane(pane) => pane,
                    About::Landing(worktree) => return self.landing_item(*id, item, worktree),
                };
                let entry = self.panes.get(&pane)?;
                let workspace = self.workspaces.get(&entry.workspace);
                let worktree = entry
                    .spawn_worktree
                    .and_then(|worktree| self.worktrees.get(&worktree));
                let project = worktree
                    .map(|worktree| worktree.project)
                    .or_else(|| workspace.and_then(|workspace| workspace.project))
                    .and_then(|project| self.projects.get(&project));
                Some(InboxItem {
                    item: *id,
                    pane: Some(pane.raw()),
                    reason: item.reason,
                    agent: entry.agent.session.as_ref().map(|session| {
                        let info = session.info();
                        (info.state, info.source)
                    }),
                    mark: self.mark(pane),
                    created_ms: item.created_ms,
                    read: item.read,
                    workspace: Some(entry.workspace),
                    project: project.map(|project| project.name.clone()),
                    worktree: worktree.map(|worktree| worktree.admin.clone()),
                    title: self.pane_info(pane, entry).name,
                    message: self.program_words(pane).1,
                    looped: (item.reason == Reason::Loop)
                        .then(|| self.loop_item(pane))
                        .flatten(),
                    landing: None,
                    review: (item.reason == Reason::Review)
                        .then(|| self.review_item(pane))
                        .flatten(),
                    machine: None,
                    offline: false,
                })
            })
            .collect();
        items.sort_by_key(|item| std::cmp::Reverse(item.created_ms));
        items
    }

    fn landing_item(&self, id: u64, item: &Item, worktree: u64) -> Option<InboxItem> {
        let info = self.worktree_info(worktree)?;
        let state = info.landing.or_else(|| self.landing_told(worktree))?;
        let (title, message) = self.landing_words(worktree);
        Some(InboxItem {
            item: id,
            pane: None,
            reason: item.reason,
            agent: None,
            mark: Some(state.mark()),
            created_ms: item.created_ms,
            read: item.read,
            workspace: info.workspace,
            project: self
                .projects
                .get(&info.project)
                .map(|project| project.name.clone()),
            worktree: Some(info.name),
            title,
            message,
            looped: None,
            landing: Some(LandingItem { worktree, state }),
            review: None,
            machine: None,
            offline: false,
        })
    }
}
