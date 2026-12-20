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
use twyx_protocol::holder::Welcome;

use crate::daemon::{Daemon, Event, Pane};
use crate::holders::{self, Adoption, HolderLink};
use crate::store::SavedPane;

/// Holders that did not answer, by pane, and whether one is being asked.
#[derive(Debug, Default)]
pub(crate) struct Busy {
    pub holders: BTreeMap<PaneId, (PathBuf, bool)>,
    pub last_try: Option<Instant>,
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
            let (build, events, socket) = (self.build.clone(), self.events.clone(), path.clone());
            let asking = thread::Builder::new()
                .name(format!("twyx-adopt-{pane}"))
                .spawn(move || holders::adopt(socket, pane, build, events));
            asked.push((pane, path, asking));
        }
        for (pane, path, asking) in asked {
            let adoption = match asking {
                Ok(handle) => handle.join().unwrap_or(Adoption::Busy),
                Err(_) => {
                    holders::adopt(path.clone(), pane, self.build.clone(), self.events.clone())
                }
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
        for (pane, (socket, asking)) in &mut self.busy.holders {
            if *asking {
                continue;
            }
            let (pane, socket) = (*pane, socket.clone());
            let (build, events) = (self.build.clone(), self.events.clone());
            let asked = thread::Builder::new()
                .name(format!("twyx-adopt-{pane}"))
                .spawn(move || {
                    let adoption = holders::adopt(socket.clone(), pane, build, events.clone());
                    let _ = events.send(Event::Adopted {
                        pane,
                        socket,
                        adoption,
                    });
                });
            *asking = asked.is_ok();
        }
    }

    /// A holder asked again answered, or did not.
    pub(crate) fn adopted_later(&mut self, pane: PaneId, socket: PathBuf, adoption: Adoption) {
        if let Some((_, asking)) = self.busy.holders.get_mut(&pane) {
            *asking = false;
        }
        if matches!(adoption, Adoption::Busy) {
            return;
        }
        self.busy.holders.remove(&pane);
        self.take_adoption(pane, socket, adoption, true);
    }

    fn take_adoption(&mut self, pane: PaneId, socket: PathBuf, adoption: Adoption, late: bool) {
        match adoption {
            Adoption::Linked(link, welcome) => self.link_holder(pane, link, *welcome, late),
            // A holder from a build too old to adopt keeps running; the user
            // decides when it goes.
            Adoption::Legacy(legacy) => self.legacy.push(LegacyHolder {
                socket: socket.to_string_lossy().into_owned(),
                major: legacy.major,
                pid: legacy.pid,
            }),
            // A holder that is stopped or stuck is alive: its socket stays.
            Adoption::Busy => {
                eprintln!("twyx daemon: the holder of pane {pane} did not answer; asking again");
                self.busy.holders.insert(pane, (socket, false));
            }
            // Nothing listens: the socket is stale.
            Adoption::Gone => {
                let _ = std::fs::remove_file(&socket);
            }
        }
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
