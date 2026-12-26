//! The terminal client: one pane, the outer terminal, and the daemon between
//! them.

use std::collections::{HashMap, HashSet};
use std::io::{BufWriter, Write};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use crossterm::event::{Event, MouseButton, MouseEventKind};

use twyx_core::config::{Config, ThemeConfig};
use twyx_core::keys::{Command, Mode, Outcome};
use twyx_core::layout::{Content, LeafId};
use twyx_core::theme::Rgb;
use twyx_protocol::client::{
    AWAY_MINOR, FromDaemon, Launch, PaneInfo, Place, ToDaemon, WorkspaceInfo, request,
};
use twyx_protocol::dialog::Dialog;
use twyx_protocol::grid::{Frame, Snapshot};
use twyx_protocol::holder::CopyAction;
use twyx_protocol::input::InputEvent;
use twyx_protocol::wire;

use crate::chrome::sidebar::Sidebar;
use crate::chrome::{Depth, Pen};
use crate::compositor::{CHROME_ROWS, Scene, SidebarScene, narrow, tab_area};
use crate::document::{self, DocKey, Documents, Tops};
use crate::emitter::{Capabilities, Emitter};
use crate::input::{self, Held, Next, Route};
use crate::mouse::{Action, Mouse, is_motion};
use crate::overlay::{Choice, Outcome as OverlayOutcome, Overlay, Purpose};
use crate::probe;
use crate::reader::{self, PASTE_LIMIT, Timings};
use crate::review::Action as ReviewAction;
use crate::terminal::{self, Out, Signal};
use twyx_protocol::connection as client;
use twyx_protocol::machines::{Links, News, Trouble};
use twyx_protocol::view::View;
use twyx_protocol::workspaces::{Effect, Workspaces};

/// Attaches the terminal client to the daemon, showing `workspace` when
/// given and else the one a new client shows. `wanted` names a machine and
/// what to show there once it answers.
pub fn attach(
    paths: &twyx_core::paths::Paths,
    workspace: Option<u64>,
    wanted: Option<(String, String)>,
) -> Result<()> {
    let config_file = paths.config.join("config.toml");
    // A bad config must not keep the user from their panes: the defaults
    // apply, and the status bar shows the error until a reload fixes it.
    // A file whose only faults are bindings applies without them, and the
    // status bar names the first skipped binding.
    let (config, config_error) = match twyx_core::config::load(&config_file) {
        Ok(config) => {
            let notice = config.notice();
            (config, notice)
        }
        Err(error) => (Config::default(), Some(error.brief())),
    };
    let (cols, rows) = clamp_size(crossterm::terminal::size().context("read the terminal size")?);
    let (cols, rows) = (cols.max(2), rows.max(1 + CHROME_ROWS));
    let area = greeting_area((cols, rows), false);
    let connection = client::attach(paths, area.0, area.1, true, workspace, ask_to_replace)?;

    // A panic puts the terminal back before its message is printed.
    terminal::restore_on_panic();
    // One channel wakes the loop for a key, a signal or a daemon message,
    // so none waits on a poll interval. Signals go on it from the moment
    // the terminal is raw, before the probe.
    let (wake_tx, wake) = std::sync::mpsc::channel::<Wake>();
    let signals = wake_tx.clone();
    let mut screen = Screen::start(config.theme, move |signal| {
        signals.send(Wake::Signal(signal)).is_ok()
    })?;
    let result = run(
        paths,
        connection,
        (wake_tx, wake),
        (cols, rows),
        &mut screen,
        config,
        &config_file,
        config_error,
        workspace.is_none(),
        wanted,
    );
    screen.stop();
    result
}

/// Prints what the outer terminal says it can do.
pub fn doctor() -> Result<()> {
    let answers = probe()?;
    println!(
        "terminal:  {}",
        answers.name.as_deref().unwrap_or("unknown")
    );
    println!(
        "version:   {}",
        answers.version.as_deref().unwrap_or("unknown")
    );
    println!(
        "kitty keyboard: {}",
        match answers.kitty_keyboard {
            Some(flags) => format!("yes, flags {flags}"),
            None => "no".to_owned(),
        }
    );
    println!(
        "synchronized output: {}",
        yes_no(answers.synchronized_output)
    );
    println!("truecolor: {}", yes_no(answers.truecolor));
    let colour = |rgb: Option<Rgb>| match rgb {
        Some(Rgb { r, g, b }) => format!("#{r:02x}{g:02x}{b:02x}"),
        None => "unknown".to_owned(),
    };
    println!("paper: {}", colour(answers.paper));
    println!("ink: {}", colour(answers.ink));
    Ok(())
}

/// What wakes the client loop.
enum Wake {
    /// An event from the outer terminal, and when it was read.
    Terminal(reader::Incoming, Instant),
    /// An answer or report from the outer terminal.
    Report(reader::Report),
    /// The outer terminal's input ended.
    TerminalEnded(std::io::Error),
    Signal(Signal),
    /// `None` once the connection is gone.
    Daemon(Option<Box<FromDaemon>>),
    /// A connection to a daemon after the last one went away, or why none
    /// came.
    Reconnected(Result<client::Parts>),
    /// News of another machine.
    Machine(twyx_protocol::machines::Event),
}

/// The most terminal events handled before the screen is drawn again: a
/// burst of keys is handled at once instead of one draw per key.
const BATCH: usize = 256;

/// How long the client keeps trying to reach a daemon after the last one
/// went away.
const RECONNECT_FOR: Duration = Duration::from_secs(60);

/// Moves a connection's messages onto the wake channel.
fn forward(daemon: &mut client::Parts, wake: &std::sync::mpsc::Sender<Wake>) {
    let (_, unused) = std::sync::mpsc::channel();
    let incoming = std::mem::replace(&mut daemon.incoming, unused);
    let wake = wake.clone();
    std::thread::spawn(move || {
        for message in incoming {
            if wake.send(Wake::Daemon(Some(Box::new(message)))).is_err() {
                return;
            }
        }
        let _ = wake.send(Wake::Daemon(None));
    });
}

/// Reads the terminal on a thread of its own until the loop goes.
fn watch_terminal(screen: &mut Screen, wake: &std::sync::mpsc::Sender<Wake>) -> Result<()> {
    let input = wake.clone();
    let tty = screen
        .tty
        .try_clone()
        .context("open the terminal for reading")?;
    let timings = Timings::for_terminal(screen.capabilities.kitty_keyboard);
    let typed = std::mem::take(&mut screen.typed);
    reader::spawn(tty, typed, timings, screen.expect.clone(), move |read| {
        let woken = match read {
            reader::Input::Event(event, read) => Wake::Terminal(event, read),
            reader::Input::Report(report) => Wake::Report(report),
            reader::Input::Ended(error) => Wake::TerminalEnded(error),
        };
        input.send(woken).is_ok()
    })
    .context("read the terminal")?;
    Ok(())
}

/// Waits for a daemon after the last one went away, starting one if none
/// answers, on a thread of its own; the answer arrives as
/// [`Wake::Reconnected`]. The new daemon adopts the holders, so the panes
/// are still there.
fn reconnect(
    paths: &twyx_core::paths::Paths,
    size: (u16, u16),
    // `None` when another machine is in view.
    view: Option<Option<u64>>,
    wake: &std::sync::mpsc::Sender<Wake>,
) {
    let paths = paths.clone();
    let wake = wake.clone();
    std::thread::spawn(move || {
        let deadline = Instant::now() + RECONNECT_FOR;
        let answer = loop {
            // A daemon from another build that others use is kept; this
            // client cannot ask in the middle of a screen.
            let attempt = client::attach(
                &paths,
                size.0,
                size.1,
                view.is_some(),
                view.flatten(),
                |_| false,
            );
            match attempt {
                Ok(connection) => break Ok(connection.split()),
                Err(error) if Instant::now() >= deadline => {
                    break Err(error.context(format!(
                        "lost the daemon and could not reach a new one in {} seconds",
                        RECONNECT_FOR.as_secs()
                    )));
                }
                Err(_) => std::thread::sleep(Duration::from_millis(250)),
            }
        };
        let _ = wake.send(Wake::Reconnected(answer));
    });
}

/// Whether the client shows one pane of a tab at a time.
fn one_pane(size: (u16, u16), minor: u16) -> bool {
    narrow(size.0) && minor >= AWAY_MINOR
}

/// The tab area a client greets a daemon with. One too narrow for two panes
/// gives none, so that it does not size a whole tab before `resized` says
/// what it shows.
fn greeting_area(size: (u16, u16), docked: bool) -> (u16, u16) {
    if narrow(size.0) {
        (0, 0)
    } else {
        tab_area(size.0, size.1, docked)
    }
}

/// Tells a daemon that speaks `minor` the client's size.
fn resized(size: (u16, u16), docked: bool, minor: u16) -> ToDaemon {
    let (cols, rows) = tab_area(size.0, size.1, docked);
    if one_pane(size, minor) {
        ToDaemon::OnePane { cols, rows }
    } else {
        ToDaemon::Resize { cols, rows }
    }
}

/// Whether a read error means the terminal is gone, as when its window
/// closes or its SSH connection drops.
fn terminal_gone(error: &std::io::Error) -> bool {
    error.kind() == std::io::ErrorKind::UnexpectedEof
        || matches!(
            error.raw_os_error(),
            Some(code) if code == rustix::io::Errno::IO.raw_os_error()
                || code == rustix::io::Errno::NXIO.raw_os_error()
        )
}

/// What to do about an update of a pane this client could not read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Unread {
    /// Ask for the pane's full screen.
    Ask,
    /// Nothing: the full screen asked for is on its way.
    Wait,
    /// The full screen asked for could not be read either: tell the user.
    GiveUp,
}

/// Panes whose last update this client could not read. Each asks once for
/// its full screen and drops its updates until one can be read. When even
/// the full screen cannot be read, as when this client and the daemon or
/// the pane's holder are builds whose screens differ, the user is told.
#[derive(Debug, Default)]
struct Unreadable {
    panes: HashSet<u64>,
}

impl Unreadable {
    /// An update of `pane`, a full screen when `snapshot`, could not be read.
    fn failed(&mut self, pane: u64, snapshot: bool) -> Unread {
        if self.panes.insert(pane) {
            Unread::Ask
        } else if snapshot {
            Unread::GiveUp
        } else {
            Unread::Wait
        }
    }

    /// A full screen of `pane` was read.
    fn read(&mut self, pane: u64) {
        self.panes.remove(&pane);
    }

    /// Whether the updates of `pane` wait for a full screen.
    fn waits(&self, pane: u64) -> bool {
        self.panes.contains(&pane)
    }
}

fn unreadable_notice(pane: Option<&PaneInfo>) -> String {
    let name = pane
        .map(|info| info.title.trim())
        .filter(|title| !title.is_empty())
        .map_or_else(|| "a pane".to_owned(), |title| format!("pane {title:?}"));
    format!("cannot read the screen of {name}; restart this client and the daemon")
}

/// A paste cut to what one message to a pane carries, and whether it was
/// cut.
fn capped(mut text: String) -> (String, bool) {
    if text.len() <= PASTE_LIMIT {
        return (text, false);
    }
    let mut end = PASTE_LIMIT;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
    (text, true)
}

fn paste_cut_notice() -> String {
    format!("the paste was cut to its first {} MiB", PASTE_LIMIT >> 20)
}

/// Asks the outer terminal what it can do, in raw mode for the moment of the
/// question.
pub fn probe() -> Result<probe::Answers> {
    let tty = terminal::open().context("open the terminal")?;
    terminal::enter(&tty).context("enter raw mode")?;
    // A signal while the answers come puts the terminal back and ends.
    if let Ok(signals) = tty.try_clone() {
        let _ = terminal::watch_signals(signals, |_| false);
    }
    let answers = tty
        .try_clone()
        .context("open the terminal")
        .and_then(|mut tty| probe::interrogate(&mut tty));
    terminal::restore(false);
    answers.map(|(answers, _)| answers)
}

fn yes_no(value: bool) -> &'static str {
    if value { "yes" } else { "no" }
}

/// What the client follows: the workspace, its own focus, and the pane on
/// screen.
#[derive(Debug, Default)]
struct Follow {
    workspace: Option<WorkspaceInfo>,
    /// The workspace the client first showed, whose first pane starts in
    /// the client's own directory.
    first: Option<u64>,
    tab: Option<u64>,
    leaf: Option<LeafId>,
    /// The focused pane.
    shown: Option<u64>,
    /// Whether the workspace held a pane since this client attached.
    had_panes: bool,
    /// Whether this client asked for a first pane.
    asked: bool,
}

impl Follow {
    fn focused_pane(&self) -> Option<u64> {
        let tab = self
            .workspace
            .as_ref()?
            .tabs
            .iter()
            .find(|tab| Some(tab.tab) == self.tab)?;
        Some(tab.layout.leaf(self.leaf?)?.terminal()?.raw())
    }

    /// The focused leaf when it is a review: its leaf and worktree.
    fn focused_review(&self) -> Option<(LeafId, u64)> {
        let tab = self
            .workspace
            .as_ref()?
            .tabs
            .iter()
            .find(|tab| Some(tab.tab) == self.tab)?;
        match tab.layout.leaf(self.leaf?)?.content {
            Content::Review(worktree) => Some((self.leaf?, worktree)),
            Content::Pane(_) | Content::Document(_) => None,
        }
    }

    /// The focused leaf when it is a document.
    fn focused_document(&self) -> Option<LeafId> {
        let tab = self
            .workspace
            .as_ref()?
            .tabs
            .iter()
            .find(|tab| Some(tab.tab) == self.tab)?;
        let leaf = tab.layout.leaf(self.leaf?)?;
        matches!(leaf.content, Content::Document(_)).then_some(leaf.id)
    }

    /// The document leaves in the shown tab.
    fn shown_documents(&self) -> Vec<LeafId> {
        self.workspace
            .iter()
            .flat_map(|workspace| &workspace.tabs)
            .filter(|tab| Some(tab.tab) == self.tab)
            .flat_map(|tab| tab.layout.leaves())
            .filter(|leaf| matches!(leaf.content, Content::Document(_)))
            .map(|leaf| leaf.id)
            .collect()
    }

    /// The worktrees of the review leaves in the shown tab.
    fn shown_reviews(&self) -> Vec<u64> {
        self.workspace
            .iter()
            .flat_map(|workspace| &workspace.tabs)
            .filter(|tab| Some(tab.tab) == self.tab)
            .flat_map(|tab| tab.layout.leaves())
            .filter_map(|leaf| match leaf.content {
                Content::Review(worktree) => Some(worktree),
                Content::Pane(_) | Content::Document(_) => None,
            })
            .collect()
    }

    /// Whether `pane` is on the shown tab, where the screen shows it.
    fn shows(&self, pane: u64) -> bool {
        self.workspace
            .iter()
            .flat_map(|workspace| &workspace.tabs)
            .filter(|tab| Some(tab.tab) == self.tab)
            .any(|tab| tab.layout.panes().iter().any(|shown| shown.raw() == pane))
    }

    fn is_empty(&self) -> bool {
        self.workspace
            .as_ref()
            .is_some_and(|workspace| workspace.tabs.is_empty())
    }
}

/// Asks on the terminal, before the screen is taken over, whether to replace
/// a daemon from another build that other clients use.
fn ask_to_replace(others: u32) -> bool {
    use std::io::BufRead;
    let clients = if others == 1 { "client" } else { "clients" };
    print!(
        "The daemon runs another build of twyx, and {others} other {clients} use it. \
         Replace it? Panes keep running. [y/N] "
    );
    let _ = std::io::stdout().flush();
    let mut answer = String::new();
    let _ = std::io::stdin().lock().read_line(&mut answer);
    matches!(answer.trim(), "y" | "Y" | "yes")
}

#[allow(clippy::too_many_arguments)]
fn run(
    paths: &twyx_core::paths::Paths,
    connection: client::Connection,
    (wake_tx, wake): (
        std::sync::mpsc::Sender<Wake>,
        std::sync::mpsc::Receiver<Wake>,
    ),
    size: (u16, u16),
    screen: &mut Screen,
    config: Config,
    config_file: &std::path::Path,
    config_error: Option<String>,
    // Whether the first workspace shown starts its first pane here; a
    // workspace opened by path starts in its own directory.
    mut here: bool,
    wanted: Option<(String, String)>,
) -> Result<()> {
    let mut keymap = config.keymap;
    let default_agent = config.default_agent;
    let machines = config.machines;
    let mut watch = twyx_core::config::Watch::new(config_file);
    // The last reload's error, until a good one replaces it.
    let mut notice: Option<String> = config_error;
    let mut size = size;
    let mut daemon = connection.split();
    forward(&mut daemon, &wake_tx);
    watch_terminal(screen, &wake_tx)?;
    // What each machine's connection brought, in the order it came.
    let mut heard: std::collections::VecDeque<(Option<String>, News)> =
        std::collections::VecDeque::new();
    // Terminal events and signals, in the order they came.
    let mut from_terminal: std::collections::VecDeque<Wake> = std::collections::VecDeque::new();
    // Where each held key's press went.
    let mut held = Held::default();
    // Panes whose last update could not be read.
    let mut unreadable = Unreadable::default();
    // Whether the first pane this client asked for has yet to show.
    let mut first_pane_pending = false;
    // Keys and pastes that came before there was a pane to take them.
    let mut early = Early::default();
    // The connection ended while the loop waited.
    let mut gone = false;
    let mut follow = Follow::default();
    let mut panes: HashMap<u64, PaneInfo> = HashMap::new();
    let mut views: HashMap<u64, View> = HashMap::new();
    let mut client_id = daemon.hello.client;
    let known = |panes: &mut HashMap<u64, PaneInfo>, hello: &[PaneInfo]| {
        *panes = hello.iter().map(|info| (info.pane, info.clone())).collect();
    };
    known(&mut panes, &daemon.hello.panes);
    let mut dirty = true;
    // Terminal events handled since the screen was last drawn.
    let mut batched = 0;
    let mut mouse = Mouse::new(config.scroll_lines, daemon.hello.minor >= 18);
    mouse.selects = daemon.hello.minor >= 20;
    mouse.moves_tabs = daemon.hello.minor >= twyx_protocol::client::TABS_MINOR;
    // Whether a copy also goes to this machine's own clipboard tool.
    let mut native_clipboard = config.native_clipboard;
    // Whether the focused pane's holder was told to open copy mode and not
    // yet to close it. A keymap that leaves copy mode any other way, as on
    // a reconnect or a config reload, closes it there too.
    let mut copy_open = false;
    // The first client to start offers the agent integrations.
    let mut overlay: Option<Overlay> = twyx_protocol::offers::first_run(paths).map(Overlay::Dialog);
    // Until it is answered, typing that finds the offer open goes to the
    // pane and leaves the offer to the palette.
    let mut unasked = overlay
        .is_some()
        .then(|| input::Unasked::new(Instant::now()));
    let mut workspaces = Workspaces::new(false, Some(crate::chrome::dialog::fits));
    workspaces.wanted = wanted;
    workspaces.machines(&machines);
    // Each other machine has a connection and a thread of its own.
    let mut links = Links::new(paths, {
        let wake = wake_tx.clone();
        move |event| wake.send(Wake::Machine(event)).is_ok()
    });
    links.keep(&machines);
    // What the status bar says while the machine in view is not there.
    let mut away: Option<String> = None;
    let mut reviews = crate::review::Reviews::default();
    let mut documents = Documents::default();
    let mut tops = Tops::default();
    if narrow(size.0) {
        let _ = daemon
            .outgoing
            .send(resized(size, false, daemon.hello.minor));
    }
    let _ = daemon.outgoing.send(ToDaemon::WatchOverview);
    // Who starts a client is there.
    if let Some(present) = workspaces.touched(daemon.hello.minor) {
        let _ = daemon.outgoing.send(present);
    }
    if let Some(colours) = screen.pane_colours() {
        let _ = daemon.outgoing.send(ToDaemon::Colours(colours));
    }
    // Whether the user opened or closed the sidebar, here or in an earlier
    // client. Until they do, it opens with the first agent session on a
    // terminal wide enough, and stays when the agents end.
    let mut sidebar_choice = daemon.hello.sidebar;
    let mut agent_seen = false;
    // What the daemon was last told about this client's sidebar.
    let mut sidebar_told = false;
    // Everything the compositor and the mouse need to know, now.
    macro_rules! scene {
        () => {
            Scene {
                pen: &screen.pen,
                cols: size.0,
                rows: size.1,
                client: client_id,
                workspace: follow.workspace.as_ref(),
                tab: follow.tab,
                focus: follow.leaf,
                panes: &panes,
                views: &views,
                keymap: &keymap,
                selection: mouse.selection(),
                overlay: overlay.as_ref(),
                notice: workspaces
                    .message
                    .as_deref()
                    .or(away.as_deref())
                    .or(notice.as_deref()),
                overview: workspaces.overview.as_ref(),
                machine: workspaces.view.as_deref(),
                away: away.is_some(),
                one_pane: one_pane(size, daemon.hello.minor),
                elsewhere: workspaces.listed(),
                inbox: &workspaces.inbox,
                bells: &workspaces.bells,
                reviews: &reviews,
                documents: &documents,
                tops: &tops,
                checks: workspaces.checks.as_ref(),
                landing: workspaces.landing.as_ref(),
                files: workspaces
                    .files
                    .list
                    .as_ref()
                    .map_or(&[], |list| list.paths.as_slice()),
                files_error: workspaces
                    .files
                    .list
                    .as_ref()
                    .and_then(|list| list.error.as_deref()),
                sidebar: (workspaces.docked || keymap.mode() == Mode::Workspace).then_some(
                    SidebarScene {
                        rows: &workspaces.rows,
                        cursor: (keymap.mode() == Mode::Workspace).then_some(workspaces.cursor),
                        docked: workspaces.docked,
                    },
                ),
            }
        };
    }
    // Shows the machine that `daemon` is now, on the workspace the client
    // showed there last. Nothing of the one before stays: two daemons use
    // the same numbers.
    macro_rules! enter {
        ($workspace:expr) => {{
            let (cols, rows) = greeting_area(size, workspaces.docked);
            let _ = daemon.outgoing.send(ToDaemon::Attend {
                cols,
                rows,
                workspace: $workspace,
            });
            if narrow(size.0) {
                let _ = daemon
                    .outgoing
                    .send(resized(size, false, daemon.hello.minor));
            }
            if let Some(colours) = screen.pane_colours() {
                let _ = daemon.outgoing.send(ToDaemon::Colours(colours));
            }
            client_id = daemon.hello.client;
            known(&mut panes, &daemon.hello.panes);
            views.clear();
            unreadable = Unreadable::default();
            mouse = Mouse::new(mouse.notch, daemon.hello.minor >= 18);
            mouse.selects = daemon.hello.minor >= 20;
            mouse.moves_tabs = daemon.hello.minor >= twyx_protocol::client::TABS_MINOR;
            reviews = crate::review::Reviews::default();
            documents = Documents::default();
            tops = Tops::default();
            held.clear();
            early = Early::default();
            follow = Follow::default();
            // The client's own directory is for its first workspace only.
            here = false;
            first_pane_pending = false;
            copy_open = false;
            overlay = None;
            keymap.reset();
            dirty = true;
        }};
    }
    // Puts another machine in view; whether it is there.
    macro_rules! turn {
        ($machine:expr) => {{
            let shown = follow.workspace.as_ref().map(|shown| shown.workspace);
            let (next, turned) = workspaces.turn($machine, shown, daemon);
            daemon = next;
            if let Some(workspace) = turned {
                enter!(workspace);
            }
            turned.is_some()
        }};
    }
    // Sends an effect's requests and takes its overlay.
    macro_rules! apply {
        ($effect:expr) => {{
            let mut effect: Effect = $effect;
            if let Some(machine) = effect.view.take() {
                if turn!(machine) {
                    workspaces.sets_up(effect.setup.take());
                } else {
                    effect = Effect::default();
                }
            }
            for request in effect.requests {
                let _ = daemon.outgoing.send(request);
            }
            let opened = match effect.dialog {
                Some(dialog) => Some(Overlay::Dialog(dialog)),
                None => match effect.landing {
                    Some(worktree) => {
                        let _ = daemon.outgoing.send(workspaces.open_landing(worktree));
                        Some(Overlay::Landing {
                            worktree,
                            selected: 0,
                        })
                    }
                    None => effect.switcher.then(Overlay::switcher),
                },
            };
            if opened.is_some() {
                keymap.reset();
                overlay = opened;
            }
            if effect.leave {
                keymap.reset();
            }
            if effect.resized {
                sidebar_choice = Some(workspaces.docked);
                // This machine's daemon keeps it for the next client here.
                let keep = ToDaemon::KeepSidebar {
                    open: workspaces.docked,
                };
                for request in workspaces.aside(&None, keep).requests {
                    let _ = daemon.outgoing.send(request);
                }
                screen.emitter.invalidate();
                let _ = daemon
                    .outgoing
                    .send(resized(size, workspaces.docked, daemon.hello.minor));
            }
        }};
    }

    loop {
        let mut lost = std::mem::take(&mut gone);
        while let Ok(woken) = wake.try_recv() {
            match woken {
                Wake::Daemon(Some(message)) => {
                    heard.push_back((None, News::Message(message)));
                }
                Wake::Daemon(None) => lost = true,
                Wake::Machine(event) if links.current(&event) => {
                    heard.push_back((Some(event.machine), event.news));
                }
                Wake::Machine(_) => {}
                woken => from_terminal.push_back(woken),
            }
        }
        while let Some((machine, news)) = heard.pop_front() {
            let message = match news {
                News::Message(message) => *message,
                News::Up(parts) => {
                    dirty = true;
                    // The machine in view is back: its panes went on.
                    if let Some(parts) = workspaces.connected(&machine, *parts) {
                        let (shown, leaf) = (
                            follow.workspace.as_ref().map(|shown| shown.workspace),
                            follow.leaf,
                        );
                        daemon = parts;
                        enter!(shown);
                        if let Some(leaf) = leaf {
                            let _ = daemon.outgoing.send(ToDaemon::FocusLeaf { leaf });
                        }
                    }
                    continue;
                }
                News::Down(trouble) => {
                    dirty = true;
                    apply!(workspaces.lost(&machine, trouble));
                    continue;
                }
            };
            if machine != workspaces.view {
                dirty = true;
                match message {
                    FromDaemon::Notify {
                        title, body, sound, ..
                    } => screen.notify(&title, &workspaces.titled(&machine, &body), sound)?,
                    FromDaemon::Bell { .. } => screen.write("\x07")?,
                    message => apply!(workspaces.hear(&machine, message)),
                }
                continue;
            }
            if let Some(Overlay::Dialog(dialog)) = &mut overlay {
                dialog.hear(&message);
            }
            // A frame for a pane on a tab not shown changes nothing on
            // screen: its view is kept up to date, but nothing is drawn.
            if !matches!(&message, FromDaemon::Frame { pane, .. } if !follow.shows(*pane)) {
                dirty = true;
            }
            match message {
                FromDaemon::Workspace(workspace) => {
                    let id = workspace.workspace;
                    if follow
                        .workspace
                        .as_ref()
                        .is_some_and(|shown| shown.workspace != id)
                    {
                        // Another workspace: its emptiness is not the end of
                        // this client.
                        follow.had_panes = false;
                        follow.asked = false;
                    }
                    if here {
                        follow.first.get_or_insert(id);
                    }
                    follow.workspace = Some(workspace);
                }
                FromDaemon::Focus { tab, leaf } => {
                    follow.tab = tab;
                    follow.leaf = leaf;
                }
                FromDaemon::Snapshot { pane, body, .. } => {
                    match wire::decode_body::<Snapshot>(&body) {
                        Ok(snapshot) => {
                            unreadable.read(pane);
                            views
                                .entry(pane)
                                .or_insert_with(|| {
                                    View::new(snapshot.screen.cols, snapshot.screen.rows)
                                })
                                .apply_snapshot(snapshot);
                        }
                        // An update this client cannot read costs the pane
                        // its picture for a moment, never the session.
                        Err(_) => match unreadable.failed(pane, true) {
                            Unread::Ask => {
                                let _ = daemon.outgoing.send(ToDaemon::Snapshot { pane });
                            }
                            Unread::GiveUp => {
                                workspaces.message = Some(unreadable_notice(panes.get(&pane)));
                            }
                            Unread::Wait => {}
                        },
                    }
                }
                FromDaemon::Frame { pane, body, .. } => {
                    // A frame for a pane with no snapshot yet waits for one,
                    // and so does one after an update that could not be read.
                    if let Some(view) = views.get_mut(&pane)
                        && !unreadable.waits(pane)
                    {
                        match wire::decode_body::<Frame>(&body) {
                            Ok(frame) => view.apply_frame(frame),
                            Err(_) => {
                                if unreadable.failed(pane, false) == Unread::Ask {
                                    let _ = daemon.outgoing.send(ToDaemon::Snapshot { pane });
                                }
                            }
                        }
                    }
                }
                FromDaemon::Clipboard { text, .. } => {
                    copy(screen, &text, native_clipboard)?;
                }
                FromDaemon::Selected { text, .. } => {
                    if !text.is_empty() {
                        copy(screen, &text, native_clipboard)?;
                        workspaces.message = Some(crate::clipboard::copied_note(&text));
                    }
                }
                // What a modifier-click found in the line the holder gave.
                FromDaemon::LineAt { pane, text, at } => {
                    if let Some(target) = twyx_core::links::find(&text, at as usize)
                        && let Some(note) =
                            open_target(screen, &daemon, pane, target, native_clipboard)?
                    {
                        workspaces.message = Some(note);
                    }
                }
                FromDaemon::Review(info) => reviews.answer(info),
                FromDaemon::Document(text) => documents.answer(text),
                FromDaemon::Notes { worktree, notes } => {
                    reviews.notes.insert(worktree, notes);
                }
                FromDaemon::Notify {
                    title, body, sound, ..
                } => screen.notify(&title, &workspaces.titled(&machine, &body), sound)?,
                // The daemon rings each client at most once a second.
                FromDaemon::Bell { .. } => screen.write("\x07")?,
                FromDaemon::Unsupported { major, minor, .. } => {
                    anyhow::bail!("the daemon speaks client protocol {major}.{minor}");
                }
                // Only this client's own first pane, refused, leaves
                // nothing to show.
                FromDaemon::Refused { reason }
                    if first_pane_pending && follow.is_empty() && machine.is_none() =>
                {
                    anyhow::bail!("{reason}")
                }
                FromDaemon::Pane(info) => {
                    panes.insert(info.pane, info);
                }
                FromDaemon::PaneClosed { pane } => {
                    panes.remove(&pane);
                    views.remove(&pane);
                }
                // The answer to a client that comes back into this view.
                FromDaemon::Welcome(hello) => {
                    client_id = hello.client;
                    known(&mut panes, &hello.panes);
                    daemon.hello = hello;
                }
                FromDaemon::Opened { .. }
                | FromDaemon::Switched { .. }
                | FromDaemon::Recipes(_)
                | FromDaemon::RecipeOpened { .. }
                | FromDaemon::RecipeTrusted { .. }
                | FromDaemon::Loops(_)
                | FromDaemon::LoopSteps { .. }
                | FromDaemon::Loop(_)
                | FromDaemon::PaneText { .. }
                | FromDaemon::Synced { .. } => {}
                FromDaemon::Found(found) => {
                    if let Some(Overlay::Find(finder)) = overlay.as_mut() {
                        finder.answer(found);
                    }
                }
                answer @ (FromDaemon::Refused { .. }
                | FromDaemon::Overview(_)
                | FromDaemon::Inbox(_)
                | FromDaemon::TaskStarted { .. }
                | FromDaemon::Delivered { .. }
                | FromDaemon::WorktreeAdded { .. }
                | FromDaemon::RemovalPlan(_)
                | FromDaemon::WorktreeRemoved { .. }
                | FromDaemon::SetupFile(_)
                | FromDaemon::SetupTrusted { .. }
                | FromDaemon::SetupDone { .. }
                | FromDaemon::Checks(_)
                | FromDaemon::CheckStarted { .. }
                | FromDaemon::CheckEnded(_)
                | FromDaemon::Files(_)
                | FromDaemon::LoopStarted { .. }
                | FromDaemon::Shipped(_)
                | FromDaemon::Landing(_)
                | FromDaemon::LandingMoved { .. }
                | FromDaemon::Landed { .. }
                | FromDaemon::ConfirmClose { .. }
                | FromDaemon::ReviewerStarted { .. }
                | FromDaemon::Bells { .. }) => apply!(workspaces.answer(&answer)),
                // The form that asked heard them above.
                FromDaemon::TaskItems { .. } | FromDaemon::TaskItem { .. } => {}
            }
        }

        if lost && workspaces.view.is_some() {
            // Another machine is in view, and goes on.
            workspaces.lost(&None, Trouble::Offline("the daemon ended".to_owned()));
            reconnect(paths, size, None, &wake_tx);
            dirty = true;
        } else if lost {
            let area = greeting_area(size, workspaces.docked);
            let shown = follow.workspace.as_ref().map(|shown| shown.workspace);
            reconnect(paths, area, Some(shown), &wake_tx);
            keymap.reset();
            held.clear();
            let detach = keymap
                .keys_for(Command::Detach)
                .map(|keys| format!("; {keys} detaches"))
                .unwrap_or_default();
            workspaces.message = Some(format!("reconnecting to the daemon…{detach}"));
            let mut redraw = true;
            // Keys and pastes wait while no daemon answers, and go on once
            // one does, as typing does in a slow terminal; the detach key
            // still leaves, and a signal still ends the client.
            let mut typed: Vec<Wake> = Vec::new();
            // News of other machines waits too.
            let mut news: Vec<Wake> = Vec::new();
            // Input sent to the lost daemon that never reached it.
            let unsent = std::sync::Arc::clone(&daemon.unsent);
            let lost_at = Instant::now();
            daemon = loop {
                if redraw {
                    redraw = false;
                    screen.emitter.draw(&scene!().compose())?;
                }
                let incoming = match wake.recv() {
                    Ok(Wake::Reconnected(answer)) => break answer?,
                    Ok(Wake::Terminal(incoming, at)) => {
                        if matches!(incoming.event, Event::Key(_) | Event::Paste(_))
                            && typed.len() < TYPED_LIMIT
                        {
                            typed.push(Wake::Terminal(incoming.clone(), at));
                        }
                        incoming
                    }
                    Ok(Wake::TerminalEnded(error)) => return screen.ended(error),
                    Ok(Wake::Signal(signal)) => match screen.signal(signal)? {
                        Some(event) => event.into(),
                        None if screen.leaving => return Ok(()),
                        None => continue,
                    },
                    Ok(Wake::Daemon(_)) => continue,
                    Ok(machine @ Wake::Machine(_)) => {
                        news.push(machine);
                        continue;
                    }
                    // The colours go to the next daemon once it answers.
                    Ok(Wake::Report(report)) => {
                        if screen.report(report)?.is_some() {
                            redraw = true;
                        }
                        continue;
                    }
                    Err(_) => anyhow::bail!("lost the terminal and the daemon"),
                };
                match incoming.event {
                    Event::Resize(cols, rows) => {
                        size = (cols.max(2), rows.max(1 + CHROME_ROWS));
                        screen.emitter.invalidate();
                        redraw = true;
                    }
                    Event::Key(key) => {
                        if let Some(key) = input::key_event(key, incoming.base)
                            && let Some(chord) = key.chord()
                            && keymap.press(chord) == Outcome::Run(Command::Detach)
                        {
                            return Ok(());
                        }
                    }
                    _ => {}
                }
            };
            for event in news {
                let _ = wake_tx.send(event);
            }
            workspaces.message = None;
            keymap.reset();
            // Typing from long ago is not replayed: what the user meant by
            // it has gone by.
            let fresh = typed.first().is_none_or(
                |first| matches!(first, Wake::Terminal(_, at) if at.elapsed() < TYPED_KEPT),
            );
            if fresh {
                from_terminal.extend(typed);
            }
            let unsent = std::mem::take(
                &mut *unsent
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner),
            );
            forward(&mut daemon, &wake_tx);
            // The size may have changed while no daemon answered.
            let _ = daemon
                .outgoing
                .send(resized(size, workspaces.docked, daemon.hello.minor));
            let _ = daemon.outgoing.send(ToDaemon::WatchOverview);
            if let Some(present) = workspaces.present(daemon.hello.minor) {
                let _ = daemon.outgoing.send(present);
            }
            if let Some(colours) = screen.pane_colours() {
                let _ = daemon.outgoing.send(ToDaemon::Colours(colours));
            }
            sidebar_told = false;
            client_id = daemon.hello.client;
            mouse.targets = daemon.hello.minor >= 18;
            mouse.selects = daemon.hello.minor >= 20;
            mouse.moves_tabs = daemon.hello.minor >= twyx_protocol::client::TABS_MINOR;
            keymap.reset();
            known(&mut panes, &daemon.hello.panes);
            views.clear();
            // The new daemon's snapshots get a fresh chance to be read.
            unreadable = Unreadable::default();
            // The new daemon adopts the panes and keeps the leaves; this
            // client's own focus goes back to it.
            if let Some(leaf) = follow.leaf {
                let _ = daemon.outgoing.send(ToDaemon::FocusLeaf { leaf });
            }
            if lost_at.elapsed() < TYPED_KEPT {
                for event in unsent {
                    let _ = daemon.outgoing.send(ToDaemon::Input(event));
                }
            }
            follow = Follow {
                had_panes: follow.had_panes,
                asked: true,
                first: follow.first,
                ..Follow::default()
            };
            continue;
        }

        if follow.is_empty() {
            // The last pane closed: the client has nothing left to show.
            if follow.had_panes {
                if workspaces.view.is_none() {
                    return Ok(());
                }
                follow.had_panes = false;
                follow.asked = true;
                apply!(workspaces.go_home());
                continue;
            }
            if !follow.asked && !workspaces.waits() {
                follow.asked = true;
                first_pane_pending = true;
                let first = follow.first.is_some()
                    && follow.workspace.as_ref().map(|shown| shown.workspace) == follow.first;
                let _ = daemon.outgoing.send(ToDaemon::NewPane {
                    launch: Launch::Shell,
                    // Elsewhere the daemon starts it in the workspace's directory.
                    cwd: if first {
                        working_directory()
                    } else {
                        String::new()
                    },
                    place: Place::NewTab,
                    history: true,
                });
            }
        } else if follow.workspace.is_some() {
            follow.had_panes = true;
            first_pane_pending = false;
            for event in early.take(Instant::now()) {
                let _ = daemon.outgoing.send(ToDaemon::Input(event));
            }
        }
        follow.shown = follow.focused_pane();
        dirty |= workspaces.refresh(follow.workspace.as_ref(), follow.leaf, &panes);
        away = workspaces.away();
        agent_seen |= workspaces
            .overview
            .iter()
            .flat_map(|overview| &overview.workspaces)
            .flat_map(|workspace| &workspace.panes)
            .any(|pane| pane.agent.is_some());
        // A narrow screen has no room beside the panes.
        let docked = !narrow(size.0)
            && sidebar_choice.unwrap_or(agent_seen && size.0 >= twyx_core::tuning::SIDEBAR_COLS);
        if docked != workspaces.docked {
            workspaces.docked = docked;
            dirty = true;
            screen.emitter.invalidate();
            let _ = daemon
                .outgoing
                .send(resized(size, docked, daemon.hello.minor));
        }
        let sidebar_shown = workspaces.docked || keymap.mode() == Mode::Workspace;
        if sidebar_shown != sidebar_told {
            sidebar_told = sidebar_shown;
            let _ = daemon.outgoing.send(ToDaemon::ShowSidebar {
                shown: sidebar_shown,
            });
            workspaces.sidebar_shows(sidebar_shown);
        }

        if let Some(reloaded) = watch.poll() {
            dirty = true;
            match reloaded {
                Ok(config) => {
                    notice = config.notice();
                    keymap = config.keymap;
                    mouse.notch = config.scroll_lines;
                    native_clipboard = config.native_clipboard;
                    screen.retheme(config.theme);
                    screen.emitter.invalidate();
                    let effect = workspaces.machines(&config.machines);
                    links.keep(&config.machines);
                    apply!(effect);
                }
                // A bad file keeps the last good config.
                Err(error) => notice = Some(error.brief()),
            }
        }

        // Copy mode the keymap left without saying so closes in the pane, so
        // no pane stays in a copy mode the user can no longer see or leave.
        if copy_open && keymap.mode() != Mode::Copy {
            copy_open = false;
            let _ = daemon.outgoing.send(ToDaemon::Copy(CopyAction::Exit));
        }

        for request in reviews.wanted(&follow.shown_reviews(), workspaces.overview.as_ref()) {
            let _ = daemon.outgoing.send(request);
        }
        for request in documents.wanted(&follow.shown_documents()) {
            let _ = daemon.outgoing.send(request);
        }

        // A burst of terminal events is handled whole, up to BATCH of them,
        // before the screen is drawn again.
        let burst = !from_terminal.is_empty() && batched < BATCH;
        if !burst {
            batched = 0;
        }
        if dirty && !burst {
            dirty = false;
            if let Some(open) = &mut overlay {
                open.fit(size.0, size.1);
            }
            let grid = scene!().compose();
            screen.emitter.draw(&grid)?;
            let focused_title = follow
                .shown
                .and_then(|pane| views.get(&pane))
                .map(|view| view.title.clone())
                .unwrap_or_default();
            screen.set_title(&focused_title)?;
        }

        // A drag held past a pane's edge scrolls it at a steady rate.
        for action in mouse.tick(Instant::now()) {
            if let Action::Send(request) = action {
                let _ = daemon.outgoing.send(request);
            }
        }
        let tick = mouse
            .next_scroll()
            .map_or(twyx_core::tuning::CLIENT_TICK, |due| {
                due.saturating_duration_since(Instant::now())
                    .min(twyx_core::tuning::CLIENT_TICK)
            });
        let woken = match from_terminal.pop_front() {
            Some(woken) => woken,
            None => match wake.recv_timeout(tick) {
                Ok(Wake::Daemon(Some(message))) => {
                    heard.push_back((None, News::Message(message)));
                    continue;
                }
                Ok(Wake::Machine(event)) => {
                    if links.current(&event) {
                        heard.push_back((Some(event.machine), event.news));
                    }
                    continue;
                }
                Ok(Wake::Daemon(None)) => {
                    gone = true;
                    continue;
                }
                Ok(woken) => woken,
                Err(_) => continue,
            },
        };
        batched += 1;
        let (reader::Incoming { event, base }, at) = match woken {
            Wake::Terminal(incoming, at) => (incoming, at),
            Wake::TerminalEnded(error) => return screen.ended(error),
            Wake::Signal(signal) => match screen.signal(signal)? {
                Some(event) => (event.into(), Instant::now()),
                None if screen.leaving => return Ok(()),
                None => continue,
            },
            Wake::Report(report) => {
                if let Some(colours) = screen.report(report)? {
                    dirty = true;
                    if let Some(colours) = colours {
                        let _ = daemon.outgoing.send(ToDaemon::Colours(colours));
                    }
                }
                continue;
            }
            // This machine's daemon is back while another is in view.
            Wake::Reconnected(Ok(mut parts)) => {
                forward(&mut parts, &wake_tx);
                workspaces.connected(&None, parts);
                dirty = true;
                continue;
            }
            Wake::Reconnected(Err(_)) => {
                reconnect(paths, size, None, &wake_tx);
                continue;
            }
            // The loop took these above.
            Wake::Daemon(_) | Wake::Machine(_) => continue,
        };
        if event == Event::FocusGained {
            screen.focus_gained()?;
        }
        // A key marks the screen for drawing only once something takes it,
        // and the mouse only once it changes what the client draws.
        if !matches!(event, Event::Key(_) | Event::Mouse(_)) {
            dirty = true;
        }
        if matches!(event, Event::Key(_) | Event::Mouse(_) | Event::Paste(_))
            && let Some(present) = workspaces.touched(daemon.hello.minor)
        {
            let _ = daemon.outgoing.send(present);
        }
        // A click in an overlay is the key it stands for, pressed and let
        // go.
        let event = match event {
            Event::Mouse(mouse) if overlay.is_some() => {
                if mouse.kind != MouseEventKind::Down(MouseButton::Left) {
                    continue;
                }
                let mut open = overlay.take();
                let read_at = at;
                let at = ratatui::layout::Position::new(mouse.column, mouse.row);
                let chord = open.as_mut().and_then(|open| open.click(&scene!(), at));
                overlay = open;
                let Some(key) = chord.and_then(input::pressed) else {
                    continue;
                };
                let release = reader::Incoming {
                    event: Event::Key(crossterm::event::KeyEvent {
                        kind: crossterm::event::KeyEventKind::Release,
                        ..key
                    }),
                    base: None,
                };
                from_terminal.push_front(Wake::Terminal(release, read_at));
                Event::Key(key)
            }
            event => event,
        };
        match event {
            Event::Resize(new_cols, new_rows) => {
                size = (new_cols.max(2), new_rows.max(1 + CHROME_ROWS));
                screen.emitter.invalidate();
                let _ = daemon
                    .outgoing
                    .send(resized(size, workspaces.docked, daemon.hello.minor));
            }
            Event::Key(key) => {
                let Some(event) = input::key_event(key, base).map(InputEvent::Key) else {
                    continue;
                };
                let InputEvent::Key(pressed) = &event else {
                    continue;
                };
                let (code, mods, chord) = (pressed.code, pressed.mods, pressed.chord());
                match held.next(pressed, at) {
                    // A repeat or release of a key twyx took is twyx's.
                    Next::Drop => continue,
                    // A release goes to the pane that took the press, while
                    // that pane has the focus.
                    Next::Pane(pane) => {
                        if follow.shown == Some(pane) {
                            let _ = daemon.outgoing.send(ToDaemon::Input(event));
                        }
                        continue;
                    }
                    Next::Press => {}
                }
                dirty = true;
                workspaces.message = None;
                if let (Some(guard), Some(chord)) = (unasked.as_mut(), chord) {
                    let keys = match &overlay {
                        Some(Overlay::Dialog(Dialog::Confirm { keys, .. })) => {
                            keys.iter().map(|(key, _)| *key).collect()
                        }
                        _ => Vec::new(),
                    };
                    let answers = guard.answers(&chord, &keys, at);
                    unasked = None;
                    if !answers && overlay.is_some() {
                        overlay = None;
                        workspaces.message = Some(offer_left(&keymap));
                    }
                }
                let mode_before = keymap.mode();
                let had_overlay = overlay.is_some();
                // Where the press goes; what twyx takes, it takes once
                // unless found otherwise below.
                let mut route = Route::Once;
                let command = if let Some(open) = &mut overlay {
                    let Some(chord) = chord else {
                        continue;
                    };
                    let mut open = open.clone();
                    let outcome = open.key(&scene!(), chord);
                    overlay = Some(open);
                    // Holding a key repeats it in an overlay that stays,
                    // never into whatever a closing overlay opens.
                    if matches!(outcome, OverlayOutcome::Stay) {
                        route = Route::Again;
                    }
                    match outcome {
                        OverlayOutcome::Stay => None,
                        OverlayOutcome::Close => {
                            overlay = None;
                            None
                        }
                        OverlayOutcome::Prompted { purpose, text } => {
                            overlay = None;
                            apply!(workspaces.prompted(purpose, text));
                            None
                        }
                        OverlayOutcome::Submitted { purpose, values } => {
                            overlay = None;
                            apply!(workspaces.submitted(purpose, values));
                            None
                        }
                        OverlayOutcome::Check { worktree, key } => {
                            let effect = workspaces.check(worktree, key);
                            if effect.close {
                                overlay = None;
                            }
                            apply!(effect);
                            None
                        }
                        OverlayOutcome::Landing { worktree, key } => {
                            let effect = workspaces.land(worktree, key, default_agent.as_deref());
                            if effect.close {
                                overlay = None;
                            }
                            apply!(effect);
                            None
                        }
                        OverlayOutcome::Inbox { machine, key } => {
                            let effect = workspaces.inbox(&machine, key);
                            if effect.close {
                                overlay = None;
                            }
                            apply!(effect);
                            None
                        }
                        OverlayOutcome::Confirmed {
                            purpose: Purpose::Integrations,
                            ..
                        } => {
                            overlay = None;
                            workspaces.message = Some(twyx_protocol::offers::install(paths));
                            None
                        }
                        OverlayOutcome::Confirmed { purpose, key } => {
                            overlay = None;
                            apply!(workspaces.confirmed(purpose, key));
                            None
                        }
                        OverlayOutcome::Send(request) => {
                            if matches!(request, ToDaemon::OpenInEditor { .. }) {
                                overlay = None;
                            }
                            let _ = daemon.outgoing.send(request);
                            None
                        }
                        OverlayOutcome::Choose(choice) => {
                            overlay = None;
                            match choice {
                                Choice::Command(command) => Some(command),
                                choice => {
                                    apply!(workspaces.choose(choice));
                                    None
                                }
                            }
                        }
                    }
                } else {
                    let before = keymap.mode();
                    let outcome = match chord {
                        Some(chord) => keymap.press(chord),
                        // A release goes to the pane only outside the modes.
                        None if keymap.mode() == Mode::Normal => Outcome::ToPane,
                        None => Outcome::Consumed,
                    };
                    // Copy mode lives in the pane's holder; it opens and closes
                    // with the keymap's copy mode.
                    let after = keymap.mode();
                    if before != after && (before == Mode::Copy || after == Mode::Copy) {
                        let action = if after == Mode::Copy {
                            CopyAction::Enter
                        } else {
                            CopyAction::Exit
                        };
                        copy_open = after == Mode::Copy;
                        let _ = daemon.outgoing.send(ToDaemon::Copy(action));
                    }
                    if before != after && after == Mode::Workspace {
                        workspaces.focus_current();
                    }
                    match outcome {
                        // A document leaf takes its keys itself.
                        Outcome::ToPane
                            if follow.focused_document().is_some() && chord.is_some() =>
                        {
                            route = Route::Again;
                            let (Some(leaf), Some(chord)) = (follow.focused_document(), chord)
                            else {
                                continue;
                            };
                            let key = documents.key(leaf, chord);
                            match &key {
                                DocKey::Send(request) => {
                                    let _ = daemon.outgoing.send(request.clone());
                                }
                                DocKey::Browse(address) => {
                                    workspaces.message = Some(browse(screen, address)?);
                                }
                                DocKey::Notice(notice) => {
                                    workspaces.message = Some(notice.clone());
                                }
                                _ => {
                                    let scene = scene!();
                                    if let (Some(placed), Some(shown)) = (
                                        scene.placed().into_iter().find(|p| p.leaf.id == leaf),
                                        documents.shown.get(&leaf),
                                    ) {
                                        let laid = document::lay(
                                            &shown.document,
                                            document::text_width(placed.inner.width),
                                        );
                                        tops.apply(leaf, &key, &laid, placed.inner.height);
                                    }
                                }
                            }
                            None
                        }
                        // A review leaf takes its keys itself.
                        Outcome::ToPane => match (follow.focused_review(), chord) {
                            (Some((leaf, worktree)), Some(chord)) => {
                                route = Route::Again;
                                match reviews.key(leaf, worktree, chord) {
                                    Some(ReviewAction::Send(request)) => {
                                        let _ = daemon.outgoing.send(request);
                                    }
                                    Some(
                                        action @ (ReviewAction::Note { .. }
                                        | ReviewAction::Reviewer
                                        | ReviewAction::EditNote { .. }
                                        | ReviewAction::Commit
                                        | ReviewAction::Push
                                        | ReviewAction::PullRequest),
                                    ) => {
                                        overlay = action
                                            .dialog(worktree, default_agent.as_deref())
                                            .map(Overlay::Dialog);
                                    }
                                    Some(ReviewAction::SendNotes) => {
                                        let agents = follow
                                            .workspace
                                            .iter()
                                            .flat_map(|workspace| &workspace.tabs)
                                            .flat_map(|tab| tab.layout.panes())
                                            .filter_map(|pane| panes.get(&pane.raw()));
                                        overlay =
                                            twyx_protocol::review::notes_target(worktree, agents)
                                                .map(Overlay::Dialog);
                                        if overlay.is_none() {
                                            workspaces.message =
                                                Some("no agent runs in this workspace".to_owned());
                                        }
                                    }
                                    None => {}
                                }
                                dirty = true;
                                None
                            }
                            (Some(_), None) => None,
                            (None, _) => {
                                route = follow.shown.map_or(Route::Focused, Route::Pane);
                                if follow.had_panes {
                                    let _ = daemon.outgoing.send(ToDaemon::Input(event));
                                } else {
                                    early.push(event, at);
                                }
                                None
                            }
                        },
                        Outcome::Consumed => None,
                        Outcome::Run(command) => Some(command),
                    }
                };
                match command {
                    None => {}
                    Some(Command::Detach) => return Ok(()),
                    Some(Command::Palette) => {
                        keymap.reset();
                        overlay = Some(Overlay::palette());
                    }
                    Some(Command::Help) => {
                        keymap.reset();
                        overlay = Some(Overlay::Keys { scroll: 0 });
                    }
                    Some(Command::Resume) => {
                        keymap.reset();
                        let focused = follow.shown.and_then(|pane| panes.get(&pane));
                        match twyx_protocol::offers::resume_offer(
                            focused,
                            follow.workspace.as_ref(),
                            &panes,
                        ) {
                            Ok(offer) => overlay = Some(Overlay::Dialog(offer)),
                            Err(why) => workspaces.message = Some(why),
                        }
                    }
                    Some(Command::NewTask) => {
                        keymap.reset();
                        apply!(
                            workspaces
                                .new_task(follow.workspace.as_ref(), default_agent.as_deref())
                        );
                    }
                    Some(Command::NewLoop) => {
                        keymap.reset();
                        apply!(
                            workspaces
                                .new_loop(follow.workspace.as_ref(), default_agent.as_deref())
                        );
                    }
                    Some(Command::Checks) => {
                        keymap.reset();
                        match follow
                            .workspace
                            .as_ref()
                            .and_then(|shown| shown.worktree.as_ref())
                            .map(|worktree| worktree.worktree)
                        {
                            Some(worktree) => {
                                let _ = daemon.outgoing.send(ToDaemon::Checks { worktree });
                                overlay = Some(Overlay::Checks {
                                    worktree,
                                    selected: 0,
                                });
                            }
                            None => workspaces.message = Some("not in a Git worktree".to_owned()),
                        }
                    }
                    Some(Command::Landing) => {
                        keymap.reset();
                        match follow
                            .workspace
                            .as_ref()
                            .and_then(|shown| shown.worktree.as_ref())
                        {
                            Some(shown) => apply!(Effect {
                                landing: Some(shown.worktree),
                                ..Effect::default()
                            }),
                            None => workspaces.message = Some("not in a Git worktree".to_owned()),
                        }
                    }
                    Some(Command::OpenFile | Command::FindInFiles) => {
                        keymap.reset();
                        match follow.workspace.as_ref().map(|shown| shown.workspace) {
                            Some(workspace) if command == Some(Command::OpenFile) => {
                                let _ = daemon.outgoing.send(ToDaemon::Files { workspace });
                                overlay =
                                    Some(Overlay::Picker(twyx_protocol::palette::Picker::files()));
                            }
                            Some(workspace) => {
                                overlay = Some(Overlay::Find(twyx_protocol::files::Finder::new(
                                    workspace,
                                )));
                            }
                            None => {}
                        }
                    }
                    Some(Command::Files) => {
                        keymap.reset();
                        workspaces.message = Some(
                            "the file tree is in the desktop app; ctrl-g o opens a file".to_owned(),
                        );
                    }
                    Some(Command::Inbox) => {
                        keymap.reset();
                        if workspaces.inbox.is_empty() {
                            workspaces.message = Some("the inbox is empty".to_owned());
                        } else {
                            overlay = Some(Overlay::Inbox { selected: 0 });
                        }
                    }
                    Some(Command::Integrations) => {
                        keymap.reset();
                        match twyx_protocol::offers::integrations_offer(paths) {
                            // They go into the agents' files on this machine.
                            _ if workspaces.view.is_some() => {
                                workspaces.message =
                                    Some("this installs on this machine; show it first".to_owned());
                            }
                            Ok(offer) => overlay = Some(Overlay::Dialog(offer)),
                            Err(why) => workspaces.message = Some(why),
                        }
                    }
                    Some(command @ (Command::CopySearch | Command::CopySearchBack)) => {
                        overlay = Some(Overlay::Dialog(Workspaces::copy_search(
                            command == Command::CopySearchBack,
                            daemon.hello.minor,
                        )));
                    }
                    Some(Command::CopyYank) => {
                        // The holder leaves copy mode once it has copied.
                        let _ = daemon.outgoing.send(ToDaemon::Copy(CopyAction::Yank));
                        copy_open = false;
                        keymap.reset();
                    }
                    Some(Command::RenameTab) => {
                        keymap.reset();
                        overlay = Workspaces::rename_tab(follow.workspace.as_ref(), follow.tab)
                            .map(Overlay::Dialog);
                    }
                    // On a narrow screen the sidebar is workspace mode's, over the pane.
                    Some(Command::ToggleSidebar) if narrow(size.0) => {
                        if mode_before == Mode::Workspace {
                            keymap.reset();
                        } else {
                            keymap.open(Mode::Workspace);
                            workspaces.focus_current();
                        }
                    }
                    Some(
                        command @ (Command::ToggleSidebar
                        | Command::Switcher
                        | Command::SidebarUp
                        | Command::SidebarDown
                        | Command::SidebarOpen
                        | Command::NextWorkspace
                        | Command::PreviousWorkspace
                        | Command::NewWorktree
                        | Command::RemoveWorktree
                        | Command::SetupWorktree
                        | Command::OpenProject),
                    ) => {
                        let in_mode = keymap.mode() == Mode::Workspace;
                        apply!(workspaces.command(command, in_mode, follow.workspace.as_ref()));
                    }
                    // The client's own history and sidebar order.
                    Some(
                        command @ (Command::LastPane
                        | Command::LastTab
                        | Command::LastWorkspace
                        | Command::GoToWorkspace(_)),
                    ) => {
                        apply!(workspaces.command(command, false, follow.workspace.as_ref()));
                    }
                    Some(Command::Run(index)) => {
                        let focused = follow.shown.and_then(|pane| panes.get(&pane));
                        if let Some(run) = keymap.run(index) {
                            let _ = daemon.outgoing.send(twyx_protocol::client::run_request(
                                run,
                                focused,
                                daemon.hello.minor,
                            ));
                        }
                    }
                    Some(command) => {
                        let focused = follow.shown.and_then(|pane| panes.get(&pane));
                        if let Some(request) = request(command, focused, daemon.hello.minor) {
                            let _ = daemon.outgoing.send(request);
                        } else if let Some(note) =
                            twyx_protocol::client::too_old(command, daemon.hello.minor)
                        {
                            workspaces.message = Some(note.to_owned());
                        }
                    }
                }
                // A key held in a mode that stays, such as resize or copy
                // mode, does its work again on each repeat.
                if route == Route::Once
                    && !had_overlay
                    && overlay.is_none()
                    && mode_before != Mode::Normal
                    && keymap.mode() == mode_before
                {
                    route = Route::Again;
                }
                // So does a key without the prefix that moves or resizes.
                if route == Route::Once
                    && !had_overlay
                    && overlay.is_none()
                    && mode_before == Mode::Normal
                    && keymap.mode() == Mode::Normal
                    && command.is_some_and(|command| !command.ends_mode())
                {
                    route = Route::Again;
                }
                held.pressed(code, mods, route, at);
            }
            Event::Mouse(event) => {
                let motion = is_motion(event.kind);
                // A click on a sidebar row shows what it stands for.
                if let Some(area) = scene!().sidebar_area()
                    && event.column < area.right()
                    && event.row >= area.y
                {
                    let cursor = (keymap.mode() == Mode::Workspace).then_some(workspaces.cursor);
                    dirty |= !motion;
                    if event.kind == MouseEventKind::Down(MouseButton::Left)
                        && let Some(row) =
                            Sidebar::row_at(workspaces.rows.len(), cursor, area, event.row)
                    {
                        if workspaces.rows[row].target.is_some() {
                            workspaces.cursor = row;
                        }
                        keymap.reset();
                        apply!(workspaces.open(row));
                    }
                    continue;
                }
                let (actions, changed) = mouse.take(&scene!(), event);
                dirty |= changed;
                for action in actions {
                    // Focus leaving a pane in copy mode closes copy mode there.
                    if keymap.mode() == Mode::Copy
                        && matches!(action, Action::Send(ToDaemon::FocusLeaf { .. }))
                    {
                        let _ = daemon.outgoing.send(ToDaemon::Copy(CopyAction::Exit));
                        copy_open = false;
                        keymap.reset();
                    }
                    match action {
                        Action::OpenCopy => {
                            keymap.open(Mode::Copy);
                            copy_open = true;
                        }
                        Action::Send(request) => {
                            let _ = daemon.outgoing.send(request);
                        }
                        Action::Copy(text) => {
                            copy(screen, &text, native_clipboard)?;
                            workspaces.message = Some(crate::clipboard::copied_note(&text));
                        }
                        Action::Open { pane, target } => {
                            if let Some(note) =
                                open_target(screen, &daemon, pane, target, native_clipboard)?
                            {
                                workspaces.message = Some(note);
                            }
                        }
                        Action::Note(note) => workspaces.message = Some(note),
                    }
                }
            }
            Event::Paste(text) => {
                // A paste is for the pane, not for an offer nobody asked for.
                if unasked.take().is_some() && overlay.is_some() {
                    overlay = None;
                    workspaces.message = Some(offer_left(&keymap));
                }
                // A paste past what one message carries is cut, and says so.
                let (text, cut) = capped(text);
                if cut {
                    workspaces.message = Some(paste_cut_notice());
                }
                match &mut overlay {
                    Some(open) => open.paste(&text),
                    None if follow.had_panes => {
                        let _ = daemon
                            .outgoing
                            .send(ToDaemon::Input(InputEvent::Paste(text)));
                    }
                    None => early.push(InputEvent::Paste(text), at),
                }
            }
            other => {
                if let Some(event) = input::to_input(other) {
                    if let InputEvent::Focus(focused) = event {
                        workspaces.focus_is(focused);
                    }
                    let _ = daemon.outgoing.send(ToDaemon::Input(event));
                }
            }
        }
    }
}

/// Keys and pastes typed before the client had a pane, as on a workspace
/// whose first pane is still starting: the daemon has nothing to give them
/// to, so they wait here for the pane.
#[derive(Default)]
struct Early {
    events: Vec<InputEvent>,
    /// When the first of them was read.
    since: Option<Instant>,
}

impl Early {
    fn push(&mut self, event: InputEvent, at: Instant) {
        if self.events.len() < TYPED_LIMIT {
            self.since.get_or_insert(at);
            self.events.push(event);
        }
    }

    /// What waited, in order; nothing when it waited too long to still be
    /// meant.
    fn take(&mut self, now: Instant) -> Vec<InputEvent> {
        let since = self.since.take();
        let events = std::mem::take(&mut self.events);
        match since {
            Some(since) if now.saturating_duration_since(since) >= TYPED_KEPT => Vec::new(),
            _ => events,
        }
    }
}

/// The most keys and pastes kept while no daemon answers.
const TYPED_LIMIT: usize = 1024;

/// How long typing waits for a daemon to answer before it is dropped.
const TYPED_KEPT: Duration = Duration::from_secs(3);

/// Where the offer of the agent integrations is once typing closed it.
fn offer_left(keymap: &twyx_core::keys::Keymap) -> String {
    match keymap.keys_for(Command::Palette) {
        Some(keys) => format!("the agent integrations are in the palette, {keys}"),
        None => "the agent integrations are in the palette".to_owned(),
    }
}

/// A terminal that reports no size is not one twyx can lay out; fall back to
/// the usual 80 by 24 rather than creating a one cell pane.
fn clamp_size((cols, rows): (u16, u16)) -> (u16, u16) {
    if cols == 0 || rows == 0 {
        (80, 24)
    } else {
        (cols, rows)
    }
}

fn working_directory() -> String {
    std::env::current_dir()
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_else(|_| "/".to_owned())
}

/// Opens an address the reader agreed to in this machine's browser; over
/// SSH, or without an opener, puts it on the outer terminal's clipboard.
fn browse(screen: &mut Screen, address: &str) -> Result<String> {
    if !crate::clipboard::over_ssh(|name| std::env::var_os(name)) {
        let program = crate::opener::program(cfg!(target_os = "macos"));
        if crate::opener::spawn(program, address) {
            return Ok(format!("opened {address}"));
        }
    }
    screen.write(&crate::clipboard::osc52(address))?;
    Ok(format!("copied {address}"))
}

/// Opens what a modifier-click found: a URL with this machine's opener,
/// or on the clipboard over SSH; a path in the editor of the pane's
/// workspace, through the daemon, found from where the pane is (client
/// protocol minor 20), or from the workspace's directory with an older
/// daemon. Returns what the status bar says.
fn open_target(
    screen: &mut Screen,
    daemon: &client::Parts,
    pane: u64,
    target: twyx_core::links::Target,
    native: bool,
) -> Result<Option<String>> {
    use crate::opener::UrlAction;
    use twyx_core::links::Target;
    let url = match target {
        Target::Path { path, line, .. } => {
            let request = if daemon.hello.minor >= 20 {
                ToDaemon::OpenPathFrom { pane, path, line }
            } else {
                ToDaemon::OpenInEditor { path, line }
            };
            let _ = daemon.outgoing.send(request);
            return Ok(None);
        }
        Target::Url(url) => url,
    };
    let action = crate::opener::url_action(
        &url,
        |name| std::env::var_os(name),
        cfg!(target_os = "macos"),
    );
    let why = match action {
        UrlAction::Open(program) if crate::opener::spawn(program, &url) => {
            return Ok(Some(format!("opened {url}")));
        }
        UrlAction::Open(program) => format!("no {program} to open it with"),
        UrlAction::Copy(why) => why.to_owned(),
    };
    copy(screen, &url, native)?;
    Ok(Some(format!("copied {url}: {why}")))
}

/// Puts text on the clipboard: through the outer terminal, and on this
/// machine with its own tool too unless the config turned that off.
fn copy(screen: &mut Screen, text: &str, native: bool) -> Result<()> {
    screen.write(&crate::clipboard::osc52(text))?;
    if native {
        crate::clipboard::copy_natively(text);
    }
    Ok(())
}

/// The outer terminal, from raw mode to the restored screen.
pub struct Screen {
    pub emitter: Emitter<BufWriter<Out>>,
    capabilities: Capabilities,
    /// The terminal, for the reader.
    tty: std::fs::File,
    /// What the probe read, for the reader to find the keys in.
    typed: Vec<u8>,
    /// The theme on this terminal's paper.
    pen: Pen,
    /// What the terminal said its paper and ink are, for a theme reload.
    paper: (Option<Rgb>, Option<Rgb>, Depth),
    /// The `[theme]` the pen follows.
    theme: ThemeConfig,
    /// When to ask the terminal for its colours again.
    recolour: crate::recolour::Recolour,
    /// Tells the reader that answers to the client's queries may come.
    expect: reader::Expect,
    active: bool,
    /// Whether the terminal is gone, so nothing more is written to it.
    hung_up: bool,
    /// Whether a signal asked the client to end.
    leaving: bool,
    /// The window title twyx last set; empty when it set none since it
    /// took the terminal.
    title: String,
    /// The client took the terminal again on its own after a stop it made,
    /// so the continue signal that follows has nothing left to do.
    resumed: bool,
    /// How the terminal takes a notification, if it does.
    notice: Option<crate::notify::Form>,
}

impl std::fmt::Debug for Screen {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Screen")
            .field("capabilities", &self.capabilities)
            .field("active", &self.active)
            .field("hung_up", &self.hung_up)
            .finish()
    }
}

impl Screen {
    /// The terminal's paper and ink for the panes' programs to read, when
    /// the terminal said both.
    fn pane_colours(&self) -> Option<twyx_protocol::holder::PaneColours> {
        let (Some(paper), Some(ink), _) = self.paper else {
            return None;
        };
        Some(twyx_protocol::holder::PaneColours {
            paper: [paper.r, paper.g, paper.b],
            ink: [ink.r, ink.g, ink.b],
        })
    }

    /// Takes the terminal; from raw mode on, signals go to `on_signal`.
    fn start(
        theme: ThemeConfig,
        on_signal: impl FnMut(Signal) -> bool + Send + 'static,
    ) -> Result<Self> {
        let tty = terminal::open().context("open the terminal")?;
        terminal::enter(&tty).context("enter raw mode")?;
        let screen = tty
            .try_clone()
            .map_err(anyhow::Error::from)
            .and_then(|tty| terminal::watch_signals(tty, on_signal).map_err(anyhow::Error::from))
            .context("watch for signals")
            .and_then(|()| Self::take(theme, tty));
        if screen.is_err() {
            terminal::restore(true);
        }
        screen
    }

    /// Asks the terminal what it can do and takes its screen, once in raw
    /// mode.
    fn take(theme: ThemeConfig, tty: std::fs::File) -> Result<Self> {
        let (answers, typed) = tty
            .try_clone()
            .map_err(anyhow::Error::from)
            .and_then(|mut tty| probe::interrogate(&mut tty))
            .unwrap_or_default();
        let capabilities = answers.capabilities();
        let depth = if answers.truecolor {
            Depth::Truecolor
        } else {
            Depth::Palette256
        };
        let pen = Pen::on_paper(theme.resolve(answers.paper, answers.ink), depth);
        let stale = answers.kitty_keyboard.is_some_and(|flags| flags != 0);
        terminal::take_screen(capabilities.kitty_keyboard, stale).context("set up the screen")?;

        Ok(Self {
            // A frame goes out in few writes.
            emitter: Emitter::new(BufWriter::with_capacity(64 << 10, Out), capabilities),
            capabilities,
            tty,
            typed,
            pen,
            paper: (answers.paper, answers.ink, depth),
            theme,
            recolour: crate::recolour::Recolour::new(twyx_core::tuning::RECOLOUR_GAP),
            expect: reader::Expect::default(),
            active: true,
            hung_up: false,
            leaving: false,
            title: String::new(),
            resumed: false,
            notice: crate::notify::Form::of(
                answers.name.as_deref(),
                std::env::var("TERM_PROGRAM").ok().as_deref(),
                std::env::var_os("TMUX").is_some(),
            ),
        })
    }

    fn retheme(&mut self, theme: ThemeConfig) {
        let (paper, ink, depth) = self.paper;
        self.theme = theme;
        self.pen = Pen::on_paper(theme.resolve(paper, ink), depth);
    }

    /// Acts on an answer or report from the terminal. When its colours
    /// changed, the pen follows them and the result is `Some`, with the
    /// colours for the panes when the terminal gave both.
    fn report(
        &mut self,
        report: reader::Report,
    ) -> Result<Option<Option<twyx_protocol::holder::PaneColours>>> {
        match self.recolour.report(report, Instant::now()) {
            crate::recolour::Next::Ask => self.ask_colours().map(|()| None),
            crate::recolour::Next::Nothing => Ok(None),
            crate::recolour::Next::Colours { paper, ink } => {
                let (old_paper, old_ink, depth) = self.paper;
                let ink = ink.or(old_ink);
                if (Some(paper), ink) == (old_paper, old_ink) {
                    return Ok(None);
                }
                self.paper = (Some(paper), ink, depth);
                self.retheme(self.theme);
                self.emitter.invalidate();
                Ok(Some(self.pane_colours()))
            }
        }
    }

    /// Asks the terminal for its colours as it gets the focus back, when
    /// it does not report its scheme changes itself.
    fn focus_gained(&mut self) -> Result<()> {
        if self.recolour.focus_gained(Instant::now()) {
            self.ask_colours()?;
        }
        Ok(())
    }

    /// Writes the colour queries; the answers come through the reader.
    fn ask_colours(&mut self) -> Result<()> {
        if !self.active || self.hung_up {
            return Ok(());
        }
        self.expect
            .until(Instant::now() + twyx_core::tuning::RECOLOUR_GAP);
        Out.write_all(probe::COLOUR_QUERIES)
            .context("ask the terminal for its colours")
    }

    fn notify(&mut self, title: &str, body: &str, sound: bool) -> Result<()> {
        if let Some(form) = self.notice {
            self.write(&form.encode(title, body))?;
        }
        if sound {
            self.write("\x07")?;
        }
        Ok(())
    }

    fn write(&mut self, bytes: &str) -> Result<()> {
        Out.write_all(bytes.as_bytes()).context("write")
    }

    /// Sets the window title, when it is not the one twyx last set.
    fn set_title(&mut self, title: &str) -> Result<()> {
        if self.title == title {
            return Ok(());
        }
        self.title = title.to_owned();
        let title: String = title.chars().filter(|c| !c.is_control()).collect();
        write!(Out, "\x1b]2;{title}\x07").context("set the title")
    }

    /// Takes the terminal again after a stop: raw mode and the screen, the
    /// whole frame, and the title and cursor shape, which the shell may
    /// have changed in the meantime.
    fn take_again(&mut self) -> Result<Option<Event>> {
        terminal::resume(self.capabilities.kitty_keyboard).context("take the terminal again")?;
        self.emitter.forget_terminal();
        self.title.clear();
        // Its colours may have changed while it was given back.
        self.ask_colours()?;
        Ok(Some(Self::size_event()))
    }

    /// What a signal means for the client: an event to handle, or none.
    /// A signal that ends the client sets `leaving`.
    fn signal(&mut self, signal: Signal) -> Result<Option<Event>> {
        match signal {
            Signal::Resize => Ok(Some(Self::size_event())),
            Signal::Exit { hangup } => {
                self.hung_up |= hangup;
                self.leaving = true;
                Ok(None)
            }
            Signal::Suspend => {
                let _ = self.emitter.leave();
                terminal::suspend();
                terminal::stop_process();
                // The stop returns once the process continues, before the
                // continue signal is handled: the terminal is taken again
                // now, so no frame is drawn on the shell's screen first.
                self.resumed = true;
                self.take_again()
            }
            Signal::Continue if std::mem::take(&mut self.resumed) => Ok(None),
            // A stop twyx did not see (SIGSTOP): its shell may have put the
            // terminal back, so it is taken again and drawn whole.
            Signal::Continue => self.take_again(),
        }
    }

    /// The terminal's size now, as a resize.
    fn size_event() -> Event {
        let (cols, rows) = clamp_size(crossterm::terminal::size().unwrap_or((0, 0)));
        Event::Resize(cols, rows)
    }

    /// Ends the client once the terminal's input ended: quietly when the
    /// terminal is gone.
    fn ended(&mut self, error: std::io::Error) -> Result<()> {
        if terminal_gone(&error) {
            self.hung_up = true;
            return Ok(());
        }
        Err(error).context("read the terminal")
    }

    fn stop(&mut self) {
        if !self.active {
            return;
        }
        self.active = false;
        if !self.hung_up {
            let _ = self.emitter.leave();
        }
        terminal::restore(!self.hung_up);
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        self.stop();
    }
}

/// The choice of agent pane for a worktree's open notes: the agent panes
/// of the shown workspace, by digit.
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_was_typed_before_the_first_pane_waits_for_it_but_not_for_long() {
        let typed = |text: &str| InputEvent::Paste(text.to_owned());
        let start = Instant::now();
        let mut early = Early::default();
        early.push(typed("a"), start);
        early.push(typed("b"), start + Duration::from_millis(10));
        let now = start + Duration::from_millis(200);
        assert_eq!(early.take(now), vec![typed("a"), typed("b")]);
        assert_eq!(early.take(now), Vec::new());

        early.push(typed("c"), start);
        assert_eq!(early.take(start + TYPED_KEPT), Vec::new());
    }

    #[test]
    fn a_terminal_that_reports_no_size_falls_back_to_eighty_by_twenty_four() {
        assert_eq!(clamp_size((0, 0)), (80, 24));
        assert_eq!(clamp_size((0, 40)), (80, 24));
        assert_eq!(clamp_size((120, 0)), (80, 24));
    }

    #[test]
    fn a_paste_past_the_limit_is_cut_on_a_character_boundary() {
        let (short, cut) = capped("héllo".to_owned());
        assert_eq!((short.as_str(), cut), ("héllo", false));
        let mut long = "a".repeat(PASTE_LIMIT - 1);
        long.push('é');
        long.push_str("tail");
        let (text, cut) = capped(long);
        assert!(cut);
        assert_eq!(text.len(), PASTE_LIMIT - 1);
        assert!(text.ends_with('a'));
    }

    #[test]
    fn only_an_end_of_file_or_a_dead_terminal_means_the_terminal_is_gone() {
        let eof = std::io::Error::from(std::io::ErrorKind::UnexpectedEof);
        assert!(terminal_gone(&eof));
        assert!(terminal_gone(&rustix::io::Errno::IO.into()));
        assert!(!terminal_gone(&rustix::io::Errno::BADF.into()));
    }

    #[test]
    fn an_unreadable_pane_asks_once_for_its_screen_and_then_says_so() {
        let mut unreadable = Unreadable::default();
        assert_eq!(unreadable.failed(4, false), Unread::Ask);
        assert!(unreadable.waits(4));
        assert_eq!(unreadable.failed(4, false), Unread::Wait);
        // The full screen asked for cannot be read either.
        assert_eq!(unreadable.failed(4, true), Unread::GiveUp);
        assert!(unreadable.waits(4), "its updates are still dropped");
        // Once a full screen is read, updates count again.
        unreadable.read(4);
        assert!(!unreadable.waits(4));
        assert_eq!(unreadable.failed(4, true), Unread::Ask);
        assert!(!unreadable.waits(5));
    }

    #[test]
    fn a_real_size_is_kept() {
        assert_eq!(clamp_size((120, 40)), (120, 40));
        assert_eq!(clamp_size((1, 1)), (1, 1));
    }
}
