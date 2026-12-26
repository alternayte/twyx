//! The daemon: workspaces with their tabs and layouts, their panes, the
//! clients attached to them, and one size lease per tab.
//!
//! Threads: each client and each holder gets a reader thread and a writer
//! thread, and each Git job its own thread. This thread owns the state and
//! forwards frames without reading them.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, BufWriter};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;

use anyhow::{Context, Result, bail};

use twyx_core::layout::{Axis, Cells, Content, Layout, Leaf, LeafId};
use twyx_core::pane::PaneId;
use twyx_core::paths::Paths;
use twyx_protocol::client::{
    ClientHello, FromDaemon, Launch, LegacyHolder, MAJOR, MINOR, PaneInfo, PaneState, ServerHello,
    ToDaemon,
};
use twyx_protocol::holder::{ClientAct, CopyAction, ExitState, FromHolder, ToHolder};
use twyx_protocol::input::{InputEvent, KeyKind};
use twyx_protocol::wire;

use crate::agents::Terminal;
use crate::holders::HolderLink;
use crate::peer;
use crate::store::{Saved, SavedPane, SavedTab, SavedWorkspace, Store};
use crate::workspaces::Workspace;
use crate::worktrees::{self, Plans, Project, Removal, Waiting, Worktree};

static CLIENTS: AtomicU64 = AtomicU64::new(1);

/// The tab area a tab gets before any interactive client has sized it.
const DEFAULT_AREA: (u16, u16) = (80, 24);

pub(crate) enum Event {
    ClientHello {
        client: u64,
        hello: ClientHello,
        out: Sender<FromDaemon>,
        /// The client's writer, for a client that has its own.
        watch: Option<crate::outgoing::Watch>,
    },
    /// A client fell behind and dropped these panes' frames; it needs each
    /// whole again.
    Resync {
        client: u64,
        panes: Vec<PaneId>,
    },
    ClientMessage {
        client: u64,
        message: ToDaemon,
    },
    ClientGone {
        client: u64,
    },
    /// The process behind a client, and its parents.
    ClientOrigin {
        client: u64,
        lineage: Vec<u32>,
    },
    Holder {
        pane: PaneId,
        message: FromHolder,
    },
    HolderGone {
        pane: PaneId,
    },
    /// A holder asked again after it did not answer at start-up.
    Adopted {
        pane: PaneId,
        socket: PathBuf,
        adoption: crate::holders::Adoption,
    },
    Git(Box<worktrees::Done>),
    /// The user's notification command failed, and why.
    AwayFailed(String),
    Tick,
}

#[derive(Debug)]
pub(crate) struct Pane {
    pub link: Option<HolderLink>,
    pub cols: u16,
    pub rows: u16,
    pub state: PaneState,
    /// The last complete screen, for a client that attaches after the exit.
    pub screen: Option<Vec<u8>>,
    pub launch: Launch,
    /// The directory the pane started in.
    pub cwd: String,
    /// The directory the pane's shell was last seen in, which a shell that
    /// comes back after a reboot starts in.
    pub last_cwd: Option<String>,
    /// The title of its agent session, or what twyx itself runs in it. A
    /// title a shell or another program sets is not kept.
    pub title: String,
    /// What the clients call it, as `name_panes` last made it.
    pub name: String,
    /// Whether the pane keeps a history on disk.
    pub history: bool,
    pub workspace: u64,
    /// The worktree the pane started in; it never changes.
    pub spawn_worktree: Option<u64>,
    /// Variables the pane's command gets over the daemon's own.
    pub env: Vec<(String, String)>,
    pub agent: crate::agents::PaneAgent,
}

#[derive(Debug)]
pub(crate) struct Tab {
    pub workspace: u64,
    pub name: String,
    pub layout: Layout,
    pub lease: Option<u64>,
    /// The tab area the pane sizes follow.
    pub area: (u16, u16),
    /// The last focus any client set, for a client that arrives later.
    pub focus: Option<LeafId>,
}

#[derive(Debug)]
pub(crate) struct Client {
    pub out: Sender<FromDaemon>,
    /// The client's writer, which tells whether the client stopped reading.
    pub watch: Option<crate::outgoing::Watch>,
    pub cols: u16,
    pub rows: u16,
    pub interactive: bool,
    /// Whether the client shows another machine now, and wants only the
    /// overview, the inbox and notifications of this one.
    pub resting: bool,
    pub workspace: u64,
    pub tab: Option<u64>,
    /// This client's focus in each tab it has shown.
    pub focus: BTreeMap<u64, LeafId>,
    /// When the client last sent input, on the daemon's use counter.
    pub used: u64,
    /// When the user last gave the client input, in a pane or not.
    pub active: Option<std::time::Instant>,
    /// Whether the client shows one pane of a tab at a time, over the whole
    /// of its area.
    pub one_pane: bool,
    /// The leaf that has that area now, and its tab.
    pub sized: Option<(u64, LeafId)>,
    /// Whether the client gets every change to the overview.
    pub watching: bool,
    /// Whether the client shows its sidebar, and so every worktree.
    pub sidebar: bool,
    /// Whether the client's window has focus, as its last focus report
    /// said; a client that never reports one counts as focused.
    pub focused: bool,
    /// The panes in view when the inbox last looked.
    pub seen: std::collections::BTreeSet<PaneId>,
    /// The paper and ink the client shows panes on.
    pub colours: Option<twyx_protocol::holder::PaneColours>,
    /// The pane this client opened copy mode in, until it closes it.
    pub copying: Option<PaneId>,
    /// The client protocol minor the client speaks.
    pub minor: u16,
    /// When the client last rang the outer terminal's bell for a pane.
    pub rang: Option<std::time::Instant>,
    /// The client's process and its parents, once a message needed them.
    pub lineage: Vec<u32>,
    /// The pane the client says it runs in.
    pub runs_in: Option<PaneId>,
}

impl Client {
    /// Whether a user is at the client, at this machine or at another.
    pub(crate) fn attended(&self) -> bool {
        self.interactive || self.resting
    }
}

#[derive(Debug)]
pub struct Daemon {
    pub(crate) paths: Paths,
    pub(crate) build: String,
    pub(crate) holder_binary: PathBuf,
    pub(crate) events: Sender<Event>,
    pub(crate) panes: BTreeMap<PaneId, Pane>,
    /// Panes whose leaf is closed, kept until their holder reports the exit,
    /// with when they were closed.
    pub(crate) closing: BTreeMap<PaneId, (HolderLink, std::time::Instant)>,
    pub(crate) clients: BTreeMap<u64, Client>,
    /// Every workspace's tabs, each workspace's in order.
    pub(crate) tabs: Vec<(u64, Tab)>,
    pub(crate) workspaces: BTreeMap<u64, Workspace>,
    /// The workspace at `$HOME`.
    pub(crate) default_workspace: u64,
    /// The workspace a new client shows: the last one a client switched to.
    pub(crate) active_workspace: u64,
    /// Whether the user last opened or closed the TUI's sidebar; `None`
    /// until they first do.
    pub(crate) sidebar: Option<bool>,
    pub(crate) projects: BTreeMap<u64, Project>,
    pub(crate) worktrees: BTreeMap<u64, Worktree>,
    pub(crate) plans: Plans,
    pub(crate) next_plan: u64,
    pub(crate) removals: Vec<Removal>,
    /// Overviews commands wait for.
    pub(crate) waiting: Vec<Waiting>,
    /// Counts input, to find the client that last sent some.
    pub(crate) uses: u64,
    /// The overview watchers last got.
    pub(crate) overview: Option<twyx_protocol::client::Overview>,
    pub(crate) next_leaf: u64,
    pub(crate) store: Store,
    /// Holders of a protocol major this daemon cannot adopt.
    pub(crate) legacy: Vec<LegacyHolder>,
    /// The last good config.
    pub(crate) config: twyx_core::config::Config,
    /// The last good agent kinds.
    pub(crate) agents: twyx_core::agent::AgentKinds,
    /// Messages for clients, sent once the event that made them is written,
    /// so no client sees a change a crash could still lose.
    pub(crate) outbox: RefCell<Vec<(Sender<FromDaemon>, FromDaemon)>>,
    /// The inbox items not dismissed, by id.
    pub(crate) inbox: BTreeMap<u64, crate::inbox::Item>,
    /// Whether watching clients have yet to get the inbox's last change.
    pub(crate) inbox_changed: bool,
    /// When each pane last notified, and when any did, for the rate limits.
    pub(crate) notified: BTreeMap<PaneId, std::time::Instant>,
    pub(crate) last_notice: Option<std::time::Instant>,
    /// Tasks whose agent waits for a setup pane, by that pane.
    pub(crate) tasks: BTreeMap<PaneId, crate::tasks::Waiting>,
    /// One worktree add at a time per project.
    pub(crate) add_locks: BTreeMap<u64, std::sync::Arc<std::sync::Mutex<()>>>,
    /// Each worktree's review jobs, run one at a time in the order sent.
    pub(crate) review_queues: BTreeMap<u64, Sender<crate::review::Job>>,
    /// The agents that review a worktree, by pane.
    pub(crate) reviewers: BTreeMap<PaneId, crate::reviewers::Reviewer>,
    /// Pastes a holder has yet to answer, by id.
    pub(crate) injections: BTreeMap<u64, crate::inject::Pending>,
    pub(crate) next_injection: u64,
    /// Check runs without a result yet, by pane.
    pub(crate) check_runs: BTreeMap<PaneId, crate::checks::Running>,
    /// Checks whose source key is being taken before their pane starts.
    pub(crate) checks_starting: std::collections::BTreeSet<(u64, String)>,
    /// Commit, push and pull request steps running in panes.
    pub(crate) ships: BTreeMap<PaneId, crate::ship::Ship>,
    /// Every loop, by id.
    pub(crate) loops: BTreeMap<u64, crate::loops::Loop>,
    pub(crate) landings: crate::landing::Landings,
    /// Holders that did not answer at start-up.
    pub(crate) busy: crate::adoption::Busy,
    /// Ticks since the daemon started.
    pub(crate) ticks: u64,
    /// Files to open in a Neovim that is still starting, by its pane.
    pub(crate) pending_edits: BTreeMap<PaneId, crate::files::PendingEdit>,
    /// When each leaf last had its lost shell started again.
    pub(crate) revived: crate::revive::Revived,
    /// Shells whose holder vanished, and when each starts again.
    pub(crate) revive_due: BTreeMap<PaneId, std::time::Instant>,
    /// Agent panes that resume by themselves, and resumed agents whose
    /// shell takes their place when they end.
    pub(crate) resumes: crate::resume::Resumes,
    /// Pane reads and waits, and the last lines of ended panes.
    pub(crate) reads: crate::reads::Reads,
    /// The panes last told they have focus.
    pub(crate) focused: std::collections::BTreeSet<PaneId>,
    /// Whether the input just handled changed what is written or shown
    /// beyond the pane: the lease, or an agent session.
    pub(crate) input_changed: bool,
    /// Panes without an agent session that rang their bell or notified
    /// while not in view in a focused client, until they come into view.
    pub(crate) bells: std::collections::BTreeSet<PaneId>,
    /// The marked panes clients last got.
    pub(crate) bells_told: Vec<u64>,
    /// Why the user's notification command last failed, until the user is
    /// back.
    pub(crate) away_error: Option<String>,
}

/// Starts the daemon and serves it until the socket closes. A daemon that
/// finds another one running leaves quietly.
pub fn run(paths: Paths) -> Result<()> {
    paths.prepare_runtime()?;
    // The lock is held until the daemon ends; nothing touches the socket,
    // the database or a holder without it.
    let Some(_lock) = lock(&paths.daemon_lock())? else {
        eprintln!("twyx daemon: another daemon is running");
        return Ok(());
    };
    crate::logs::to_daemon_log(&paths);
    eprintln!(
        "twyx daemon: started, pid {}, build {}",
        std::process::id(),
        twyx_protocol::BUILD_ID
    );
    let listener = bind(&paths.socket())?;
    let holder_binary = std::env::current_exe().context("find the twyx binary")?;
    let build = twyx_protocol::BUILD_ID.to_owned();
    let (events, inbound) = mpsc::channel();
    let store = Store::open(&paths.database())?;
    let home = std::env::var("HOME").unwrap_or_else(|_| "/".to_owned());
    let saved = store.load(&home)?;
    let config_file = paths.config.join("config.toml");
    let agents_dir = paths.config.join("agents");

    let mut daemon = Daemon {
        paths,
        build,
        holder_binary,
        events: events.clone(),
        panes: BTreeMap::new(),
        closing: BTreeMap::new(),
        clients: BTreeMap::new(),
        tabs: Vec::new(),
        workspaces: BTreeMap::new(),
        default_workspace: saved.default_workspace,
        active_workspace: saved.active_workspace,
        sidebar: saved.sidebar,
        projects: BTreeMap::new(),
        worktrees: BTreeMap::new(),
        plans: Plans::new(),
        next_plan: 0,
        removals: Vec::new(),
        waiting: Vec::new(),
        uses: 0,
        overview: None,
        next_leaf: saved.next_leaf,
        store,
        outbox: RefCell::new(Vec::new()),
        inbox: BTreeMap::new(),
        inbox_changed: false,
        notified: BTreeMap::new(),
        last_notice: None,
        tasks: BTreeMap::new(),
        review_queues: BTreeMap::new(),
        reviewers: BTreeMap::new(),
        injections: BTreeMap::new(),
        next_injection: 0,
        check_runs: BTreeMap::new(),
        add_locks: BTreeMap::new(),
        checks_starting: std::collections::BTreeSet::new(),
        ships: BTreeMap::new(),
        loops: BTreeMap::new(),
        landings: crate::landing::Landings::default(),
        busy: crate::adoption::Busy::default(),
        ticks: 0,
        pending_edits: BTreeMap::new(),
        revived: BTreeMap::new(),
        revive_due: BTreeMap::new(),
        resumes: crate::resume::Resumes::default(),
        reads: crate::reads::Reads::default(),
        focused: std::collections::BTreeSet::new(),
        input_changed: false,
        bells: std::collections::BTreeSet::new(),
        bells_told: Vec::new(),
        away_error: None,
        legacy: Vec::new(),
        config: twyx_core::config::load(&config_file).unwrap_or_else(|error| {
            eprintln!("twyx daemon: {error}");
            twyx_core::config::Config::default()
        }),
        agents: twyx_core::agent::AgentKinds::load(&agents_dir).unwrap_or_else(|error| {
            eprintln!("twyx daemon: {error}");
            twyx_core::agent::AgentKinds::built_in()
        }),
    };
    let agents = daemon.restore(saved);
    match daemon.store.shells_after() {
        Ok(panes) => daemon.resumes.shell_after = panes,
        Err(error) => eprintln!("twyx daemon: {error:#}"),
    }
    daemon.restore_reviewers();
    daemon.adopt();
    daemon.restore_agents(agents);
    daemon.restore_checks();
    daemon.sweep_history();
    match daemon.store.inbox() {
        Ok(items) => {
            daemon.inbox = items
                .into_iter()
                .map(|item| (item.id, item.into()))
                .collect();
        }
        Err(error) => eprintln!("twyx daemon: {error:#}"),
    }
    daemon.assign_ports();
    daemon.restore_landings();
    daemon.restore_loops();
    daemon.resume_reviews();
    daemon.reconcile();
    daemon.revive_shells();
    daemon.name_panes();
    daemon.save();
    spawn_ticker(events.clone())?;
    spawn_acceptor(listener, events)?;
    daemon.serve(&inbound)
}

fn spawn_ticker(events: Sender<Event>) -> Result<()> {
    thread::Builder::new()
        .name("twyx-daemon-tick".to_owned())
        .spawn(move || {
            while events.send(Event::Tick).is_ok() {
                thread::sleep(twyx_core::tuning::GIT_POLL);
            }
        })
        .context("start the daemon ticker")?;
    Ok(())
}

/// Takes the lock only one daemon may hold, and writes this daemon's pid
/// in it. `None` when another daemon holds it.
fn lock(path: &Path) -> Result<Option<std::fs::File>> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .open(path)
        .with_context(|| format!("open {}", path.display()))?;
    // `twyx daemon stop` takes the lock for a moment to see that the last
    // daemon let it go; a daemon starting just then tries again.
    let mut tries = 0;
    loop {
        match rustix::fs::flock(&file, rustix::fs::FlockOperation::NonBlockingLockExclusive) {
            Ok(()) => break,
            Err(rustix::io::Errno::WOULDBLOCK) if tries < 10 => {
                tries += 1;
                thread::sleep(std::time::Duration::from_millis(10));
            }
            Err(rustix::io::Errno::WOULDBLOCK) => return Ok(None),
            Err(error) => return Err(error).with_context(|| format!("lock {}", path.display())),
        }
    }
    let _ = file
        .set_len(0)
        .and_then(|()| writeln!(file, "{}", std::process::id()));
    Ok(Some(file))
}

fn bind(path: &Path) -> Result<UnixListener> {
    if path.exists() {
        // A live daemon keeps its socket; a dead one leaves a file behind.
        if UnixStream::connect(path).is_ok() {
            bail!("a daemon is already listening on {}", path.display());
        }
        std::fs::remove_file(path)
            .with_context(|| format!("remove the stale socket {}", path.display()))?;
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).with_context(|| format!("create {}", parent.display()))?;
    }
    UnixListener::bind(path).with_context(|| format!("bind {}", path.display()))
}

impl Daemon {
    /// A changed config or agent rule file applies from the next pane; a bad
    /// one keeps the last good.
    pub(crate) fn reload_config(&mut self) {
        if let Ok(config) = twyx_core::config::load(&self.paths.config.join("config.toml")) {
            self.config = config;
        }
        if let Ok(agents) = twyx_core::agent::AgentKinds::load(&self.paths.config.join("agents")) {
            self.agents = agents;
        }
    }

    /// Brings back the tabs, layouts and panes the last daemon wrote. A pane
    /// that was running shows as lost until its holder is adopted.
    /// Returns the agent sessions to bring back once holders are adopted.
    fn restore(&mut self, saved: Saved) -> Vec<(PaneId, crate::store::SavedAgent)> {
        let mut agents = Vec::new();
        self.restore_projects(saved.projects, saved.worktrees);
        for workspace in saved.workspaces {
            self.workspaces.insert(
                workspace.id,
                Workspace {
                    directory: workspace.directory,
                    name: workspace.name,
                    project: workspace.project,
                    worktree: workspace
                        .worktree
                        .filter(|worktree| self.worktrees.contains_key(worktree)),
                    active_tab: workspace.active_tab,
                },
            );
        }
        for tab in saved.tabs {
            self.tabs.push((
                tab.id,
                Tab {
                    workspace: tab.workspace,
                    name: tab.name,
                    layout: tab.layout,
                    lease: None,
                    area: DEFAULT_AREA,
                    focus: tab.focus,
                },
            ));
        }
        for mut pane in saved.panes {
            if let Some(agent) = pane.agent.take() {
                agents.push((pane.id, agent));
            }
            // Until a holder is adopted, the pane shows its history.
            let screen = history_screen(&self.paths.pane_history(pane.id), pane.cols, pane.rows);
            self.panes.insert(
                pane.id,
                Pane {
                    agent: crate::agents::PaneAgent::default(),
                    link: None,
                    cols: pane.cols,
                    rows: pane.rows,
                    state: match pane.state {
                        PaneState::Running => PaneState::Lost,
                        state => state,
                    },
                    screen,
                    launch: pane.launch,
                    cwd: pane.cwd,
                    last_cwd: pane.last_cwd,
                    title: pane.title,
                    name: String::new(),
                    history: pane.history,
                    workspace: pane.workspace,
                    spawn_worktree: pane.spawn_worktree,
                    env: pane.env,
                },
            );
        }
        agents
    }

    /// Makes the layouts and the panes agree: a leaf without a pane goes, a
    /// live pane without a leaf goes into the "Recovered" tab, and an ended
    /// one without a leaf is forgotten.
    pub(crate) fn reconcile(&mut self) {
        for (_, tab) in &mut self.tabs {
            for leaf in tab.layout.leaves() {
                let known = match &leaf.content {
                    Content::Pane(pane) => self.panes.contains_key(pane),
                    Content::Review(worktree) => self.worktrees.contains_key(worktree),
                    // A missing file shows as an error in the document.
                    Content::Document(_) => true,
                };
                if !known {
                    tab.layout.remove(leaf.id);
                }
            }
        }
        let shown: Vec<PaneId> = self
            .tabs
            .iter()
            .flat_map(|(_, tab)| tab.layout.panes())
            .collect();
        let unshown: Vec<PaneId> = self
            .panes
            .keys()
            .filter(|pane| !shown.contains(pane))
            .copied()
            .collect();
        let mut recovered = Vec::new();
        for pane in unshown {
            if self
                .panes
                .get(&pane)
                .is_some_and(|entry| entry.link.is_some())
            {
                recovered.push(pane);
            } else if self.busy.holders.contains_key(&pane) {
                // Its holder has not answered yet: the pane keeps its row
                // and is placed, or dropped, once the holder answers.
            } else {
                self.panes.remove(&pane);
            }
        }
        if !recovered.is_empty()
            && let Some(tab) = self.add_tab(self.default_workspace, "Recovered".to_owned())
        {
            for pane in recovered {
                let leaf = self.new_leaf(pane);
                if let Some(tab) = self.tab_mut(tab) {
                    let id = leaf.id;
                    match tab.focus {
                        Some(last) => tab.layout.stack(last, leaf),
                        None => tab.layout.split(None, leaf, Axis::Row),
                    }
                    tab.focus = Some(id);
                }
            }
        }
        self.tabs.retain(|(_, tab)| !tab.layout.is_empty());
        let workspaces: Vec<u64> = self.workspaces.keys().copied().collect();
        for workspace in workspaces {
            let tab = self.landing_tab(workspace);
            if let Some(entry) = self.workspaces.get_mut(&workspace) {
                entry.active_tab = tab;
            }
        }
    }

    /// Writes the workspace. A failed write keeps the daemon running; the
    /// next change writes again.
    pub(crate) fn save(&mut self) {
        let saved = Saved {
            default_workspace: self.default_workspace,
            active_workspace: self.active_workspace,
            sidebar: self.sidebar,
            projects: Vec::new(),
            worktrees: Vec::new(),
            workspaces: self
                .workspaces
                .iter()
                .map(|(id, workspace)| SavedWorkspace {
                    id: *id,
                    directory: workspace.directory.clone(),
                    name: workspace.name.clone(),
                    project: workspace.project,
                    worktree: workspace.worktree,
                    active_tab: workspace.active_tab,
                })
                .collect(),
            tabs: self
                .tabs
                .iter()
                .map(|(id, tab)| SavedTab {
                    id: *id,
                    workspace: tab.workspace,
                    name: tab.name.clone(),
                    layout: tab.layout.clone(),
                    focus: tab.focus,
                })
                .collect(),
            panes: self
                .panes
                .iter()
                .map(|(id, pane)| SavedPane {
                    id: *id,
                    workspace: pane.workspace,
                    cwd: pane.cwd.clone(),
                    last_cwd: pane.last_cwd.clone(),
                    spawn_worktree: pane.spawn_worktree,
                    env: pane.env.clone(),
                    launch: pane.launch.clone(),
                    state: pane.state.clone(),
                    title: pane.title.clone(),
                    cols: pane.cols,
                    rows: pane.rows,
                    history: pane.history,
                    agent: pane
                        .agent
                        .session
                        .as_ref()
                        .or(pane.agent.ended.as_ref())
                        .and_then(crate::agents::Session::to_saved),
                })
                .collect(),
            next_leaf: self.next_leaf,
        };
        if let Err(error) = self.store.save(&saved) {
            eprintln!("twyx daemon: {error:#}");
        }
    }

    /// Reserves the row, and so the id, of a new pane.
    pub(crate) fn reserve_pane(&self, pane: &Pane) -> Result<PaneId> {
        let row = SavedPane {
            id: PaneId::from_raw(0),
            workspace: pane.workspace,
            cwd: pane.cwd.clone(),
            last_cwd: None,
            spawn_worktree: pane.spawn_worktree,
            env: pane.env.clone(),
            launch: pane.launch.clone(),
            state: PaneState::Running,
            title: String::new(),
            cols: pane.cols,
            rows: pane.rows,
            history: pane.history,
            agent: None,
        };
        self.store.new_pane(&row, None)
    }

    fn serve(&mut self, inbound: &Receiver<Event>) -> Result<()> {
        while let Ok(event) = inbound.recv() {
            // Screens are not state; everything else is written after it lands.
            let screens = matches!(
                &event,
                Event::Holder {
                    message: FromHolder::Frame { .. }
                        | FromHolder::Snapshot { .. }
                        | FromHolder::Own { .. }
                        | FromHolder::OwnFrame { .. }
                        | FromHolder::OwnSnapshot { .. }
                        | FromHolder::OwnCopied { .. }
                        | FromHolder::Selected { .. }
                        | FromHolder::LineAt { .. }
                        | FromHolder::Read { .. },
                    ..
                } | Event::Tick
            );
            // Keys, pastes and the mouse reach a pane and change nothing
            // written, unless they move the lease or an agent session; each
            // keystroke is not worth a database write and an overview.
            let input = matches!(
                &event,
                Event::ClientMessage {
                    message: ToDaemon::Input(event) | ToDaemon::InputTo { event, .. },
                    ..
                } if !matches!(event, InputEvent::Focus(_))
            ) || matches!(
                &event,
                Event::ClientMessage {
                    message: ToDaemon::Scroll { .. }
                        | ToDaemon::Select { .. }
                        | ToDaemon::LineAt { .. }
                        | ToDaemon::ReadPane { .. }
                        | ToDaemon::WaitPane { .. },
                    ..
                }
            );
            match event {
                Event::ClientHello {
                    client,
                    hello,
                    out,
                    watch,
                } => self.client_hello(client, hello, out, watch),
                Event::Resync { client, panes } => self.resync(client, &panes),
                Event::ClientMessage { client, message } => {
                    if message == ToDaemon::Shutdown {
                        eprintln!("twyx daemon: stopped by client {client}");
                        return Ok(());
                    }
                    self.client_message(client, message);
                }
                Event::ClientGone { client } => self.client_gone(client),
                Event::ClientOrigin { client, lineage } => {
                    if let Some(entry) = self.clients.get_mut(&client) {
                        entry.lineage = lineage;
                    }
                }
                Event::Holder { pane, message } => self.holder_message(pane, message),
                Event::HolderGone { pane } => self.holder_gone(pane),
                Event::Adopted {
                    pane,
                    socket,
                    adoption,
                } => self.adopted_later(pane, socket, adoption),
                Event::Git(done) => self.git_done(*done),
                Event::AwayFailed(why) => self.away_failed(why),
                Event::Tick => {
                    self.tick();
                    self.check_deadlines();
                    self.retry_busy();
                    self.kill_overdue();
                    self.revive_due_shells();
                    self.resume_due_agents(false);
                    self.shells_due();
                    self.reads_due();
                    self.look_for_directories();
                    self.retry_edits();
                    self.ticks += 1;
                    if self.ticks.is_multiple_of(60) {
                        crate::logs::trim(&self.paths.daemon_log());
                    }
                }
            }
            let changed = std::mem::take(&mut self.input_changed);
            if !screens && (!input || changed) {
                self.name_panes();
                self.settle_one_pane();
                self.save();
                self.settle_inbox();
                self.settle_state_waits();
                self.settle_bells();
                self.send_overview();
            }
            if !screens && !input {
                self.send_pane_focus();
            }
            for (out, message) in self.outbox.take() {
                let _ = out.send(message);
            }
        }
        Ok(())
    }

    fn welcome(&self, id: u64) -> FromDaemon {
        FromDaemon::Welcome(ServerHello {
            major: MAJOR,
            minor: MINOR,
            build: self.build.clone(),
            pid: std::process::id(),
            client: id,
            panes: self.pane_infos(),
            clients: self
                .clients
                .iter()
                .filter(|(other, client)| **other != id && client.interactive)
                .count() as u32,
            legacy: self.legacy.clone(),
            sidebar: self.sidebar,
        })
    }

    fn client_hello(
        &mut self,
        id: u64,
        hello: ClientHello,
        out: Sender<FromDaemon>,
        watch: Option<crate::outgoing::Watch>,
    ) {
        self.post(&out, self.welcome(id));
        let workspace = self.active_workspace;
        self.uses += 1;
        self.clients.insert(
            id,
            Client {
                out: out.clone(),
                watch,
                cols: hello.cols,
                rows: hello.rows,
                interactive: hello.interactive,
                resting: false,
                workspace,
                tab: self.landing_tab(workspace),
                focus: BTreeMap::new(),
                used: self.uses,
                active: hello.interactive.then(std::time::Instant::now),
                one_pane: false,
                sized: None,
                watching: false,
                sidebar: false,
                focused: true,
                seen: std::collections::BTreeSet::new(),
                colours: None,
                copying: None,
                minor: hello.minor,
                rang: None,
                lineage: Vec::new(),
                runs_in: None,
            },
        );
        if hello.interactive {
            self.enter_view(id, hello.workspace);
        } else {
            self.post(&out, FromDaemon::Workspace(self.workspace_info(workspace)));
        }
    }

    /// Shows an interactive client a workspace with every screen: `wanted`
    /// while it is there, else the one a new client shows.
    fn enter_view(&mut self, id: u64, wanted: Option<u64>) {
        let workspace = wanted
            .filter(|workspace| self.workspaces.contains_key(workspace))
            .unwrap_or(self.active_workspace);
        // The workspace an interactive client shows is the one the next
        // client shows, as after a switch.
        self.active_workspace = workspace;
        let tab = self.landing_tab(workspace);
        let Some(client) = self.clients.get_mut(&id) else {
            return;
        };
        client.workspace = workspace;
        client.tab = tab;
        let out = client.out.clone();
        self.hello_bells(id);
        self.tell_away_error(id);
        // A tab whose leaseholder stopped reading follows the new client.
        if let Some(tab) = tab
            && self.tab(tab).is_some_and(|tab| match tab.lease {
                None => true,
                Some(lease) => self.stalled(lease),
            })
        {
            self.take_lease(tab, id);
        }
        self.post(&out, FromDaemon::Workspace(self.workspace_info(workspace)));
        self.send_focus(id);

        for (pane, entry) in &self.panes {
            if let Some(screen) = &entry.screen {
                self.post(
                    &out,
                    FromDaemon::Snapshot {
                        pane: pane.raw(),
                        seq: 0,
                        body: screen.clone(),
                    },
                );
            }
            if let Some(link) = &entry.link {
                link.send(ToHolder::Snapshot);
            }
        }
    }

    /// The user looks at this daemon's machine in the client.
    fn attend(&mut self, id: u64, cols: u16, rows: u16, workspace: Option<u64>) {
        self.uses += 1;
        let used = self.uses;
        let Some(client) = self.clients.get_mut(&id) else {
            return;
        };
        client.cols = cols;
        client.rows = rows;
        client.one_pane = false;
        client.interactive = true;
        client.resting = false;
        client.used = used;
        self.reply(id, self.welcome(id));
        self.enter_view(id, workspace);
    }

    /// The user looks at another machine in the client.
    fn rest(&mut self, id: u64) {
        let Some(client) = self.clients.get_mut(&id) else {
            return;
        };
        client.resting = true;
        let shown = std::mem::take(&mut client.interactive);
        let copying = client.copying.take();
        client.tab = None;
        if shown {
            self.view_left(id, copying);
        }
        self.hello_bells(id);
    }

    fn client_message(&mut self, id: u64, message: ToDaemon) {
        match message {
            ToDaemon::Hello(_) | ToDaemon::Shutdown => {}
            ToDaemon::Rest => self.rest(id),
            ToDaemon::Present { ago_ms } => {
                if let Some(client) = self.clients.get_mut(&id) {
                    client.touched(std::time::Duration::from_millis(ago_ms));
                }
                self.away_error = None;
            }
            ToDaemon::Attend {
                cols,
                rows,
                workspace,
            } => self.attend(id, cols, rows, workspace),
            ToDaemon::Notify {
                pane,
                agent,
                event,
                session,
            } => {
                if let Err(reason) = self.notify(PaneId::from_raw(pane), agent, event, session) {
                    self.refuse(id, reason);
                }
            }
            ToDaemon::ShowSidebar { shown } => {
                if let Some(client) = self.clients.get_mut(&id) {
                    client.sidebar = shown;
                }
                if shown {
                    let all: Vec<u64> = self.worktrees.keys().copied().collect();
                    for worktree in all {
                        self.request_status(worktree);
                    }
                }
            }
            ToDaemon::KeepSidebar { open } => self.sidebar = Some(open),
            ToDaemon::WatchOverview => {
                if let Some(client) = self.clients.get_mut(&id) {
                    client.watching = true;
                }
                self.reply(id, FromDaemon::Overview(self.overview_now()));
                self.reply(id, FromDaemon::Inbox(self.inbox_items()));
            }
            ToDaemon::Inbox => self.reply(id, FromDaemon::Inbox(self.inbox_items())),
            ToDaemon::MarkUnread { item } => self.set_read(item, false),
            ToDaemon::Dismiss { item } => self.dismiss(item),
            ToDaemon::Review { worktree } => self.review(id, worktree, None),
            ToDaemon::Files { workspace } => self.files(id, workspace),
            ToDaemon::FindInFiles { workspace, query } => self.find_in_files(id, workspace, query),
            ToDaemon::OpenInEditor { path, line } => self.open_in_editor(id, path, line),
            ToDaemon::OpenDocument { path, switch } => self.open_document(id, path, switch),
            ToDaemon::Document { leaf, since } => self.document(id, leaf, since),
            ToDaemon::Colours(colours) => self.set_client_colours(id, colours),
            ToDaemon::OpenReview { worktree } => self.open_review(id, worktree),
            ToDaemon::Notes { worktree } => self.notes(id, worktree),
            ToDaemon::AddNote {
                worktree,
                path,
                lines,
                body,
            } => self.add_note(id, worktree, path, lines, body),
            ToDaemon::StartReviewer {
                worktree,
                agent,
                line,
            } => self.start_reviewer(id, worktree, agent, line),
            ToDaemon::DecideNote { note, decision } => self.decide_note(id, note, &decision),
            ToDaemon::RunsIn { pane } => {
                if let Some(client) = self.clients.get_mut(&id) {
                    client.runs_in = Some(PaneId::from_raw(pane));
                }
            }
            ToDaemon::SendNotes { worktree, pane } => {
                self.send_notes(id, worktree, PaneId::from_raw(pane));
            }
            ToDaemon::Checks { worktree } => self.checks(id, worktree),
            ToDaemon::RunCheck { worktree, name } => self.run_check(id, worktree, name),
            ToDaemon::CancelCheck { worktree, name } => self.cancel_check(id, worktree, &name),
            ToDaemon::TrustChecks { worktree, hash } => self.trust_checks(id, worktree, hash),
            ToDaemon::ShowPane { pane } => self.show_pane(id, PaneId::from_raw(pane)),
            ToDaemon::Stage {
                worktree,
                path,
                hunks,
                unstage,
            } => self.review(
                id,
                worktree,
                Some(crate::review::Change::Stage {
                    path,
                    hunks,
                    unstage,
                }),
            ),
            ToDaemon::StageReviewed { worktree } => {
                self.review(id, worktree, Some(crate::review::Change::StageReviewed));
            }
            ToDaemon::Sync { token } => self.reply(id, FromDaemon::Synced { token }),
            ToDaemon::WorkspaceInfo { workspace } => {
                if self.workspaces.contains_key(&workspace) {
                    let info = self.workspace_info(workspace);
                    self.reply(id, FromDaemon::Workspace(info));
                } else {
                    self.refuse(id, format!("no workspace {workspace}"));
                }
            }
            ToDaemon::ShowTab { tab } => {
                let Some((workspace, leaf)) = self.tab(tab).map(|entry| {
                    (
                        entry.workspace,
                        entry
                            .focus
                            .or_else(|| entry.layout.leaves().first().map(|leaf| leaf.id)),
                    )
                }) else {
                    self.refuse(id, format!("no tab {tab}"));
                    return;
                };
                match leaf {
                    Some(leaf) => self.show_leaf(id, workspace, leaf),
                    None => self.refuse(id, format!("tab {tab} is empty")),
                }
            }
            ToDaemon::SendToPane { pane, input } => {
                let pane = PaneId::from_raw(pane);
                let Some(link) = self
                    .panes
                    .get(&pane)
                    .filter(|entry| entry.state == PaneState::Running)
                    .and_then(|entry| entry.link.as_ref())
                else {
                    self.refuse(id, format!("pane {pane} is not running"));
                    return;
                };
                // Not the user's own keys, so an integration's state stays,
                // and a pane the user scrolled back stays where it is.
                for event in input {
                    link.send(if link.scrolls() {
                        ToHolder::Scripted(event)
                    } else {
                        ToHolder::Input(event)
                    });
                }
            }
            ToDaemon::Commit { worktree, message } => self.commit(id, worktree, message),
            ToDaemon::Push { worktree } => self.push(id, worktree),
            ToDaemon::OpenPullRequest {
                worktree,
                title,
                body,
                fix,
            } => self.open_pull_request(id, worktree, title, body, fix),
            ToDaemon::Landing { worktree, read } => self.landing(id, worktree, read),
            ToDaemon::WatchPull { worktree, watch } => self.watch_pull(id, worktree, watch),
            ToDaemon::Land {
                worktree,
                head,
                pull,
            } => self.land(id, worktree, head, pull),
            ToDaemon::TaskItems { workspace } => self.task_items(id, workspace),
            ToDaemon::TaskItem {
                workspace,
                reference,
            } => self.task_item(id, workspace, reference),
            ToDaemon::PushBase { worktree } => self.push_base(id, worktree),
            ToDaemon::FixUntilReady { worktree, fix } => self.fix_until_ready(id, worktree, fix),
            ToDaemon::SendText { pane, text } => self.inject(
                id,
                PaneId::from_raw(pane),
                text,
                crate::inject::Purpose::Prompt,
            ),
            ToDaemon::MarkReviewed {
                worktree,
                path,
                hunks,
            } => {
                if !self.refuse_agent(id, "marking changes reviewed") {
                    self.review(id, worktree, Some(crate::review::Change::Mark(path, hunks)));
                }
            }
            ToDaemon::NewTask {
                workspace,
                name,
                start,
                agents,
                prompt,
                looping,
                item,
            } => {
                let project = self
                    .workspaces
                    .get(&workspace)
                    .and_then(|entry| entry.project)
                    .filter(|project| self.projects.get(project).is_some_and(|p| p.git));
                match project {
                    Some(project) => {
                        let request = crate::tasks::Request {
                            name,
                            start,
                            agents,
                            prompt,
                            looping,
                            item,
                        };
                        self.new_task(id, project, request);
                    }
                    None => self.refuse(id, "this workspace is not in a Git repository".to_owned()),
                }
            }
            ToDaemon::Resize { cols, rows } => self.resize(id, cols, rows, false),
            ToDaemon::OnePane { cols, rows } => self.resize(id, cols, rows, true),
            // The panes hear of it once the event is handled.
            ToDaemon::Input(InputEvent::Focus(focused)) => {
                if let Some(client) = self.clients.get_mut(&id) {
                    client.focused = focused;
                }
            }
            ToDaemon::Input(event) => self.input(id, None, event),
            ToDaemon::InputTo { pane, event } => {
                self.input(id, Some(PaneId::from_raw(pane)), event);
            }
            // Only a pane of the tab the client shows. The scroll moves this
            // client's view alone.
            ToDaemon::Scroll { pane, lines } => {
                let pane = PaneId::from_raw(pane);
                if self.shows(id, pane)
                    && let Some(entry) = self.panes.get(&pane)
                    && let Some(link) = &entry.link
                    && link.scrolls()
                {
                    link.send_from(id, ClientAct::Scroll { lines });
                }
            }
            // As a scroll: only a pane of the tab the client shows.
            ToDaemon::Select { pane, action } => {
                let pane = PaneId::from_raw(pane);
                if self.shows(id, pane)
                    && let Some(entry) = self.panes.get(&pane)
                    && let Some(link) = &entry.link
                    && link.selects()
                {
                    link.send(ToHolder::Select { client: id, action });
                }
            }
            // As a selection: only a pane of the tab the client shows.
            ToDaemon::LineAt { pane, col, row } => {
                let pane = PaneId::from_raw(pane);
                if self.shows(id, pane)
                    && let Some(entry) = self.panes.get(&pane)
                    && let Some(link) = &entry.link
                    && link.selects()
                {
                    link.send(ToHolder::LineAt {
                        client: id,
                        col,
                        row,
                    });
                }
            }
            ToDaemon::OpenPathFrom { pane, path, line } => {
                self.open_path_from(id, PaneId::from_raw(pane), &path, line);
            }
            ToDaemon::ReadPane {
                token,
                pane,
                lines,
                ansi,
            } => self.read_pane(id, token, PaneId::from_raw(pane), lines, ansi),
            ToDaemon::WaitPane {
                token,
                pane,
                pattern,
                lines,
                timeout_ms,
            } => self.wait_pane(
                id,
                token,
                PaneId::from_raw(pane),
                &pattern,
                lines,
                std::time::Duration::from_millis(timeout_ms),
            ),
            ToDaemon::WaitState {
                token,
                pane,
                state,
                timeout_ms,
            } => self.wait_state(
                id,
                token,
                PaneId::from_raw(pane),
                state,
                std::time::Duration::from_millis(timeout_ms),
            ),
            ToDaemon::TakeLease => {
                if let Some(tab) = self.client(id).and_then(|client| client.tab) {
                    self.take_lease(tab, id);
                }
            }
            ToDaemon::Snapshot { pane } => self.snapshot(id, PaneId::from_raw(pane)),
            ToDaemon::NewPane {
                launch,
                cwd,
                place,
                history,
            } => self.new_pane(id, launch, cwd, place, history),
            ToDaemon::NewPaneBeside {
                pane,
                launch,
                cwd,
                place,
                history,
            } => self.new_pane_beside(id, PaneId::from_raw(pane), launch, cwd, place, history),
            ToDaemon::PurgeHistory => {
                // Running holders write a new history from their next
                // checkpoint.
                let _ = std::fs::remove_dir_all(self.paths.history());
            }
            ToDaemon::KillPane { pane } => {
                if let Some(entry) = self.panes.get(&PaneId::from_raw(pane))
                    && let Some(link) = &entry.link
                {
                    link.send(ToHolder::Kill);
                }
            }
            ToDaemon::ClosePane => {
                if let Some((tab, leaf)) = self.client_focus(id) {
                    self.close_leaf(tab, leaf);
                }
            }
            ToDaemon::RunAgain { pane } => self.run_again(id, PaneId::from_raw(pane)),
            ToDaemon::Resume { panes } => {
                for pane in panes {
                    self.resume(id, PaneId::from_raw(pane));
                }
            }
            ToDaemon::Focus { side } => self.focus_side(id, side),
            ToDaemon::FocusLeaf { leaf } => self.focus_leaf(id, leaf),
            ToDaemon::ResizePane { side } => self.resize_pane(id, side),
            ToDaemon::SwapPane { side } => self.swap_pane(id, side),
            ToDaemon::ToggleZoom => self.edit_focused(id, |layout, leaf| layout.toggle_zoom(leaf)),
            ToDaemon::ToggleFloating => {
                self.edit_focused(id, |layout, leaf| layout.toggle_floating(leaf));
            }
            ToDaemon::MoveFloating { leaf, geometry } => {
                self.edit_leaf(leaf, |layout, _| layout.move_floating(leaf, geometry));
            }
            ToDaemon::DropLeaf { leaf, drop } => {
                self.edit_leaf(leaf, |layout, _| layout.drop_leaf(leaf, drop));
            }
            ToDaemon::DragRule { leaf, side, cells } => {
                self.edit_leaf(leaf, |layout, area| {
                    layout.drag_rule(leaf, side, cells, area)
                });
            }
            ToDaemon::SelectTab { tab } => self.select_tab(id, tab),
            ToDaemon::RenameTab { tab, name } => {
                if let Some(entry) = self.tab_mut(tab) {
                    entry.name = name;
                }
                self.broadcast_workspace();
            }
            ToDaemon::CloseTab { tab } => self.close_tab(tab),
            ToDaemon::CloseFocusedTab => {
                if let Some(tab) = self.client(id).and_then(|client| client.tab) {
                    self.close_tab(tab);
                }
            }
            ToDaemon::Copy(action) => {
                // Copy mode stays in the pane it opened in, wherever the
                // focus went since, so its keys and its Esc reach that pane.
                let copying = self.client(id).and_then(|client| client.copying);
                let pane = match copying {
                    Some(pane) if action != CopyAction::Enter => Some(pane),
                    _ => self.focused_pane(id),
                };
                let Some(pane) = pane else {
                    return;
                };
                if let Some(client) = self.clients.get_mut(&id) {
                    client.copying = match action {
                        CopyAction::Exit | CopyAction::Yank => None,
                        _ => Some(pane),
                    };
                }
                // Copy mode opened again elsewhere closes where it was.
                if let Some(left) = copying
                    && left != pane
                {
                    self.release_copy(id, left);
                }
                let Some(link) = self
                    .panes
                    .get(&pane)
                    .and_then(|entry| entry.link.as_ref())
                    .filter(|link| link.copies())
                else {
                    return;
                };
                // A holder from before an upgrade gets the nearest action it
                // reads; one it has no action for is not sent.
                match action.for_holder(link.minor()) {
                    Some(action) => link.send_from(id, ClientAct::Copy(action)),
                    None => self.refuse(
                        id,
                        "this pane started before twyx was upgraded; \
                         the copy key works in panes started since"
                            .to_owned(),
                    ),
                }
            }
            ToDaemon::KillLegacy => {
                for holder in std::mem::take(&mut self.legacy) {
                    if let Some(pid) = holder
                        .pid
                        .and_then(|pid| rustix::process::Pid::from_raw(pid as i32))
                    {
                        let _ = rustix::process::kill_process(pid, rustix::process::Signal::TERM);
                    }
                    let _ = std::fs::remove_file(&holder.socket);
                }
            }
            ToDaemon::CycleTab { forward } => self.cycle_tab(id, forward),
            ToDaemon::MoveTab { tab, to } => self.move_tab(tab, to),
            ToDaemon::ShiftTab { forward } => self.shift_tab(id, forward),
            ToDaemon::Close { what, ask } => self.close(id, what, ask),
            ToDaemon::SelectTabAt { index } => {
                if let Some(tab) = self.workspace_tabs(self.client_workspace(id)).get(index) {
                    self.select_tab(id, *tab);
                }
            }
            ToDaemon::NudgeFloating { side } => {
                self.edit_focused(id, |layout, leaf| layout.nudge_floating(leaf, side));
            }
            ToDaemon::Open { path, switch } => {
                self.open(id, twyx_protocol::files::home_expanded(&path), switch);
            }
            ToDaemon::SwitchWorkspace { workspace } => {
                if !self.workspaces.contains_key(&workspace) {
                    self.refuse(id, format!("no workspace {workspace}"));
                    return;
                }
                let shown = self.switch_for(id, workspace, true);
                self.reply(
                    id,
                    FromDaemon::Switched {
                        workspace,
                        client: shown,
                    },
                );
            }
            ToDaemon::Overview { refresh } => self.overview(id, refresh),
            ToDaemon::NewWorktree {
                project,
                branch,
                start,
            } => self.new_worktree(id, project, branch, start, None),
            ToDaemon::PlanRemoval { worktree } => self.plan_removal(id, worktree),
            ToDaemon::RemoveWorktree {
                plan,
                delete_branch,
            } => self.remove_worktree(id, plan, delete_branch),
            ToDaemon::Setup { worktree } => self.setup_file(id, worktree),
            ToDaemon::TrustSetup { worktree, hash } => self.trust_setup(id, worktree, hash),
            ToDaemon::RunSetup { worktree } => {
                if self.worktrees.contains_key(&worktree) {
                    self.prepare(worktree, crate::setup::After::Again { client: id });
                } else {
                    self.refuse(id, format!("no worktree {worktree}"));
                }
            }
            ToDaemon::Recipes { workspace } => self.list_recipes(id, workspace),
            ToDaemon::RunRecipe {
                workspace,
                name,
                branch,
                switch,
            } => self.run_recipe(id, workspace, name, branch, switch),
            ToDaemon::TrustRecipe {
                workspace,
                name,
                hash,
            } => self.trust_recipe(id, workspace, name, hash),
            ToDaemon::StartLoop {
                worktree,
                agent,
                prompt,
                spec,
            } => self.start_loop(id, worktree, agent, prompt, spec),
            ToDaemon::ReportStep { pane, report } => {
                self.report_step(id, PaneId::from_raw(pane), report);
            }
            ToDaemon::Loops => self.list_loops(id),
            ToDaemon::LoopSteps { id: looped } => self.loop_steps(id, looped),
            ToDaemon::StopLoop { id: looped, now } => self.stop_loop(id, looped, now),
            ToDaemon::ContinueLoop { id: looped, answer } => {
                self.continue_loop(id, looped, answer);
            }
        }
    }

    /// Whether a client stopped reading what the daemon writes it.
    fn stalled(&self, id: u64) -> bool {
        self.clients
            .get(&id)
            .and_then(|client| client.watch.as_ref())
            .is_some_and(crate::outgoing::Watch::stalled)
    }

    /// Sends a client that fell behind each pane whose frames it dropped.
    fn resync(&self, id: u64, panes: &[PaneId]) {
        for pane in panes {
            self.snapshot(id, *pane);
        }
    }

    fn snapshot(&self, id: u64, pane: PaneId) {
        let Some(entry) = self.panes.get(&pane) else {
            return;
        };
        match &entry.link {
            Some(link) if link.own.contains(&id) => link.send_from(id, ClientAct::Snapshot),
            Some(link) => link.send(ToHolder::Snapshot),
            None => {
                if let Some(screen) = &entry.screen
                    && let Some(client) = self.clients.get(&id)
                {
                    self.post(
                        &client.out,
                        FromDaemon::Snapshot {
                            pane: pane.raw(),
                            seq: 0,
                            body: screen.clone(),
                        },
                    );
                }
            }
        }
    }

    /// An input event from a client for a pane of the tab it shows: the
    /// focused one, or `to`.
    fn input(&mut self, id: u64, to: Option<PaneId>, event: InputEvent) {
        self.uses += 1;
        if let Some(client) = self.clients.get_mut(&id) {
            client.used = self.uses;
            client.touched(std::time::Duration::ZERO);
        }
        self.away_error = None;
        let Some(tab) = self.client(id).and_then(|client| client.tab) else {
            return;
        };
        let pane = match to {
            None => self.focused_pane(id),
            // A pane the client does not show gets nothing, and the input
            // takes no lease.
            Some(pane) if !self.shows(id, pane) => return,
            Some(pane) => Some(pane),
        };
        // Input from an interactive client takes the lease before the
        // input reaches the pane.
        if self.tab(tab).is_some_and(|tab| tab.lease != Some(id)) {
            self.take_lease(tab, id);
            self.input_changed = true;
        }
        // What the wheel sends a pane that is not the focused one, such as
        // its arrow keys, answers no agent.
        let answers = to.is_none()
            && match &event {
                InputEvent::Key(key) => key.kind != KeyKind::Release,
                InputEvent::Paste(_) => true,
                InputEvent::Mouse(_) | InputEvent::Focus(_) => false,
            };
        if let Some(pane) = pane
            && let Some(entry) = self.panes.get(&pane)
            && let Some(link) = &entry.link
            && entry.state == PaneState::Running
        {
            link.send_from(id, ClientAct::Input(event));
            if answers {
                self.input_changed |= self.user_input(pane);
            }
        }
    }

    /// Whether a pane is in the tab the client shows.
    fn shows(&self, id: u64, pane: PaneId) -> bool {
        self.client(id)
            .and_then(|client| client.tab)
            .and_then(|tab| self.tab(tab))
            .is_some_and(|entry| {
                entry
                    .layout
                    .leaves()
                    .iter()
                    .any(|leaf| leaf.terminal() == Some(pane))
            })
    }

    /// Closes a client's copy mode in a pane. In an older holder copy mode
    /// is the pane's, shared by every client that opened it there, and
    /// closes with the last of them.
    fn release_copy(&self, id: u64, pane: PaneId) {
        if let Some(link) = self.panes.get(&pane).and_then(|entry| entry.link.as_ref())
            && link.separates()
        {
            link.send_from(id, ClientAct::Copy(CopyAction::Exit));
        } else if !self
            .clients
            .values()
            .any(|client| client.copying == Some(pane))
        {
            self.close_copy(pane);
        }
    }

    /// Closes copy mode in a pane, in a holder that has it.
    fn close_copy(&self, pane: PaneId) {
        if let Some(link) = self.panes.get(&pane).and_then(|entry| entry.link.as_ref())
            && link.copies()
            && !link.separates()
        {
            link.send(ToHolder::Copy(CopyAction::Exit));
        }
    }

    fn client_gone(&mut self, id: u64) {
        self.waiting.retain(|waiting| waiting.client != id);
        self.reads_client_gone(id);
        let Some(gone) = self.clients.remove(&id) else {
            return;
        };
        if gone.interactive {
            self.view_left(id, gone.copying);
        }
    }

    /// An interactive client shows nothing here any more: it is gone, or
    /// at rest.
    fn view_left(&mut self, id: u64, copying: Option<PaneId>) {
        // Copy mode the client left open would stay open with no keymap in
        // copy mode to close it. When the last client goes, no pane stays in
        // copy mode or scrolled into its history: the next client to attach
        // finds every pane at its live screen.
        for link in self
            .panes
            .values_mut()
            .filter_map(|pane| pane.link.as_mut())
        {
            link.own.remove(&id);
            link.send_from(id, ClientAct::Leave);
        }
        if let Some(pane) = copying {
            self.release_copy(id, pane);
        }
        if !self.clients.values().any(|client| client.interactive) {
            let panes: Vec<PaneId> = self.panes.keys().copied().collect();
            for pane in panes {
                if Some(pane) != copying {
                    self.close_copy(pane);
                }
            }
        }
        let leased: Vec<u64> = self
            .tabs
            .iter()
            .filter(|(_, tab)| tab.lease == Some(id))
            .map(|(tab, _)| *tab)
            .collect();
        for tab in leased {
            if let Some(entry) = self.tab_mut(tab) {
                entry.lease = None;
            }
            // A disconnect releases the lease to the next client on the tab.
            let next = self
                .clients
                .iter()
                .find(|(_, client)| client.interactive && client.tab == Some(tab))
                .map(|(next, _)| *next);
            match next {
                Some(next) => self.take_lease(tab, next),
                // Its one pane goes back to its place.
                None => self.apply_size(tab),
            }
        }
        self.broadcast_workspace();
    }

    pub(crate) fn take_lease(&mut self, tab: u64, id: u64) {
        if !self
            .clients
            .get(&id)
            .is_some_and(|client| client.interactive)
        {
            return;
        }
        let Some(entry) = self.tab_mut(tab) else {
            return;
        };
        entry.lease = Some(id);
        self.apply_size(tab);
        self.send_tab_colours(tab);
        self.broadcast_workspace();
    }

    fn resize(&mut self, id: u64, cols: u16, rows: u16, one_pane: bool) {
        if let Some(client) = self.clients.get_mut(&id) {
            client.cols = cols;
            client.rows = rows;
            client.one_pane = one_pane;
            client.sized = None;
        }
        let leased: Vec<u64> = self
            .tabs
            .iter()
            .filter(|(_, tab)| tab.lease == Some(id))
            .map(|(tab, _)| *tab)
            .collect();
        for tab in leased {
            self.apply_size(tab);
        }
        self.broadcast_workspace();
    }

    /// Gives the pane in view in each client that shows one pane the
    /// client's area, once it comes into view: the pane fits nowhere else
    /// on that screen, so such a client takes the lease as it looks.
    fn settle_one_pane(&mut self) {
        let narrow: Vec<u64> = self
            .clients
            .iter()
            .filter(|(_, client)| client.interactive && client.one_pane)
            .map(|(id, _)| *id)
            .collect();
        for id in narrow {
            let now = self.client_focus(id);
            let Some(client) = self.clients.get_mut(&id) else {
                continue;
            };
            let before = std::mem::replace(&mut client.sized, now);
            if before == now {
                continue;
            }
            if let Some((tab, _)) = now {
                self.take_lease(tab, id);
            }
            if let Some((tab, _)) = before
                && now.is_none_or(|(now, _)| now != tab)
            {
                self.apply_size(tab);
            }
        }
    }

    /// Sizes every pane in a tab to its place in the leaseholder's area. A
    /// leaseholder that shows one pane sizes that one alone: the others
    /// keep their places in the area the tab had before.
    pub(crate) fn apply_size(&mut self, tab: u64) {
        let lease = self
            .tab(tab)
            .and_then(|entry| entry.lease)
            .and_then(|lease| Some((lease, self.clients.get(&lease)?)))
            .filter(|(_, client)| client.cols > 0 && client.rows > 0);
        let area = lease.map(|(_, client)| (client.cols, client.rows));
        let one_pane = lease.is_some_and(|(_, client)| client.one_pane);
        let alone = lease
            .filter(|_| one_pane)
            .and_then(|(id, _)| self.client_focus(id))
            .filter(|(shown, _)| *shown == tab)
            .map(|(_, leaf)| leaf);
        let Some(entry) = self.tabs.iter_mut().find(|(id, _)| *id == tab) else {
            return;
        };
        let entry = &mut entry.1;
        if let Some(area) = area
            && !one_pane
        {
            entry.area = area;
        }
        let placed = entry.layout.place(area_cells(entry.area));
        let mut resized = Vec::new();
        for placed in placed {
            let placed = match area {
                Some(area) if alone == Some(placed.leaf.id) => placed.alone(area_cells(area)),
                _ => placed,
            };
            let cols = placed.inner.width.max(2);
            let rows = placed.inner.height.max(1);
            let Some(id) = placed.leaf.terminal() else {
                continue;
            };
            let Some(pane) = self.panes.get_mut(&id) else {
                continue;
            };
            if pane.cols == cols && pane.rows == rows {
                continue;
            }
            pane.cols = cols;
            pane.rows = rows;
            if let Some(link) = &pane.link {
                link.send(ToHolder::Resize { cols, rows });
            }
            resized.push(id);
        }
        for pane in resized {
            self.broadcast_pane(pane);
        }
    }

    fn holder_message(&mut self, pane: PaneId, message: FromHolder) {
        if self.closing.contains_key(&pane) {
            if let FromHolder::Exited(_) = message
                && let Some((link, _)) = self.closing.remove(&pane)
            {
                link.send(ToHolder::AckExit);
                // A checkpoint between the close and the exit may have
                // written the history again.
                let _ = std::fs::remove_dir_all(self.paths.pane_history(pane));
                crate::logs::forget_empty(&self.paths, pane);
                self.advance_removals();
            }
            return;
        }
        match message {
            FromHolder::Welcome(_) => {}
            FromHolder::Frame { seq, body } => {
                self.pane_output(pane);
                self.send_screen(
                    pane,
                    FromDaemon::Frame {
                        pane: pane.raw(),
                        seq,
                        body,
                    },
                );
            }
            FromHolder::Snapshot { seq, body } => {
                if let Some(entry) = self.panes.get_mut(&pane) {
                    entry.screen = Some(body.clone());
                }
                self.send_screen(
                    pane,
                    FromDaemon::Snapshot {
                        pane: pane.raw(),
                        seq,
                        body,
                    },
                );
            }
            FromHolder::Own { client, own } => {
                if let Some(link) = self
                    .panes
                    .get_mut(&pane)
                    .and_then(|entry| entry.link.as_mut())
                {
                    if own && self.clients.contains_key(&client) {
                        link.own.insert(client);
                    } else {
                        link.own.remove(&client);
                    }
                }
            }
            FromHolder::OwnFrame { client, seq, body } => {
                self.post_to(
                    client,
                    FromDaemon::Frame {
                        pane: pane.raw(),
                        seq,
                        body,
                    },
                );
            }
            FromHolder::OwnSnapshot { client, seq, body } => {
                self.post_to(
                    client,
                    FromDaemon::Snapshot {
                        pane: pane.raw(),
                        seq,
                        body,
                    },
                );
            }
            FromHolder::OwnCopied { client, text } => {
                self.post_to(
                    client,
                    FromDaemon::Clipboard {
                        pane: pane.raw(),
                        text,
                    },
                );
            }
            FromHolder::Budget { bytes } => {
                if let Some(link) = self
                    .panes
                    .get_mut(&pane)
                    .and_then(|entry| entry.link.as_mut())
                {
                    link.budget = usize::try_from(bytes).unwrap_or(usize::MAX);
                }
            }
            FromHolder::Signal(signal) => self.signal(pane, signal),
            FromHolder::Exited(state) => self.exited(pane, state),
            FromHolder::Copied(text) => {
                self.broadcast_frames(FromDaemon::Clipboard {
                    pane: pane.raw(),
                    text,
                });
            }
            // Only for the client that asked.
            FromHolder::Selected { client, text } => {
                if let Some(entry) = self.clients.get(&client) {
                    self.post(
                        &entry.out,
                        FromDaemon::Selected {
                            pane: pane.raw(),
                            text,
                        },
                    );
                }
            }
            FromHolder::LineAt { client, text, at } => {
                if let Some(entry) = self.clients.get(&client) {
                    self.post(
                        &entry.out,
                        FromDaemon::LineAt {
                            pane: pane.raw(),
                            text,
                            at,
                        },
                    );
                }
            }
            FromHolder::Injected { id, result } => self.injected(id, result),
            FromHolder::Read {
                id,
                text,
                truncated,
            } => self.holder_read(id, text, truncated),
            FromHolder::Tail(tail) if self.ships(pane) => self.ship_tail(pane, tail),
            FromHolder::Tail(tail) => self.check_tail(pane, tail),
            FromHolder::Unsupported { .. } | FromHolder::Pong => {}
        }
    }

    fn exited(&mut self, pane: PaneId, state: ExitState) {
        let state = match state {
            ExitState::Exited { code } => PaneState::Exited { code },
            ExitState::Killed { signal } => PaneState::Killed { signal },
        };
        let Some(entry) = self.panes.get_mut(&pane) else {
            return;
        };
        entry.state = state;
        let link = entry.link.take();
        let shell = entry.launch == Launch::Shell;
        let failed = !matches!(entry.state, PaneState::Exited { code: 0 });
        let ended = entry.state.clone();
        let check = self.check_runs.contains_key(&pane);
        let exit = match ended {
            PaneState::Exited { code } => Some(code),
            _ => None,
        };
        // The daemon has the exit status, so the holder may go; a check's
        // holder first sends the output's tail.
        let link = self.check_exited(pane, exit, link);
        // A resumed agent leaves a shell in its place.
        let shell_after = self.resumed_agent_ended(pane);
        if let Some(link) = self.ship_exited(pane, exit, link) {
            self.keep_last_lines(pane, link, !shell && !shell_after);
        }
        // Process exit always ends the agent session.
        self.pane_ended(pane);
        if shell_after {
            self.broadcast_pane(pane);
            return;
        }
        if failed && !shell && !check {
            self.raise(pane, twyx_core::inbox::Reason::Failed);
        }
        self.setup_ended(pane, Some(&ended));
        if shell && let Some((tab, leaf)) = self.leaf_of(pane) {
            self.close_leaf(tab, leaf.id);
            return;
        }
        self.broadcast_pane(pane);
        self.loop_exited(pane);
        self.review_ends(pane);
    }

    /// Deletes the history of panes that no longer exist, such as one
    /// closed while the daemon went down (Invariant 22).
    fn sweep_history(&self) {
        crate::logs::sweep_panes(&self.paths, |pane| self.panes.contains_key(&pane));
        let Ok(entries) = std::fs::read_dir(self.paths.history()) else {
            return;
        };
        for entry in entries.flatten() {
            let known = entry
                .file_name()
                .to_str()
                .and_then(|stem| stem.parse::<PaneId>().ok())
                .is_some_and(|pane| self.panes.contains_key(&pane));
            if !known {
                let _ = std::fs::remove_dir_all(entry.path());
            }
        }
    }

    fn holder_gone(&mut self, pane: PaneId) {
        if self.closing.remove(&pane).is_some() {
            // A checkpoint after the close may have written the history again.
            let _ = std::fs::remove_dir_all(self.paths.pane_history(pane));
            crate::logs::forget_empty(&self.paths, pane);
            self.advance_removals();
        }
        self.shell_after_holder(pane);
        self.reads_pane_gone(pane, false);
        let Some(entry) = self.panes.get_mut(&pane) else {
            return;
        };
        if entry.state == PaneState::Running {
            entry.state = PaneState::Lost;
            entry.link = None;
            self.pane_ended(pane);
            self.check_gone(pane);
            self.ship_gone(pane);
            // A shell comes back in its leaf, its output above, after a
            // moment.
            if self.revivable(pane) {
                self.revive_later(pane);
                self.broadcast_pane(pane);
                return;
            }
            self.lost_for_good(pane);
        }
    }

    /// A pane whose holder went without an exit status, and that does not
    /// come back by itself: it crashed or was killed.
    pub(crate) fn lost_for_good(&mut self, pane: PaneId) {
        if self.panes.contains_key(&pane) {
            self.raise(pane, twyx_core::inbox::Reason::Failed);
        }
        self.broadcast_pane(pane);
        self.loop_lost(pane);
    }

    fn signal(&mut self, pane: PaneId, signal: twyx_protocol::holder::Signal) {
        use twyx_core::config::Osc52;
        use twyx_protocol::holder::Signal;
        match signal {
            Signal::ClipboardWrite(text) => {
                let message = FromDaemon::Clipboard {
                    pane: pane.raw(),
                    text,
                };
                match self.config.osc52 {
                    Osc52::Deny => {}
                    Osc52::Allow => self.broadcast_frames(message),
                    Osc52::Focused => {
                        for (id, client) in &self.clients {
                            if client.interactive && self.focused_pane(*id) == Some(pane) {
                                self.post(&client.out, message.clone());
                            }
                        }
                    }
                }
            }
            Signal::Title(title) => {
                if let Some(entry) = self.panes.get_mut(&pane)
                    && entry.agent.in_front()
                {
                    entry.title = title;
                    self.broadcast_pane(pane);
                }
            }
            Signal::Bell => self.bell(pane),
            Signal::Notification { title, body } => {
                self.pane_notification(pane, &title, &body);
            }
            Signal::PromptMark(mark) => self.terminal(pane, Terminal::Mark(mark)),
            Signal::Foreground { pid, name } => {
                self.foreground(pane, pid, &name);
                if self.pending_edits.contains_key(&pane) {
                    self.retry_edits();
                }
            }
            Signal::Screen(found) => self.screen(pane, found),
            Signal::Program { status, told } => self.program(pane, status, told),
            Signal::WorkingDirectory(url) => self.working_directory(pane, &url),
            Signal::Link(_) => {}
        }
    }

    pub(crate) fn client(&self, id: u64) -> Option<&Client> {
        self.clients.get(&id)
    }

    pub(crate) fn tab(&self, tab: u64) -> Option<&Tab> {
        self.tabs
            .iter()
            .find(|(id, _)| *id == tab)
            .map(|(_, tab)| tab)
    }

    pub(crate) fn tab_mut(&mut self, tab: u64) -> Option<&mut Tab> {
        self.tabs
            .iter_mut()
            .find(|(id, _)| *id == tab)
            .map(|(_, tab)| tab)
    }

    pub(crate) fn add_tab(&mut self, workspace: u64, name: String) -> Option<u64> {
        let id = match self.store.new_tab(workspace) {
            Ok(id) => id,
            Err(error) => {
                eprintln!("twyx daemon: {error:#}");
                return None;
            }
        };
        self.tabs.push((
            id,
            Tab {
                workspace,
                name,
                layout: Layout::default(),
                lease: None,
                area: DEFAULT_AREA,
                focus: None,
            },
        ));
        Some(id)
    }

    pub(crate) fn new_leaf(&mut self, pane: PaneId) -> Leaf {
        let id = LeafId(self.next_leaf);
        self.next_leaf += 1;
        Leaf::pane(id, pane)
    }

    pub(crate) fn new_review_leaf(&mut self, worktree: u64) -> Leaf {
        let id = LeafId(self.next_leaf);
        self.next_leaf += 1;
        Leaf {
            id,
            content: Content::Review(worktree),
        }
    }

    /// The tab and leaf that show a pane.
    pub(crate) fn leaf_of(&self, pane: PaneId) -> Option<(u64, Leaf)> {
        self.tabs
            .iter()
            .find_map(|(id, tab)| tab.layout.find(pane).map(|leaf| (*id, leaf)))
    }

    /// A client's tab and its focus there: its own, else the tab's last, else
    /// the first leaf.
    pub(crate) fn client_focus(&self, id: u64) -> Option<(u64, LeafId)> {
        let client = self.clients.get(&id)?;
        let tab_id = client.tab.or_else(|| self.landing_tab(client.workspace))?;
        let tab = self.tab(tab_id)?;
        let leaf = client
            .focus
            .get(&tab_id)
            .copied()
            .filter(|leaf| tab.layout.contains(*leaf))
            .or(tab.focus.filter(|leaf| tab.layout.contains(*leaf)))
            .or_else(|| tab.layout.leaves().first().map(|leaf| leaf.id))?;
        Some((tab_id, leaf))
    }

    /// Tells each pane that gained or lost focus. A pane has focus while a
    /// focused interactive client shows it focused, so switching panes,
    /// tabs or workspaces reaches the programs that ask for focus events,
    /// such as Neovim.
    fn send_pane_focus(&mut self) {
        let now: std::collections::BTreeSet<PaneId> = self
            .clients
            .iter()
            .filter(|(_, client)| client.interactive && client.focused)
            .filter_map(|(id, _)| self.focused_pane(*id))
            .collect();
        if now == self.focused {
            return;
        }
        let tell = |pane: &PaneId, focused: bool| {
            if let Some(entry) = self.panes.get(pane)
                && entry.state == PaneState::Running
                && let Some(link) = &entry.link
            {
                link.send(ToHolder::Input(InputEvent::Focus(focused)));
            }
        };
        for pane in self.focused.difference(&now) {
            tell(pane, false);
        }
        for pane in now.difference(&self.focused) {
            tell(pane, true);
        }
        self.focused = now;
    }

    pub(crate) fn focused_pane(&self, id: u64) -> Option<PaneId> {
        let (tab, leaf) = self.client_focus(id)?;
        self.tab(tab)?.layout.leaf(leaf)?.terminal()
    }

    pub(crate) fn send_focus(&self, id: u64) {
        let Some(client) = self.clients.get(&id) else {
            return;
        };
        let focus = self.client_focus(id);
        self.post(
            &client.out,
            FromDaemon::Focus {
                tab: focus.map(|(tab, _)| tab).or(client.tab),
                leaf: focus.map(|(_, leaf)| leaf),
            },
        );
    }

    pub(crate) fn pane_info(&self, pane: PaneId, entry: &Pane) -> PaneInfo {
        PaneInfo {
            pane: pane.raw(),
            cols: entry.cols,
            rows: entry.rows,
            state: entry.state.clone(),
            launch: entry.launch.clone(),
            cwd: entry.cwd.clone(),
            title: entry.title.clone(),
            name: if entry.name.is_empty() {
                entry.own_name()
            } else {
                entry.name.clone()
            },
            agent: entry
                .agent
                .session
                .as_ref()
                .map(crate::agents::Session::info),
            resume: self.resume_argv(pane).map(|(kind, ..)| kind),
        }
    }

    fn pane_infos(&self) -> Vec<PaneInfo> {
        self.panes
            .iter()
            .map(|(pane, entry)| self.pane_info(*pane, entry))
            .collect()
    }

    pub(crate) fn broadcast_pane(&self, pane: PaneId) {
        if let Some(entry) = self.panes.get(&pane) {
            self.broadcast(FromDaemon::Pane(self.pane_info(pane, entry)));
        }
    }

    pub(crate) fn post(&self, out: &Sender<FromDaemon>, message: FromDaemon) {
        self.outbox.borrow_mut().push((out.clone(), message));
    }

    pub(crate) fn broadcast(&self, message: FromDaemon) {
        for client in self.clients.values().filter(|client| !client.resting) {
            self.post(&client.out, message.clone());
        }
    }

    /// Screens go only to interactive clients.
    /// Sends a pane's own screen to every client that has no view of its
    /// own of the pane.
    fn send_screen(&self, pane: PaneId, message: FromDaemon) {
        let own = self
            .panes
            .get(&pane)
            .and_then(|entry| entry.link.as_ref())
            .map(|link| &link.own);
        for (id, client) in &self.clients {
            if client.interactive && !own.is_some_and(|own| own.contains(id)) {
                self.post(&client.out, message.clone());
            }
        }
    }

    fn post_to(&self, client: u64, message: FromDaemon) {
        if let Some(client) = self.clients.get(&client) {
            self.post(&client.out, message);
        }
    }

    /// The bytes of scrollback a new pane is held to, when what config says
    /// does not fit under the cap for all panes (Invariant 17): half of what
    /// is left.
    pub(crate) fn scrollback_cut(&self) -> Option<usize> {
        let held = self
            .panes
            .values()
            .filter_map(|entry| entry.link.as_ref())
            .chain(self.closing.values().map(|(link, _)| link))
            .fold(0_usize, |held, link| held.saturating_add(link.budget));
        cut(
            twyx_holder::session::budget(self.config.scrollback_lines),
            held,
        )
    }

    pub(crate) fn broadcast_frames(&self, message: FromDaemon) {
        for client in self.clients.values().filter(|client| client.interactive) {
            self.post(&client.out, message.clone());
        }
    }
}

fn cut(wanted: usize, held: usize) -> Option<usize> {
    let left = twyx_core::tuning::SCROLLBACK_BYTES.saturating_sub(held);
    (wanted > left).then_some(left / 2)
}

/// A pane's last screen from its history, as a snapshot body, for a pane
/// whose holder is gone.
fn history_screen(dir: &Path, cols: u16, rows: u16) -> Option<Vec<u8>> {
    let (checkpoint, log) = twyx_holder::history::read(dir).ok()??;
    let geometry = twyx_holder::engine::Geometry {
        cols: cols.max(2),
        rows: rows.max(1),
        scrollback_lines: 0,
    };
    let mut engine = twyx_holder::engine::Engine::restore(
        geometry,
        Box::new(std::io::sink()),
        &checkpoint,
        &log,
    )?;
    let view = engine.view();
    let snapshot =
        twyx_holder::frame::FrameBuilder::new(view.cols, view.rows.len() as u16).snapshot(&view);
    wire::encode_body(&snapshot).ok()
}

pub(crate) fn area_cells((cols, rows): (u16, u16)) -> Cells {
    Cells {
        x: 0,
        y: 0,
        width: cols,
        height: rows,
    }
}

/// Runs `work` on a thread of its own named `name`. When no thread can
/// start, as when the process is out of threads or memory, the work runs
/// here instead, late but not lost, and the daemon's loop goes on.
pub(crate) fn run_aside(name: &str, work: impl FnOnce() + Send + 'static) {
    run_aside_on(thread::Builder::new().name(name.to_owned()), name, work);
}

fn run_aside_on(builder: thread::Builder, name: &str, work: impl FnOnce() + Send + 'static) {
    use std::sync::{Arc, Mutex, PoisonError};
    let slot = Arc::new(Mutex::new(Some(work)));
    let theirs = Arc::clone(&slot);
    let started = builder.spawn(move || {
        let work = theirs.lock().unwrap_or_else(PoisonError::into_inner).take();
        if let Some(work) = work {
            work();
        }
    });
    if let Err(error) = started {
        eprintln!(
            "twyx daemon: start a thread for {name}, so it runs on the daemon's own: {error}"
        );
        let work = slot.lock().unwrap_or_else(PoisonError::into_inner).take();
        if let Some(work) = work {
            work();
        }
    }
}

fn spawn_acceptor(listener: UnixListener, events: Sender<Event>) -> Result<()> {
    thread::Builder::new()
        .name("twyx-daemon-accept".to_owned())
        .spawn(move || {
            // Each client needs its own reader, or a quiet client blocks
            // every other one. A client whose thread cannot start is
            // dropped, and the daemon goes on accepting the next.
            peer::serve_each(
                &listener,
                "twyx-daemon-client",
                "twyx daemon",
                move |stream| {
                    serve_client(stream, events.clone());
                },
            );
        })
        .context("start the daemon acceptor")?;
    Ok(())
}

fn serve_client(stream: UnixStream, events: Sender<Event>) {
    if peer::accept(&stream).is_err() {
        return;
    }
    let Ok(reader_stream) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(reader_stream);
    // A client protocol frame starts with the high byte of its length,
    // which is zero for any message the daemon accepts; API v1 starts
    // with a JSON object.
    if reader
        .fill_buf()
        .ok()
        .and_then(|bytes| bytes.first().copied())
        == Some(b'{')
    {
        let client = CLIENTS.fetch_add(1, Ordering::Relaxed);
        crate::api::serve(stream, reader, events, client);
        return;
    }
    let hello = match wire::read::<ToDaemon>(&mut reader) {
        Ok(Some(ToDaemon::Hello(hello))) => hello,
        _ => return,
    };
    if hello.major != MAJOR {
        let mut writer = BufWriter::new(stream);
        let _ = wire::write(
            &mut writer,
            &FromDaemon::Unsupported {
                major: MAJOR,
                minor: MINOR,
                pid: std::process::id(),
            },
        );
        return;
    }

    let client = CLIENTS.fetch_add(1, Ordering::Relaxed);
    let mut origin = crate::origin::Origin::new(peer::pid(&stream));
    // A client that stops reading is never waited on: its screens are
    // coalesced, and one that falls too far behind is shut down.
    let Ok((out, watch)) = crate::outgoing::spawn(stream, client, events.clone()) else {
        return;
    };
    if events
        .send(Event::ClientHello {
            client,
            hello,
            out,
            watch: Some(watch),
        })
        .is_err()
    {
        return;
    }

    while let Ok(Some(message)) = wire::read::<ToDaemon>(&mut reader) {
        origin.before(client, &message, &events);
        if events
            .send(Event::ClientMessage { client, message })
            .is_err()
        {
            return;
        }
    }
    let _ = events.send(Event::ClientGone { client });
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used)]

    use super::*;

    #[test]
    fn invariant_17_all_panes_together_stay_under_the_scrollback_cap() {
        let wanted = 20 << 20;
        let cap = twyx_core::tuning::SCROLLBACK_BYTES;
        assert_eq!(cut(wanted, 0), None);
        let mut held = 0;
        for _ in 0..1000 {
            held += cut(wanted, held).unwrap_or(wanted);
        }
        assert!(held <= cap);
        assert_eq!(cut(wanted, cap - (8 << 20)), Some(4 << 20));
        // Holders adopted over the cap leave a new pane nothing.
        assert_eq!(cut(wanted, cap + 1), Some(0));
    }

    #[test]
    fn work_whose_thread_cannot_start_runs_here_and_is_not_lost() {
        let (done, ran) = mpsc::channel();
        let here = thread::current().id();
        // No thread can start with a stack larger than the address space.
        let builder = thread::Builder::new().stack_size(1 << 60);
        run_aside_on(builder, "test", move || {
            let _ = done.send(thread::current().id());
        });
        assert_eq!(ran.try_recv(), Ok(here));

        let (done, ran) = mpsc::channel();
        run_aside("test", move || {
            let _ = done.send(thread::current().id());
        });
        let there = ran
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("the work ran");
        assert_ne!(there, here);
    }
}
