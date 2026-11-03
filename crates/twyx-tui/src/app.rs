//! The terminal client: one pane, the outer terminal, and the daemon between
//! them.

use std::collections::HashMap;
use std::io::Write;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use base64::Engine;
use crossterm::event::{
    self, DisableBracketedPaste, DisableFocusChange, DisableMouseCapture, EnableBracketedPaste,
    EnableFocusChange, EnableMouseCapture, Event, KeyboardEnhancementFlags, MouseButton,
    MouseEventKind, PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
};
use crossterm::terminal::{EnterAlternateScreen, LeaveAlternateScreen};
use crossterm::{execute, terminal};

use twyx_core::config::{Config, ThemeConfig};
use twyx_core::keys::{Command, Mode, Outcome};
use twyx_core::layout::{Content, LeafId};
use twyx_core::theme::Rgb;
use twyx_protocol::client::{
    FromDaemon, Launch, PaneInfo, Place, ToDaemon, WorkspaceInfo, request,
};
use twyx_protocol::grid::{Frame, Snapshot};
use twyx_protocol::holder::CopyAction;
use twyx_protocol::input::InputEvent;
use twyx_protocol::wire;

use crate::chrome::sidebar::Sidebar;
use crate::chrome::{Depth, Pen};
use crate::compositor::{CHROME_ROWS, Scene, SidebarScene, tab_area};
use crate::document::{self, DocKey, Documents, Tops};
use crate::emitter::{Capabilities, Emitter};
use crate::input;
use crate::mouse::{Action, Mouse};
use crate::overlay::{Choice, Outcome as OverlayOutcome, Overlay, Purpose};
use crate::probe;
use crate::review::Action as ReviewAction;
use twyx_protocol::connection as client;
use twyx_protocol::view::View;
use twyx_protocol::workspaces::{Effect, Workspaces};

/// Attaches the terminal client to the daemon, showing `workspace` when
/// given and else the one a new client shows.
pub fn attach(paths: &twyx_core::paths::Paths, workspace: Option<u64>) -> Result<()> {
    let config_file = paths.config.join("config.toml");
    // A bad config must not keep the user from their panes: the defaults
    // apply, and the status bar shows the error until a reload fixes it.
    let (config, config_error) = match twyx_core::config::load(&config_file) {
        Ok(config) => (config, None),
        Err(error) => (Config::default(), Some(error.brief())),
    };
    let (cols, rows) = clamp_size(terminal::size().context("read the terminal size")?);
    let (cols, rows) = (cols.max(2), rows.max(1 + CHROME_ROWS));
    let area = tab_area(cols, rows, false);
    let connection = client::attach(paths, area.0, area.1, true, workspace, ask_to_replace)?;

    let mut screen = Screen::start(config.theme)?;
    let result = run(
        paths,
        connection,
        (cols, rows),
        &mut screen,
        config,
        &config_file,
        config_error,
        workspace.is_none(),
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

/// Waits for a daemon after the last one went away, starting one if none
/// answers. The new daemon adopts the holders, so the panes are still there.
/// What wakes the client loop.
enum Wake {
    Terminal(std::io::Result<Event>),
    /// `None` once the connection is gone.
    Daemon(Option<Box<FromDaemon>>),
}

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

/// Reads terminal events on a thread of their own until the loop goes.
fn read_terminal(wake: std::sync::mpsc::Sender<Wake>) {
    std::thread::spawn(move || {
        loop {
            let event = event::read();
            let failed = event.is_err();
            if wake.send(Wake::Terminal(event)).is_err() || failed {
                return;
            }
        }
    });
}

fn reconnect(
    paths: &twyx_core::paths::Paths,
    size: (u16, u16),
    workspace: Option<u64>,
) -> Result<client::Parts> {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        // A daemon from another build that others use is kept; this client
        // cannot ask in the middle of a screen.
        let attempt = client::attach(paths, size.0, size.1, true, workspace, |_| false);
        match attempt {
            Ok(connection) => return Ok(connection.split()),
            Err(error) if Instant::now() >= deadline => {
                return Err(error.context("lost the daemon and could not start a new one"));
            }
            Err(_) => std::thread::sleep(Duration::from_millis(100)),
        }
    }
}

/// Asks the outer terminal what it can do, in raw mode for the moment of the
/// question.
pub fn probe() -> Result<probe::Answers> {
    terminal::enable_raw_mode().context("enter raw mode")?;
    let answers = probe::interrogate(&mut tty()?);
    terminal::disable_raw_mode().context("leave raw mode")?;
    answers
}

fn yes_no(value: bool) -> &'static str {
    if value { "yes" } else { "no" }
}

fn tty() -> Result<std::fs::File> {
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/tty")
        .context("open the terminal")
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
    size: (u16, u16),
    screen: &mut Screen,
    config: Config,
    config_file: &std::path::Path,
    config_error: Option<String>,
    // Whether the first workspace shown starts its first pane here; a
    // workspace opened by path starts in its own directory.
    here: bool,
) -> Result<()> {
    let mut keymap = config.keymap;
    let default_agent = config.default_agent;
    let mut watch = twyx_core::config::Watch::new(config_file);
    // The last reload's error, until a good one replaces it.
    let mut notice: Option<String> = config_error;
    let mut size = size;
    let mut daemon = connection.split();
    // One channel wakes the loop for a key or a daemon message, so neither
    // waits on a poll interval.
    let (wake_tx, wake) = std::sync::mpsc::channel::<Wake>();
    forward(&mut daemon, &wake_tx);
    read_terminal(wake_tx.clone());
    let mut from_daemon: std::collections::VecDeque<FromDaemon> = std::collections::VecDeque::new();
    let mut from_terminal: std::collections::VecDeque<Event> = std::collections::VecDeque::new();
    // The connection ended while the loop waited.
    let mut gone = false;
    let mut follow = Follow::default();
    let mut panes: HashMap<u64, PaneInfo> = HashMap::new();
    let mut views: HashMap<u64, View> = HashMap::new();
    let mut title = String::new();
    let mut client_id = daemon.hello.client;
    let known = |panes: &mut HashMap<u64, PaneInfo>, hello: &[PaneInfo]| {
        *panes = hello.iter().map(|info| (info.pane, info.clone())).collect();
    };
    known(&mut panes, &daemon.hello.panes);
    let mut dirty = true;
    let mut mouse = Mouse::default();
    // The first client to start offers the agent integrations.
    let mut overlay: Option<Overlay> = twyx_protocol::offers::first_run(paths).map(Overlay::Dialog);
    let mut workspaces = Workspaces::new(false, Some(crate::chrome::dialog::fits));
    let mut reviews = crate::review::Reviews::default();
    let mut documents = Documents::default();
    let mut tops = Tops::default();
    let _ = daemon.outgoing.send(ToDaemon::WatchOverview);
    if let Some(colours) = screen.pane_colours() {
        let _ = daemon.outgoing.send(ToDaemon::Colours(colours));
    }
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
                notice: workspaces.message.as_deref().or(notice.as_deref()),
                overview: workspaces.overview.as_ref(),
                inbox: &workspaces.inbox,
                reviews: &reviews,
                documents: &documents,
                tops: &tops,
                checks: workspaces.checks.as_ref(),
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
    // Sends an effect's requests and takes its overlay.
    macro_rules! apply {
        ($effect:expr) => {{
            let effect: Effect = $effect;
            for request in effect.requests {
                let _ = daemon.outgoing.send(request);
            }
            let opened = match effect.dialog {
                Some(dialog) => Some(Overlay::Dialog(dialog)),
                None => effect.switcher.then(Overlay::switcher),
            };
            if opened.is_some() {
                keymap.reset();
                overlay = opened;
            }
            if effect.leave {
                keymap.reset();
            }
            if effect.resized {
                screen.emitter.invalidate();
                let (cols, rows) = tab_area(size.0, size.1, workspaces.docked);
                let _ = daemon.outgoing.send(ToDaemon::Resize { cols, rows });
            }
        }};
    }

    loop {
        let mut lost = std::mem::take(&mut gone);
        while let Ok(woken) = wake.try_recv() {
            match woken {
                Wake::Daemon(Some(message)) => from_daemon.push_back(*message),
                Wake::Daemon(None) => lost = true,
                Wake::Terminal(event) => {
                    from_terminal.push_back(event.context("read a terminal event")?);
                }
            }
        }
        while let Some(message) = from_daemon.pop_front() {
            dirty = true;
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
                    let snapshot = wire::decode_body::<Snapshot>(&body)?;
                    views
                        .entry(pane)
                        .or_insert_with(|| View::new(snapshot.screen.cols, snapshot.screen.rows))
                        .apply_snapshot(snapshot);
                }
                FromDaemon::Frame { pane, body, .. } => {
                    // A frame for a pane with no snapshot yet waits for one.
                    if let Some(view) = views.get_mut(&pane) {
                        view.apply_frame(wire::decode_body::<Frame>(&body)?);
                    }
                }
                FromDaemon::Clipboard { text, .. } => {
                    let encoded = base64::engine::general_purpose::STANDARD.encode(text.as_bytes());
                    screen.write(&format!("\x1b]52;c;{encoded}\x1b\\"))?;
                }
                FromDaemon::Review(info) => reviews.answer(info),
                FromDaemon::Document(text) => documents.answer(text),
                FromDaemon::Notes { worktree, notes } => {
                    reviews.notes.insert(worktree, notes);
                }
                FromDaemon::Notify {
                    title, body, sound, ..
                } => {
                    if let Some(form) = screen.notice {
                        screen.write(&form.encode(&title, &body))?;
                    }
                    if sound {
                        screen.write("\x07")?;
                    }
                }
                FromDaemon::Unsupported { major, minor, .. } => {
                    anyhow::bail!("the daemon speaks client protocol {major}.{minor}");
                }
                // Only a first pane that could not start leaves nothing to show.
                FromDaemon::Refused { reason } if follow.is_empty() => anyhow::bail!("{reason}"),
                FromDaemon::Pane(info) => {
                    panes.insert(info.pane, info);
                }
                FromDaemon::PaneClosed { pane } => {
                    panes.remove(&pane);
                    views.remove(&pane);
                }
                FromDaemon::Welcome(_)
                | FromDaemon::Opened { .. }
                | FromDaemon::Switched { .. }
                | FromDaemon::Recipes(_)
                | FromDaemon::RecipeOpened { .. }
                | FromDaemon::RecipeTrusted { .. }
                | FromDaemon::Loops(_)
                | FromDaemon::LoopSteps { .. }
                | FromDaemon::Loop(_)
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
                | FromDaemon::Shipped(_)) => apply!(workspaces.answer(&answer)),
            }
        }

        if lost {
            let area = tab_area(size.0, size.1, workspaces.docked);
            let shown = follow.workspace.as_ref().map(|shown| shown.workspace);
            daemon = reconnect(paths, area, shown)?;
            forward(&mut daemon, &wake_tx);
            let _ = daemon.outgoing.send(ToDaemon::WatchOverview);
            if let Some(colours) = screen.pane_colours() {
                let _ = daemon.outgoing.send(ToDaemon::Colours(colours));
            }
            sidebar_told = false;
            client_id = daemon.hello.client;
            keymap.reset();
            known(&mut panes, &daemon.hello.panes);
            views.clear();
            // The new daemon adopts the panes and keeps the leaves; this
            // client's own focus goes back to it.
            if let Some(leaf) = follow.leaf {
                let _ = daemon.outgoing.send(ToDaemon::FocusLeaf { leaf });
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
                return Ok(());
            }
            if !follow.asked {
                follow.asked = true;
                let first = follow.workspace.as_ref().map(|shown| shown.workspace) == follow.first;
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
        }
        follow.shown = follow.focused_pane();
        workspaces.refresh(follow.workspace.as_ref(), follow.leaf, &panes);
        let sidebar_shown = workspaces.docked || keymap.mode() == Mode::Workspace;
        if sidebar_shown != sidebar_told {
            sidebar_told = sidebar_shown;
            let _ = daemon.outgoing.send(ToDaemon::ShowSidebar {
                shown: sidebar_shown,
            });
        }

        if let Some(reloaded) = watch.poll() {
            match reloaded {
                Ok(config) => {
                    keymap = config.keymap;
                    screen.retheme(config.theme);
                    screen.emitter.invalidate();
                    notice = None;
                }
                // A bad file keeps the last good config.
                Err(error) => notice = Some(error.brief()),
            }
            dirty = true;
        }

        for request in reviews.wanted(&follow.shown_reviews(), workspaces.overview.as_ref()) {
            let _ = daemon.outgoing.send(request);
        }
        for request in documents.wanted(&follow.shown_documents()) {
            let _ = daemon.outgoing.send(request);
        }

        if dirty {
            dirty = false;
            let grid = scene!().compose();
            screen.emitter.draw(&grid)?;
            let focused_title = follow
                .shown
                .and_then(|pane| views.get(&pane))
                .map(|view| view.title.clone())
                .unwrap_or_default();
            if focused_title != title {
                title = focused_title;
                screen.set_title(&title)?;
            }
        }

        let event = match from_terminal.pop_front() {
            Some(event) => event,
            None => match wake.recv_timeout(twyx_core::tuning::CLIENT_TICK) {
                Ok(Wake::Terminal(event)) => event.context("read a terminal event")?,
                Ok(Wake::Daemon(Some(message))) => {
                    from_daemon.push_back(*message);
                    continue;
                }
                Ok(Wake::Daemon(None)) => {
                    gone = true;
                    continue;
                }
                Err(_) => continue,
            },
        };
        dirty = true;
        match event {
            Event::Resize(new_cols, new_rows) => {
                size = (new_cols.max(2), new_rows.max(1 + CHROME_ROWS));
                screen.emitter.invalidate();
                let (cols, rows) = tab_area(size.0, size.1, workspaces.docked);
                let _ = daemon.outgoing.send(ToDaemon::Resize { cols, rows });
            }
            Event::Key(key) => {
                workspaces.message = None;
                let Some(event) = input::to_input(Event::Key(key)) else {
                    continue;
                };
                let chord = match &event {
                    InputEvent::Key(key) => key.chord(),
                    _ => None,
                };
                let command = if let Some(open) = &mut overlay {
                    let Some(chord) = chord else {
                        continue;
                    };
                    let mut open = open.clone();
                    let outcome = open.key(&scene!(), chord);
                    overlay = Some(open);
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
                        OverlayOutcome::Loop(key) => {
                            let effect = workspaces.inbox_loop(key);
                            if effect.dialog.is_some() {
                                overlay = None;
                            }
                            apply!(effect);
                            None
                        }
                        OverlayOutcome::Inbox { item, dismiss } => {
                            let _ = daemon.outgoing.send(if dismiss {
                                ToDaemon::Dismiss { item }
                            } else {
                                ToDaemon::MarkUnread { item }
                            });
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
                                    if let Some(request) = choice.request() {
                                        let _ = daemon.outgoing.send(request);
                                    }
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
                                match reviews.key(leaf, worktree, chord) {
                                    Some(ReviewAction::Send(request)) => {
                                        let _ = daemon.outgoing.send(request);
                                    }
                                    Some(
                                        action @ (ReviewAction::Note { .. }
                                        | ReviewAction::Commit
                                        | ReviewAction::Push
                                        | ReviewAction::PullRequest),
                                    ) => {
                                        overlay = action.dialog(worktree).map(Overlay::Dialog);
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
                                let _ = daemon.outgoing.send(ToDaemon::Input(event));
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
                            Ok(offer) => overlay = Some(Overlay::Dialog(offer)),
                            Err(why) => workspaces.message = Some(why),
                        }
                    }
                    Some(Command::CopySearch) => {
                        overlay = Some(Overlay::Dialog(Workspaces::copy_search()));
                    }
                    Some(Command::CopyYank) => {
                        // The holder leaves copy mode once it has copied.
                        let _ = daemon.outgoing.send(ToDaemon::Copy(CopyAction::Yank));
                        keymap.reset();
                    }
                    Some(Command::RenameTab) => {
                        keymap.reset();
                        overlay = Workspaces::rename_tab(follow.workspace.as_ref(), follow.tab)
                            .map(Overlay::Dialog);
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
                    Some(command) => {
                        let focused = follow.shown.and_then(|pane| panes.get(&pane));
                        if let Some(request) = request(command, focused) {
                            let _ = daemon.outgoing.send(request);
                        }
                    }
                }
            }
            Event::Mouse(event) => {
                if overlay.is_some() {
                    continue;
                }
                // A click on a sidebar row shows what it stands for.
                if let Some(area) = scene!().sidebar_area()
                    && event.column < area.right()
                {
                    let cursor = (keymap.mode() == Mode::Workspace).then_some(workspaces.cursor);
                    if event.kind == MouseEventKind::Down(MouseButton::Left)
                        && let Some(row) =
                            Sidebar::row_at(workspaces.rows.len(), cursor, area, event.row)
                    {
                        if let Some(request) = workspaces.open(row) {
                            workspaces.cursor = row;
                            let _ = daemon.outgoing.send(request);
                        }
                        keymap.reset();
                    }
                    continue;
                }
                let actions = mouse.handle(&scene!(), event);
                for action in actions {
                    // Focus leaving a pane in copy mode closes copy mode there.
                    if keymap.mode() == Mode::Copy
                        && matches!(action, Action::Send(ToDaemon::FocusLeaf { .. }))
                    {
                        let _ = daemon.outgoing.send(ToDaemon::Copy(CopyAction::Exit));
                        keymap.reset();
                    }
                    match action {
                        Action::OpenCopy => keymap.open(Mode::Copy),
                        Action::Send(request) => {
                            let _ = daemon.outgoing.send(request);
                        }
                        Action::Copy(text) => {
                            let encoded =
                                base64::engine::general_purpose::STANDARD.encode(text.as_bytes());
                            screen.write(&format!("\x1b]52;c;{encoded}\x1b\\"))?;
                        }
                    }
                }
            }
            Event::Paste(text) if overlay.is_some() => {
                if let Some(open) = &mut overlay {
                    open.paste(&text);
                }
            }
            other => {
                if let Some(event) = input::to_input(other) {
                    let _ = daemon.outgoing.send(ToDaemon::Input(event));
                }
            }
        }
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

/// The outer terminal, from raw mode to the restored screen.
/// Opens an address the reader agreed to in this machine's browser; over
/// SSH, or without an opener, puts it on the outer terminal's clipboard.
fn browse(screen: &mut Screen, address: &str) -> Result<String> {
    if std::env::var_os("SSH_CONNECTION").is_none() {
        let opener = if cfg!(target_os = "macos") {
            "open"
        } else {
            "xdg-open"
        };
        if let Ok(mut child) = std::process::Command::new(opener)
            .arg(address)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
        {
            std::thread::spawn(move || child.wait());
            return Ok(format!("opened {address}"));
        }
    }
    let encoded = base64::engine::general_purpose::STANDARD.encode(address.as_bytes());
    screen.write(&format!("\x1b]52;c;{encoded}\x1b\\"))?;
    Ok(format!("copied {address}"))
}

pub struct Screen {
    pub emitter: Emitter<std::io::Stdout>,
    capabilities: Capabilities,
    /// The theme on this terminal's paper.
    pen: Pen,
    /// What the terminal said its paper and ink are, for a theme reload.
    paper: (Option<Rgb>, Option<Rgb>, Depth),
    active: bool,
    /// How the terminal takes a notification, if it does.
    notice: Option<crate::notify::Form>,
}

impl std::fmt::Debug for Screen {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Screen")
            .field("capabilities", &self.capabilities)
            .field("active", &self.active)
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

    fn start(theme: ThemeConfig) -> Result<Self> {
        terminal::enable_raw_mode().context("enter raw mode")?;
        let answers = probe::interrogate(&mut tty()?).unwrap_or_default();
        let capabilities = answers.capabilities();
        let depth = if answers.truecolor {
            Depth::Truecolor
        } else {
            Depth::Palette256
        };
        let pen = Pen::on_paper(theme.resolve(answers.paper, answers.ink), depth);

        let mut stdout = std::io::stdout();
        execute!(
            stdout,
            EnterAlternateScreen,
            EnableBracketedPaste,
            EnableMouseCapture,
            EnableFocusChange
        )
        .context("set up the screen")?;
        if capabilities.kitty_keyboard {
            // Disambiguation is what makes Ctrl-I and Tab different keys.
            execute!(
                stdout,
                PushKeyboardEnhancementFlags(
                    KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES
                        | KeyboardEnhancementFlags::REPORT_EVENT_TYPES
                )
            )
            .context("ask for the kitty keyboard protocol")?;
        }

        Ok(Self {
            emitter: Emitter::new(std::io::stdout(), capabilities),
            capabilities,
            pen,
            paper: (answers.paper, answers.ink, depth),
            active: true,
            notice: crate::notify::Form::of(
                answers.name.as_deref(),
                std::env::var("TERM_PROGRAM").ok().as_deref(),
                std::env::var_os("TMUX").is_some(),
            ),
        })
    }

    fn retheme(&mut self, theme: ThemeConfig) {
        let (paper, ink, depth) = self.paper;
        self.pen = Pen::on_paper(theme.resolve(paper, ink), depth);
    }

    fn write(&mut self, bytes: &str) -> Result<()> {
        let mut stdout = std::io::stdout();
        stdout.write_all(bytes.as_bytes()).context("write")?;
        stdout.flush().context("flush")
    }

    fn set_title(&mut self, title: &str) -> Result<()> {
        let title: String = title.chars().filter(|c| !c.is_control()).collect();
        let mut stdout = std::io::stdout();
        write!(stdout, "\x1b]2;{title}\x07").context("set the title")?;
        stdout.flush().context("flush the title")
    }

    fn stop(&mut self) {
        if !self.active {
            return;
        }
        self.active = false;
        let _ = self.emitter.leave();
        let mut stdout = std::io::stdout();
        if self.capabilities.kitty_keyboard {
            let _ = execute!(stdout, PopKeyboardEnhancementFlags);
        }
        let _ = execute!(
            stdout,
            DisableFocusChange,
            DisableMouseCapture,
            DisableBracketedPaste,
            LeaveAlternateScreen
        );
        let _ = terminal::disable_raw_mode();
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
    fn a_terminal_that_reports_no_size_falls_back_to_eighty_by_twenty_four() {
        assert_eq!(clamp_size((0, 0)), (80, 24));
        assert_eq!(clamp_size((0, 40)), (80, 24));
        assert_eq!(clamp_size((120, 0)), (80, 24));
    }

    #[test]
    fn a_real_size_is_kept() {
        assert_eq!(clamp_size((120, 40)), (120, 40));
        assert_eq!(clamp_size((1, 1)), (1, 1));
    }
}
