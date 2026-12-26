//! Every machine a client shows, and which one is in view.
//!
//! The panes, views and leaves of a client belong to the machine in view.
//! Of each other machine the client keeps its overview, its inbox and its
//! bells, and a connection at rest. Two daemons use the same numbers, so
//! nothing here takes an id without its machine; `None` is the machine the
//! client runs on.

use std::collections::BTreeSet;
use std::time::Instant;

use twyx_core::machine::{Machine, THIS};
use twyx_core::tuning::PRESENT_GAP;

use crate::client::{
    AWAY_MINOR, FromDaemon, InboxItem, Launch, MACHINES_MINOR, Overview, Place, ToDaemon,
};
use crate::connection::Parts;
use crate::dialog::{Dialog, Purpose};
use crate::input::InputEvent;
use crate::lists::{age, now_ms};
use crate::machines::{self, Trouble};
use crate::palette::Listed;
use crate::sidebar::Target;
use crate::workspaces::{Effect, Workspaces};

/// How the connection to a machine is.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Standing {
    #[default]
    Connecting,
    Up,
    Down {
        trouble: Trouble,
        /// When it was lost, in milliseconds since the Unix epoch.
        since: u64,
    },
}

impl Standing {
    fn is_down(&self) -> bool {
        matches!(self, Standing::Down { .. })
    }

    /// The word on the machine's row.
    fn word(&self) -> String {
        match self {
            Standing::Connecting => "connecting".to_owned(),
            Standing::Up => String::new(),
            Standing::Down {
                trouble: trouble @ Trouble::Offline(_),
                since,
            } => format!(
                "{} {}",
                trouble.word(),
                age(now_ms().saturating_sub(*since))
            ),
            Standing::Down { trouble, .. } => trouble.word().to_owned(),
        }
    }

    fn reason(&self) -> String {
        match self {
            Standing::Connecting | Standing::Up => String::new(),
            Standing::Down { trouble, .. } => trouble.reason(),
        }
    }
}

/// One machine, as it last said it is. While it is in view, its overview
/// and bells are the client's own.
#[derive(Debug, Default)]
pub struct Known {
    /// `None` is the machine the client runs on.
    machine: Option<Machine>,
    standing: Standing,
    pub(crate) overview: Option<Overview>,
    pub(crate) bells: BTreeSet<u64>,
    inbox: Vec<InboxItem>,
    /// Its connection, while another machine is in view.
    parts: Option<Parts>,
    /// The workspace the client showed on it last.
    shown: Option<u64>,
}

impl Known {
    /// The machine the client runs on, whose daemon it starts with.
    pub(crate) fn here() -> Self {
        Self {
            standing: Standing::Up,
            ..Self::default()
        }
    }

    pub(crate) fn name(&self) -> Option<String> {
        self.machine.as_ref().map(|machine| machine.name.clone())
    }

    pub(crate) fn is_down(&self) -> bool {
        self.standing.is_down()
    }

    /// Its own row in the sidebar.
    pub(crate) fn row(&self) -> crate::sidebar::Row {
        crate::sidebar::machine(
            self.machine
                .as_ref()
                .map_or(THIS, |machine| machine.name.as_str()),
            self.standing.word(),
            self.standing.reason(),
        )
    }
}

impl Workspaces {
    /// This machine, then the others in the order of the config.
    pub(crate) fn every(&self) -> impl Iterator<Item = &Known> {
        std::iter::once(&self.home).chain(&self.others)
    }

    fn known(&self, machine: &Option<String>) -> Option<&Known> {
        self.every().find(|known| known.name() == *machine)
    }

    fn known_mut(&mut self, machine: &Option<String>) -> Option<&mut Known> {
        std::iter::once(&mut self.home)
            .chain(&mut self.others)
            .find(|known| known.name() == *machine)
    }

    pub(crate) fn overview_on(&self, machine: &Option<String>) -> Option<&Overview> {
        if *machine == self.view {
            return self.overview.as_ref();
        }
        self.known(machine)?.overview.as_ref()
    }

    /// Keeps the machines of the config. When the one in view is gone from
    /// it, this machine comes into view.
    pub fn machines(&mut self, machines: &[Machine]) -> Effect {
        let mut before = std::mem::take(&mut self.others);
        self.others = machines
            .iter()
            .map(|machine| {
                match before
                    .iter()
                    .position(|known| known.machine.as_ref() == Some(machine))
                {
                    Some(at) => before.swap_remove(at),
                    None => Known {
                        machine: Some(machine.clone()),
                        ..Known::default()
                    },
                }
            })
            .collect();
        self.merge_inbox();
        if self.known(&self.view).is_none() {
            return Effect {
                view: Some(None),
                ..Effect::default()
            };
        }
        Effect::default()
    }

    /// Takes a new connection to a machine. When that machine is in view
    /// the client gets it back, to attend to.
    pub fn connected(&mut self, machine: &Option<String>, parts: Parts) -> Option<Parts> {
        let in_view = *machine == self.view;
        let (sidebar, focused) = (self.sidebar_shown, self.focused);
        if let Some(present) = self.present(parts.hello.minor) {
            let _ = parts.outgoing.send(present);
        }
        let known = self.known_mut(machine)?;
        known.standing = Standing::Up;
        if in_view {
            self.merge_inbox();
            return Some(parts);
        }
        if machine.is_none() {
            let _ = parts.outgoing.send(ToDaemon::Rest);
            let _ = parts.outgoing.send(ToDaemon::WatchOverview);
        }
        let _ = parts
            .outgoing
            .send(ToDaemon::ShowSidebar { shown: sidebar });
        if !focused {
            let _ = parts
                .outgoing
                .send(ToDaemon::Input(InputEvent::Focus(false)));
        }
        known.parts = Some(parts);
        self.merge_inbox();
        None
    }

    /// The connection to a machine is gone, or none came. What the client
    /// knows of the machine stays, as it was then.
    pub fn lost(&mut self, machine: &Option<String>, trouble: Trouble) -> Effect {
        let Some(known) = self.known_mut(machine) else {
            return Effect::default();
        };
        let since = match known.standing {
            Standing::Down { since, .. } => since,
            Standing::Connecting | Standing::Up => now_ms(),
        };
        known.standing = Standing::Down { trouble, since };
        known.parts = None;
        self.merge_inbox();
        // `twyx attach` asked for something there.
        if self
            .wanted
            .take_if(|(wanted, _)| Some(&*wanted) == machine.as_ref())
            .is_some()
        {
            return self.at(machine.clone(), Effect::default());
        }
        Effect::default()
    }

    /// Whether `twyx attach` waits for a workspace on another machine.
    pub fn waits(&self) -> bool {
        self.wanted.is_some()
    }

    /// Takes a message of a machine that is not in view.
    pub fn hear(&mut self, machine: &Option<String>, message: FromDaemon) -> Effect {
        match message {
            FromDaemon::Overview(overview) => {
                let wanted = self
                    .wanted
                    .take_if(|(wanted, _)| Some(&*wanted) == machine.as_ref())
                    .map(|(_, name)| crate::find::target(&overview, &name));
                if let Some(known) = self.known_mut(machine) {
                    known.overview = Some(overview);
                }
                match wanted {
                    Some(Ok(target)) => return self.show_target(machine.clone(), target),
                    Some(Err(why)) => {
                        self.message = Some(self.titled(machine, &format!("{why:#}")));
                    }
                    None => {}
                }
            }
            FromDaemon::Inbox(items) => self.take_inbox(machine, items),
            FromDaemon::Bells { panes } => {
                if let Some(known) = self.known_mut(machine) {
                    known.bells = panes.into_iter().collect();
                }
            }
            FromDaemon::Refused { reason } => self.message = Some(self.titled(machine, &reason)),
            _ => {}
        }
        Effect::default()
    }

    /// A text with the machine it is about before it, when that is not the
    /// client's own.
    pub fn titled(&self, machine: &Option<String>, text: &str) -> String {
        match machine {
            Some(machine) => format!("{machine}: {text}"),
            None => text.to_owned(),
        }
    }

    pub(crate) fn take_inbox(&mut self, machine: &Option<String>, items: Vec<InboxItem>) {
        if let Some(known) = self.known_mut(machine) {
            known.inbox = items;
        }
        self.merge_inbox();
    }

    /// The items of every machine, newest first.
    fn merge_inbox(&mut self) {
        let mut inbox = Vec::new();
        let several = !self.others.is_empty();
        for known in self.every() {
            inbox.extend(known.inbox.iter().cloned().map(|mut item| {
                item.machine = known.name();
                item.offline = several && known.is_down();
                if item.offline {
                    item.mark = None;
                }
                item
            }));
        }
        inbox.sort_by_key(|item| std::cmp::Reverse(item.created_ms));
        self.inbox = inbox;
    }

    /// The machines not in view, for the palette and the marks of every
    /// pane.
    pub fn listed(&self) -> Vec<Listed<'_>> {
        self.every()
            .filter(|known| known.name() != self.view)
            .filter_map(|known| {
                Some(Listed {
                    machine: known.machine.as_ref().map(|machine| machine.name.as_str()),
                    overview: known.overview.as_ref()?,
                    offline: known.is_down(),
                })
            })
            .collect()
    }

    /// Whether a machine is out of reach, so its row says since when.
    pub fn ages(&self) -> bool {
        self.others.iter().any(Known::is_down)
    }

    /// What the status bar says while the machine in view is not there.
    pub fn away(&self) -> Option<String> {
        let machine = self.view.as_ref()?;
        let known = self.known(&self.view)?;
        match &known.standing {
            Standing::Up => None,
            standing => Some(format!(
                "{machine}: {}; what shows here is old",
                standing.word()
            )),
        }
    }

    /// Does `effect` on a machine, which comes into view first. For one that
    /// is not there it says why, and offers what helps.
    pub(crate) fn at(&mut self, machine: Option<String>, effect: Effect) -> Effect {
        let Some(known) = self.known(&machine) else {
            return effect;
        };
        let asks = |title: String, lines: Vec<String>, key: &str, purpose: Purpose| Effect {
            dialog: Some(Dialog::Confirm {
                title,
                lines,
                keys: vec![('y', key.to_owned())],
                purpose,
            }),
            ..Effect::default()
        };
        match (&known.standing, &known.machine) {
            (Standing::Down { trouble, .. }, Some(machine)) => match trouble {
                Trouble::Offline(why) | Trouble::SignIn(why) => asks(
                    format!("reconnect {}", machine.name),
                    vec![
                        why.clone(),
                        format!(
                            "Opens a pane here that runs ssh {}. Sign in there if it asks.",
                            machine.host
                        ),
                    ],
                    "reconnect",
                    Purpose::Reconnect {
                        machine: machine.name.clone(),
                    },
                ),
                Trouble::Missing | Trouble::TooOld => asks(
                    format!("install twyx on {}", machine.name),
                    vec![
                        trouble.reason(),
                        format!("Runs this on {}, in a pane here:", machine.host),
                        machines::install_command(),
                    ],
                    "install",
                    Purpose::InstallOn {
                        machine: machine.name.clone(),
                    },
                ),
                Trouble::TooNew => {
                    let text = self.titled(&known.name(), &trouble.reason());
                    self.message = Some(text);
                    Effect::default()
                }
            },
            (Standing::Down { .. }, None) if self.view.is_some() => {
                self.message = Some(format!("{THIS} has no daemon now; twyx starts one"));
                Effect::default()
            }
            (Standing::Connecting, Some(machine)) => {
                self.message = Some(format!("connecting to {}", machine.name));
                Effect::default()
            }
            _ if machine == self.view => effect,
            _ => Effect {
                view: Some(machine),
                ..effect
            },
        }
    }

    /// Brings the machine the client runs on into view.
    pub fn go_home(&mut self) -> Effect {
        self.at(None, Effect::default())
    }

    pub(crate) fn show_target(&mut self, machine: Option<String>, target: Target) -> Effect {
        let request = match target {
            Target::Workspace(workspace) => Some(ToDaemon::SwitchWorkspace { workspace }),
            Target::Open(path) => Some(ToDaemon::Open { path, switch: true }),
            Target::Pane(leaf) => Some(ToDaemon::FocusLeaf { leaf }),
            Target::Machine => None,
        };
        self.at(
            machine,
            Effect {
                requests: request.into_iter().collect(),
                ..Effect::default()
            },
        )
    }

    /// Sends a request that needs no look at its machine: to the
    /// connection at rest, or back to the client for the one in view.
    pub fn aside(&mut self, machine: &Option<String>, request: ToDaemon) -> Effect {
        if *machine == self.view {
            return Effect {
                requests: vec![request],
                ..Effect::default()
            };
        }
        match self.known(machine).and_then(|known| known.parts.as_ref()) {
            Some(parts) => {
                let _ = parts.outgoing.send(request);
            }
            None => self.message = Some(self.titled(machine, "offline")),
        }
        Effect::default()
    }

    /// The pane on this machine where the user signs in on `machine`, or
    /// that installs twyx there.
    pub(crate) fn ssh_pane(
        &mut self,
        machine: &str,
        argv: impl Fn(&std::path::Path, &str) -> Vec<String>,
    ) -> Effect {
        let host = self
            .known(&Some(machine.to_owned()))
            .and_then(|known| known.machine.as_ref())
            .map(|machine| machine.host.clone());
        let (Some(host), Ok(paths)) = (host, twyx_core::paths::Paths::discover()) else {
            return Effect::default();
        };
        self.at(
            None,
            Effect {
                requests: vec![ToDaemon::NewPane {
                    launch: Launch::Command(argv(&paths.runtime, &host)),
                    cwd: String::new(),
                    place: Place::NewTab,
                    history: false,
                }],
                ..Effect::default()
            },
        )
    }

    /// Puts `machine` in view. `now` is the connection in view, which rests
    /// from here on, and `shown` the workspace on it. Returns the
    /// connection to go on with and, when the view changed, the workspace
    /// the client showed there last, for [`ToDaemon::Attend`].
    pub fn turn(
        &mut self,
        machine: Option<String>,
        shown: Option<u64>,
        now: Parts,
    ) -> (Parts, Option<Option<u64>>) {
        if machine == self.view {
            return (now, None);
        }
        if now.hello.minor < MACHINES_MINOR {
            self.message = Some(format!(
                "the daemon of {} is too old to leave its view; twyx daemon stop, then start twyx again",
                self.view.as_deref().unwrap_or(THIS)
            ));
            return (now, None);
        }
        let Some(next) = self
            .known_mut(&machine)
            .and_then(|known| known.parts.take())
        else {
            self.message = Some(self.titled(&machine, "offline"));
            return (now, None);
        };
        let left = self.view.clone();
        let (overview, bells) = (self.overview.take(), std::mem::take(&mut self.bells));
        // It is gone when the config no longer has it.
        if let Some(known) = self.known_mut(&left) {
            known.overview = overview;
            known.bells = bells;
            known.shown = shown;
            if known.standing == Standing::Up {
                let _ = now.outgoing.send(ToDaemon::Rest);
                known.parts = Some(now);
            }
        }
        self.view = machine;
        let mut at = None;
        if let Some(known) = self
            .others
            .iter_mut()
            .chain(std::iter::once(&mut self.home))
            .find(|known| known.name() == self.view)
        {
            self.overview = known.overview.take();
            self.bells = std::mem::take(&mut known.bells);
            at = known.shown;
        }
        self.forget_asked();
        (next, Some(at))
    }

    /// Tells the machines not in view whether the sidebar shows, so that
    /// they keep their Git states current, and remembers it for one that
    /// connects later.
    pub fn sidebar_shows(&mut self, shown: bool) {
        self.sidebar_shown = shown;
        self.tell_others(&ToDaemon::ShowSidebar { shown });
    }

    /// Tells the machines not in view whether the client has the focus, so
    /// that each knows which client to notify.
    pub fn focus_is(&mut self, focused: bool) {
        self.focused = focused;
        self.tell_others(&ToDaemon::Input(InputEvent::Focus(focused)));
    }

    /// The user gave the client input: every daemon hears of it, at most
    /// once in a while, so that none takes the user for gone. Gives what to
    /// send the machine in view, whose daemon speaks `minor`.
    pub fn touched(&mut self, minor: u16) -> Option<ToDaemon> {
        let now = Instant::now();
        self.touched = Some(now);
        if self
            .touch_told
            .is_some_and(|told| now.duration_since(told) < PRESENT_GAP)
        {
            return None;
        }
        self.touch_told = Some(now);
        for parts in self.every().filter_map(|known| known.parts.as_ref()) {
            if let Some(present) = self.present(parts.hello.minor) {
                let _ = parts.outgoing.send(present);
            }
        }
        self.present(minor)
    }

    /// Tells a daemon that speaks `minor` when the user last gave the
    /// client input.
    pub fn present(&self, minor: u16) -> Option<ToDaemon> {
        let ago = self.touched?.elapsed();
        (minor >= AWAY_MINOR).then(|| ToDaemon::Present {
            ago_ms: u64::try_from(ago.as_millis()).unwrap_or(u64::MAX),
        })
    }

    fn tell_others(&self, request: &ToDaemon) {
        for parts in self.every().filter_map(|known| known.parts.as_ref()) {
            let _ = parts.outgoing.send(request.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::sync::mpsc::{Receiver, channel};

    use super::*;
    use crate::client::{MAJOR, MINOR, ServerHello, WorkspaceSummary};
    use crate::sidebar::Kind;

    fn parts() -> (Parts, Receiver<ToDaemon>) {
        let (outgoing, sent) = channel();
        let (_, incoming) = channel();
        let hello = ServerHello {
            major: MAJOR,
            minor: MINOR,
            build: String::new(),
            pid: 0,
            client: 1,
            panes: Vec::new(),
            clients: 0,
            legacy: Vec::new(),
            sidebar: None,
        };
        let parts = Parts {
            incoming,
            outgoing,
            hello,
            unsent: Default::default(),
        };
        (parts, sent)
    }

    fn overview(name: &str) -> Overview {
        Overview {
            projects: Vec::new(),
            workspaces: vec![WorkspaceSummary {
                workspace: 1,
                name: name.to_owned(),
                directory: String::new(),
                project: None,
                worktree: None,
                tabs: 1,
                panes: Vec::new(),
                clients: 0,
            }],
        }
    }

    fn on(name: &str) -> Option<String> {
        Some(name.to_owned())
    }

    /// This machine in view and `workbox` beside it, both with a workspace
    /// 1.
    fn two() -> (Workspaces, Receiver<ToDaemon>) {
        let mut workspaces = Workspaces::new(false, None);
        workspaces.overview = Some(overview("here"));
        workspaces.machines(&[Machine {
            name: "workbox".to_owned(),
            host: "me@workbox".to_owned(),
        }]);
        let (rest, sent) = parts();
        assert!(workspaces.connected(&on("workbox"), rest).is_none());
        workspaces.hear(&on("workbox"), FromDaemon::Overview(overview("there")));
        workspaces.refresh(None, None, &Default::default());
        (workspaces, sent)
    }

    #[test]
    fn the_same_workspace_number_on_two_machines_goes_to_the_one_chosen() {
        let (mut workspaces, _there) = two();
        let rows: Vec<(&str, Option<&str>)> = workspaces
            .rows
            .iter()
            .map(|row| (row.label.as_str(), row.machine.as_deref()))
            .collect();
        assert_eq!(
            rows,
            [
                ("this machine", None),
                ("here", None),
                ("", None),
                ("workbox", Some("workbox")),
                ("there", Some("workbox")),
            ]
        );
        let request = vec![ToDaemon::SwitchWorkspace { workspace: 1 }];
        let here = workspaces.open(1);
        assert_eq!((here.view, &here.requests), (None, &request));
        let there = workspaces.open(4);
        assert_eq!(
            (there.view, &there.requests),
            (Some(on("workbox")), &request)
        );
    }

    #[test]
    fn a_turn_rests_the_connection_in_view_and_brings_out_the_other() {
        let (mut workspaces, _there) = two();
        let (now, here) = parts();
        let (now, turned) = workspaces.turn(on("workbox"), Some(7), now);
        assert_eq!(turned, Some(None));
        assert_eq!(here.try_iter().collect::<Vec<_>>(), [ToDaemon::Rest]);
        assert_eq!(workspaces.overview, Some(overview("there")));
        // Back again, to the workspace shown before.
        let (_, turned) = workspaces.turn(None, Some(1), now);
        assert_eq!(turned, Some(Some(7)));
        assert_eq!(workspaces.overview, Some(overview("here")));
    }

    #[test]
    fn a_lost_machine_keeps_its_rows_and_offers_to_reconnect() {
        let (mut workspaces, _there) = two();
        workspaces.lost(&on("workbox"), Trouble::Offline("no route".to_owned()));
        workspaces.refresh(None, None, &Default::default());
        assert_eq!(workspaces.rows[3].kind, Kind::Machine);
        assert!(workspaces.rows[3].word.starts_with("offline "));
        assert!(workspaces.rows[4].offline);
        let effect = workspaces.open(4);
        assert_eq!((effect.view, effect.requests), (None, Vec::new()));
        let Some(Dialog::Confirm { purpose, .. }) = effect.dialog else {
            panic!("no offer");
        };
        assert_eq!(
            purpose,
            Purpose::Reconnect {
                machine: "workbox".to_owned()
            }
        );
        workspaces.lost(&on("workbox"), Trouble::Missing);
        let Some(Dialog::Confirm { purpose, .. }) = workspaces.open(3).dialog else {
            panic!("no offer");
        };
        assert_eq!(
            purpose,
            Purpose::InstallOn {
                machine: "workbox".to_owned()
            }
        );
    }
}
