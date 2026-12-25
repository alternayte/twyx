//! Adoption: taking over the holders that outlived a daemon.
//!
//! At start-up every holder is asked at once, each on its own thread, and
//! each has [`tuning::HOLDER_WELCOME_TIMEOUT`] to answer, so one stopped or
//! stuck holder holds up neither the others nor the daemon. A holder that
//! does not answer in time keeps its socket and is asked again every
//! [`tuning::HOLDER_ADOPT_RETRY`] from a thread of its own.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::thread;
use std::time::Instant;

use twyx_core::pane::PaneId;
use twyx_core::tuning;
use twyx_protocol::client::{FromDaemon, Launch, LegacyHolder, PaneState};
use twyx_protocol::holder::{ToHolder, Welcome};

use crate::daemon::{Daemon, Event, Pane};
use crate::holders::{self, Adoption, HolderLink};
use crate::store::SavedPane;

/// Holders that did not answer, by pane.
#[derive(Debug, Default)]
pub(crate) struct Busy {
    pub holders: BTreeMap<PaneId, BusyHolder>,
    pub last_try: Option<Instant>,
}

/// A holder that did not answer.
#[derive(Debug)]
pub(crate) struct BusyHolder {
    pub socket: PathBuf,
    /// Whether a thread is asking it now.
    pub asking: bool,
    /// The user closed its pane, or ran it again, in the meantime: if it
    /// ever answers, it is told to end.
    pub closed: bool,
}

impl Daemon {
    /// Takes over every holder that outlived a daemon. A holder with no pane
    /// row gets one, and is shown in the "Recovered" tab.
    pub(crate) fn adopt(&mut self) {
        let Ok(entries) = std::fs::read_dir(self.paths.panes_dir()) else {
            return;
        };
        let mut asked = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            let Some(pane) = path
                .file_stem()
                .and_then(|stem| stem.to_str())
                .and_then(|stem| stem.parse::<PaneId>().ok())
            else {
                continue;
            };
            let (build, socket) = (self.build.clone(), path.clone());
            let asking = thread::Builder::new()
                .name(format!("twyx-adopt-{pane}"))
                .spawn(move || holders::adopt(&socket, pane, build));
            asked.push((pane, path, asking));
        }
        for (pane, path, asking) in asked {
            let adoption = match asking {
                Ok(handle) => handle.join().unwrap_or(Adoption::Busy),
                Err(_) => holders::adopt(&path, pane, self.build.clone()),
            };
            self.take_adoption(pane, path, adoption, false);
        }
    }

    /// Asks again each holder that did not answer, once per retry period.
    pub(crate) fn retry_busy(&mut self) {
        if self.busy.holders.is_empty()
            || self
                .busy
                .last_try
                .is_some_and(|last| last.elapsed() < tuning::HOLDER_ADOPT_RETRY)
        {
            return;
        }
        self.busy.last_try = Some(Instant::now());
        for (pane, busy) in &mut self.busy.holders {
            if busy.asking {
                continue;
            }
            let (pane, socket) = (*pane, busy.socket.clone());
            let (build, events) = (self.build.clone(), self.events.clone());
            // The holder's messages are read only once the daemon has put
            // the link in place, so none of them finds the pane unlinked.
            let asked = thread::Builder::new()
                .name(format!("twyx-adopt-{pane}"))
                .spawn(move || {
                    let adoption = holders::adopt(&socket, pane, build);
                    let _ = events.send(Event::Adopted {
                        pane,
                        socket,
                        adoption,
                    });
                });
            busy.asking = asked.is_ok();
        }
    }

    /// A holder asked again answered, or did not.
    pub(crate) fn adopted_later(&mut self, pane: PaneId, socket: PathBuf, adoption: Adoption) {
        if let Some(busy) = self.busy.holders.get_mut(&pane) {
            busy.asking = false;
        }
        if matches!(adoption, Adoption::Busy) {
            return;
        }
        let closed = self
            .busy
            .holders
            .remove(&pane)
            .is_some_and(|busy| busy.closed);
        if closed {
            self.end_closed(pane, &socket, adoption);
            return;
        }
        self.take_adoption(pane, socket, adoption, true);
    }

    /// Notes that a pane whose holder has not answered was closed or run
    /// again, so the holder is told to end if it answers.
    pub(crate) fn forsake_busy(&mut self, pane: PaneId) {
        if let Some(busy) = self.busy.holders.get_mut(&pane) {
            busy.closed = true;
        }
    }

    /// A holder whose pane went while it did not answer: it is told to end,
    /// and killed if it does not, like any closed pane's holder.
    fn end_closed(&mut self, pane: PaneId, socket: &std::path::Path, adoption: Adoption) {
        match adoption {
            Adoption::Linked(link, _, reader) => {
                link.send(ToHolder::Kill);
                self.closing.insert(pane, (link, Instant::now()));
                reader.start(self.events.clone());
            }
            Adoption::Gone => {
                let _ = std::fs::remove_file(socket);
            }
            Adoption::Busy | Adoption::Legacy(_) => {}
        }
    }

    fn take_adoption(&mut self, pane: PaneId, socket: PathBuf, adoption: Adoption, late: bool) {
        match adoption {
            Adoption::Linked(link, welcome, reader) => {
                self.link_holder(pane, link, *welcome, late);
                reader.start(self.events.clone());
            }
            // A holder from a build too old to adopt keeps running; the user
            // decides when it goes.
            Adoption::Legacy(legacy) => {
                self.legacy.push(LegacyHolder {
                    socket: socket.to_string_lossy().into_owned(),
                    major: legacy.major,
                    pid: legacy.pid,
                });
                if late {
                    self.settle_unanswered(pane);
                }
            }
            // A holder that is stopped or stuck is alive: its socket stays.
            Adoption::Busy => {
                eprintln!("twyx daemon: the holder of pane {pane} did not answer; asking again");
                self.busy.holders.insert(
                    pane,
                    BusyHolder {
                        socket,
                        asking: false,
                        closed: false,
                    },
                );
            }
            // Nothing listens: the socket is stale. A shell whose holder
            // turned out dead after start-up comes back now.
            Adoption::Gone => {
                let _ = std::fs::remove_file(&socket);
                if late {
                    self.settle_unanswered(pane);
                    if !self.revive(pane, false) {
                        self.resume_later(pane);
                    }
                    if self.panes.contains_key(&pane) && self.leaf_of(pane).is_none() {
                        // A leafless pane start-up kept for its holder goes.
                        self.reconcile();
                        self.broadcast_workspace();
                    }
                }
            }
        }
    }

    /// A pane whose holder did not answer at start-up, and that the daemon
    /// cannot take over after all: its check run ends and its loop step is
    /// lost, as start-up would have decided had the answer come in time.
    fn settle_unanswered(&mut self, pane: PaneId) {
        self.check_gone(pane);
        self.loop_lost(pane);
    }

    fn link_holder(&mut self, pane: PaneId, link: HolderLink, welcome: Welcome, late: bool) {
        let (cols, rows) = holders::screen_size(&welcome.snapshot);
        if let Some(entry) = self.panes.get_mut(&pane) {
            entry.link = Some(link);
            entry.state = PaneState::Running;
            entry.screen = Some(welcome.snapshot.clone());
            entry.cols = cols;
            entry.rows = rows;
            if late {
                if self.leaf_of(pane).is_none() {
                    // A leafless pane start-up kept for its holder goes in
                    // the Recovered tab, as it would have at start-up.
                    self.reconcile();
                    self.broadcast_workspace();
                }
                self.came_back(pane, welcome.snapshot);
            }
            return;
        }
        let row = SavedPane {
            id: pane,
            workspace: self.default_workspace,
            cwd: String::new(),
            last_cwd: None,
            spawn_worktree: None,
            env: Vec::new(),
            launch: Launch::Unknown,
            state: PaneState::Running,
            title: String::new(),
            cols,
            rows,
            history: false,
            agent: None,
        };
        if let Err(error) = self.store.new_pane(&row, Some(pane)) {
            eprintln!("twyx daemon: {error:#}");
        }
        self.panes.insert(
            pane,
            Pane {
                agent: crate::agents::PaneAgent::default(),
                link: Some(link),
                cols,
                rows,
                state: PaneState::Running,
                screen: Some(welcome.snapshot.clone()),
                launch: Launch::Unknown,
                cwd: String::new(),
                last_cwd: None,
                name: String::new(),
                title: String::new(),
                history: false,
                workspace: self.default_workspace,
                spawn_worktree: None,
                env: Vec::new(),
            },
        );
        if late {
            // The pane has no leaf yet; the Recovered tab gets one.
            self.reconcile();
            self.broadcast_workspace();
            self.came_back(pane, welcome.snapshot);
        }
    }

    /// A pane whose holder was adopted after start-up: its agent session
    /// comes back if its process lives, and clients get its screen.
    fn came_back(&mut self, pane: PaneId, snapshot: Vec<u8>) {
        if let Some(entry) = self.panes.get_mut(&pane)
            && entry
                .agent
                .ended
                .as_ref()
                .is_some_and(crate::agents::Session::alive)
        {
            entry.agent.session = entry.agent.ended.take();
            self.send_rules(pane);
        }
        self.broadcast_frames(FromDaemon::Snapshot {
            pane: pane.raw(),
            seq: 0,
            body: snapshot,
        });
        self.broadcast_pane(pane);
        self.send_colours(pane);
        if let Some((tab, _)) = self.leaf_of(pane) {
            self.apply_size(tab);
        }
    }
}
