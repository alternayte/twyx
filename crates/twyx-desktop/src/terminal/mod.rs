//! The window: the sidebar, the client's tab with every shown pane, the tab
//! bar and the status bar, drawn with GPUI, talking to the daemon.

mod chrome;
mod dialog;
mod document;
mod files;
mod lists;
mod palette;
mod review;
mod sidebar;

use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gpui::prelude::*;
use gpui::{
    AnyWindowHandle, Bounds, ClipboardItem, Context, ExternalPaths, FocusHandle, KeyDownEvent,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, PlatformInput, Point,
    Render, ScrollDelta, ScrollWheelEvent, SystemNotification, TouchPhase, Window, canvas, div,
    point, px, size,
};

use twyx_core::config::{Config, ThemeConfig, Watch};
use twyx_core::keys::{Command, Keymap, Mode, Outcome};
use twyx_core::layout::{
    Cells, Content, Drop, Fractions, Leaf, LeafId, Placed, Side, drop_at, frame_title, rule_at,
    under,
};
use twyx_core::links::Target;
use twyx_core::paths::Paths;
use twyx_core::theme::DESKTOP;
use twyx_protocol::client::{
    FromDaemon, Launch, PaneInfo, PaneState, Place, TabInfo, ToDaemon, WorkspaceInfo, leaf_name,
    request,
};
use twyx_protocol::connection::{self, Parts};
use twyx_protocol::dialog::{Answer, Dialog, Purpose};
use twyx_protocol::files::Finder;
use twyx_protocol::grid::{Frame, MouseMode, Snapshot};
use twyx_protocol::holder::{CopyAction, SelectAction, SelectUnit};
use twyx_protocol::input::{InputEvent, Modifiers, MouseAction, MouseEvent};
use twyx_protocol::lists::InboxKey;
use twyx_protocol::machines::{Event, Links, News, Trouble};
use twyx_protocol::palette::{Choice, Entry, Pick, Picker, Scope, entries};
use twyx_protocol::position::{EDGE_SCROLL, edge_lines};
use twyx_protocol::review::{Action as ReviewAction, Reviews};
use twyx_protocol::view::{Selection, View};
use twyx_protocol::wheel::{Axis, Over, Travel, Turn, Wheel};
use twyx_protocol::wire;
use twyx_protocol::workspaces::{Effect, Workspaces};

use crate::highlight::Highlighter;
use crate::keys::{self, Shortcut};
use crate::paint::{self, Metrics, Tones};
use crate::panes::{self, FocusMark, Grid, Layer, Scene, Shown};
use document::{DocumentLeaf, Picture};
use lists::List;
use review::ReviewLeaf;

/// State the daemon task and the window both touch.
struct Shared {
    views: HashMap<u64, View>,
    /// Panes whose screen this client asked for and has not got yet.
    asked_screens: HashSet<u64>,
    workspace: Option<WorkspaceInfo>,
    panes: HashMap<u64, PaneInfo>,
    tab: Option<u64>,
    leaf: Option<LeafId>,
    /// This client's identity, for the size lease.
    client: u64,
    /// The client protocol minor the daemon speaks.
    minor: u16,
    /// Whether the workspace held a pane since the window opened.
    had_panes: bool,
    asked: bool,
    /// The workspace the window first showed, whose first pane starts in
    /// the app's own directory; none once it showed another machine.
    first: Option<u64>,
    here: bool,
    clipboard: Option<String>,
    /// The sidebar's rows and the worktree actions.
    workspaces: Workspaces,
    /// The question open over the panes, if any.
    dialog: Option<Dialog>,
    reviews: Reviews,
    documents: twyx_protocol::documents::Documents,
    notices: Vec<Notice>,
    /// A pane rang its bell, and the daemon picked this client to ring.
    ring: bool,
    /// Text found in the files, for the find sheet.
    found: Vec<twyx_protocol::client::FoundText>,
    /// What modifier-clicks found in the lines the panes' holders gave.
    opens: Vec<(u64, Target)>,
}

impl Shared {
    fn welcome(&mut self, hello: &twyx_protocol::client::ServerHello) {
        self.client = hello.client;
        self.minor = hello.minor;
        self.panes = hello
            .panes
            .iter()
            .map(|info| (info.pane, info.clone()))
            .collect();
    }

    fn tab_info(&self) -> Option<&TabInfo> {
        self.workspace
            .as_ref()?
            .tabs
            .iter()
            .find(|tab| Some(tab.tab) == self.tab)
    }

    /// The focused leaf and its worktree, when it is a review leaf.
    fn focused_review(&self) -> Option<(LeafId, u64)> {
        let leaf = self.leaf?;
        match self.tab_info()?.layout.leaf(leaf)?.content {
            Content::Review(worktree) => Some((leaf, worktree)),
            Content::Pane(_) | Content::Document(_) => None,
        }
    }

    /// The focused leaf, when it is a document leaf.
    fn focused_document(&self) -> Option<LeafId> {
        let leaf = self.tab_info()?.layout.leaf(self.leaf?)?;
        matches!(leaf.content, Content::Document(_)).then_some(leaf.id)
    }

    /// The document leaves in the shown tab.
    fn shown_documents(&self) -> Vec<LeafId> {
        self.tab_info()
            .into_iter()
            .flat_map(|tab| tab.layout.leaves())
            .filter(|leaf| matches!(leaf.content, Content::Document(_)))
            .map(|leaf| leaf.id)
            .collect()
    }

    /// The worktrees of the review leaves in the shown tab.
    fn shown_reviews(&self) -> Vec<u64> {
        self.tab_info()
            .into_iter()
            .flat_map(|tab| tab.layout.leaves())
            .filter_map(|leaf| match leaf.content {
                Content::Review(worktree) => Some(worktree),
                Content::Pane(_) | Content::Document(_) => None,
            })
            .collect()
    }

    fn title(&self, leaf: &Leaf) -> String {
        leaf_name(leaf, &self.panes, self.workspaces.overview.as_ref())
    }
}

/// A notification a machine's daemon asked this client to show.
struct Notice {
    machine: Option<String>,
    title: String,
    body: String,
    sound: bool,
    pane: Option<u64>,
}

/// The tag of a notification: what a click on it shows. A landing has no
/// pane.
fn notice_tag(machine: &Option<String>, pane: Option<u64>) -> String {
    let pane = pane.map_or("landing".to_owned(), |pane| pane.to_string());
    match machine {
        Some(machine) => format!("{machine}/{pane}"),
        None => pane,
    }
}

/// The machine and the pane of a notification's tag.
fn noticed(tag: &str) -> (Option<String>, Option<u64>) {
    let (machine, pane) = match tag.rsplit_once('/') {
        Some((machine, pane)) => (Some(machine.to_owned()), pane),
        None => (None, tag),
    };
    (machine, pane.parse().ok())
}

/// A press that the following moves continue.
#[derive(Debug, Clone, Copy)]
enum Drag {
    Rule {
        leaf: LeafId,
        side: Side,
        last: (u16, u16),
    },
    Floating {
        leaf: LeafId,
        start: (u16, u16),
        geometry: Fractions,
        resize: bool,
    },
    /// A tiled leaf dragged by its title, to drop beside another, into a
    /// stack, or into the floating layer.
    Move { leaf: LeafId },
    /// Text being selected in a pane whose program did not ask for the
    /// mouse, or with shift held.
    Select,
    /// Text being selected so, in the pane's holder, which keeps the
    /// selection on the engine's own: since holder protocol minor 8.
    Held {
        pane: u64,
        anchor: (u16, u16),
        unit: SelectUnit,
        /// Whether the holder was told to start, which a plain press
        /// waits for until the pointer moves off its cell.
        started: bool,
        head: (u16, u16),
        /// Rows the pointer is past the pane's top, negative, or its
        /// bottom.
        past: i32,
    },
    /// The pane took the press; its moves and release go to it too.
    Pane,
}

/// A modifier-click's press: the pane, the pane's cell, and the window's.
#[derive(Debug, Clone, Copy)]
struct LinkPress {
    pane: u64,
    local: (u16, u16),
    at: (u16, u16),
}

/// The tab as the last render placed it, for the mouse.
#[derive(Debug, Default)]
struct Placement {
    grid: Option<Grid>,
    area: Cells,
    placed: Vec<Placed>,
    focus: Option<LeafId>,
    floating: Vec<(LeafId, Fractions)>,
    /// Panes whose program asked for the mouse.
    mouse: HashSet<u64>,
}

pub struct Terminal {
    shared: Arc<Mutex<Shared>>,
    /// The connection in view. A lost one stays until the next comes.
    daemon: Option<Parts>,
    /// What this machine's daemon sends, in view or not.
    home: Option<Receiver<FromDaemon>>,
    /// The connections to the other machines, and what they bring.
    links: Option<(Links, Receiver<Event>)>,
    /// The machines of the config.
    machines: Vec<twyx_core::machine::Machine>,
    /// When a machine out of reach last had its age drawn.
    aged: std::time::Instant,
    metrics: Metrics,
    family: &'static str,
    focus: FocusHandle,
    /// The tab area, in cells.
    grid: (u16, u16),
    keymap: Keymap,
    theme: ThemeConfig,
    /// Reloads the keys and the theme when the config file changes.
    watch: Option<Watch>,
    /// Why the config file could not be used; the last good config stays.
    config_error: Option<String>,
    /// Whether the key sheet shows over the panes.
    keys: bool,
    focused_once: bool,
    connected: bool,
    placement: Placement,
    drag: Option<Drag>,
    /// Where the leaf being moved would land now.
    drop: Option<Drop>,
    mark: Option<FocusMark>,
    tab_mark: Option<panes::Travel<u64>>,
    /// Each sidebar row's last mark change.
    fades: sidebar::Fades,
    /// Whether a sidebar mark is still fading.
    fading: bool,
    /// The selection on the open palette or list.
    sheet_mark: Option<panes::Travel<usize>>,
    /// The agent a new task starts, from config.
    default_agent: Option<String>,
    /// The palette or the switcher, while it is open.
    picker: Option<Picker>,
    /// The inbox or the checks, while one is open.
    list: Option<List>,
    /// The search of the workspace's files, while it is open.
    finder: Option<Finder>,
    /// Whether the sidebar shows the files instead of the spaces.
    files_view: bool,
    /// Whether the file tree takes the keys.
    files_focus: bool,
    /// The workspace whose files this window last asked for, and when.
    files_asked: Option<(u64, std::time::Instant)>,
    /// Text selected with the mouse, for copy, where this client selects
    /// the cells it shows.
    selection: Option<Selection>,
    /// The pane whose holder shows the selection this window made last.
    held: Option<u64>,
    /// The link from pane output under the mouse: its pane and link id.
    hover_link: Option<(u64, u32)>,
    /// A modifier-click's press, which opens what is under it if the
    /// button comes up on the same cell.
    link_press: Option<LinkPress>,
    /// The repository the app started in has had its workspace opened.
    opened_here: bool,
    /// The review leaves the last render placed.
    review_leaves: Vec<ReviewLeaf>,
    /// The document leaves the last render placed, and where each one is
    /// scrolled.
    document_leaves: Vec<DocumentLeaf>,
    document_scroll: HashMap<LeafId, gpui::ScrollHandle>,
    /// Where the key sheet is scrolled.
    keys_scroll: gpui::ScrollHandle,
    /// The remote images readers allowed, by address.
    pictures: HashMap<String, Picture>,
    /// The wheel's turn over a review leaf not yet taken as a hunk step.
    review_wheel: f32,
    /// The wheel's turn over a pane not yet a whole line.
    pane_wheel: Travel,
    /// Lines one notch of the wheel scrolls, from config.
    notch: u16,
    /// The pane copy mode opened in, while the keymap is in copy mode.
    copying: Option<u64>,
    /// The window, to ring its bell.
    window: AnyWindowHandle,
    /// Wheel travel over the tab bar not yet a whole tab.
    tab_wheel: f32,
    /// The tab a drag along the tab bar holds, the pointer's last x, and
    /// whether the user heard that the daemon cannot move tabs.
    tab_drag: Option<(u64, f32, bool)>,
    /// When a drag past a pane's edge scrolls it next.
    edge: std::time::Instant,
    highlighter: Highlighter,
    /// The unread count the Dock badge shows.
    badge: usize,
    /// The paper and ink the daemon last heard from this window.
    colours_sent: Option<twyx_protocol::holder::PaneColours>,
    /// Whether the window has the system's focus. The daemon takes a pane
    /// in view for seen only in a focused client.
    focused: bool,
}

impl std::fmt::Debug for Terminal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Terminal")
            .field("grid", &self.grid)
            .finish_non_exhaustive()
    }
}

impl Terminal {
    /// The shared state, or the state a panicking reader left behind.
    fn shared(&self) -> std::sync::MutexGuard<'_, Shared> {
        self.shared
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    /// A window on `config`. `watch` reloads it when its file changes;
    /// `error` says why the file at start could not be used.
    pub fn new(
        window: &mut Window,
        cx: &mut Context<Self>,
        config: Config,
        watch: Option<Watch>,
        error: Option<String>,
    ) -> Self {
        let family = paint::family(window.text_system());
        let metrics = Metrics::measure(window.text_system(), family, px(DESKTOP.size.body));
        cx.observe_window_appearance(window, |_, _, cx| cx.notify())
            .detach();
        cx.observe_window_activation(window, |this, window, _| {
            let focused = window.is_window_active();
            if this.focused != focused {
                this.focused = focused;
                this.send(InputEvent::Focus(focused));
                this.shared().workspaces.focus_is(focused);
            }
        })
        .detach();
        let mut workspaces = Workspaces::new(true, None);
        workspaces.machines(&config.machines);
        let shared = Arc::new(Mutex::new(Shared {
            views: HashMap::new(),
            asked_screens: HashSet::new(),
            workspace: None,
            panes: HashMap::new(),
            tab: None,
            leaf: None,
            client: 0,
            minor: 0,
            had_panes: false,
            asked: false,
            first: None,
            here: true,
            clipboard: None,
            opens: Vec::new(),
            workspaces,
            // The first window on a machine offers the agent integrations.
            dialog: Paths::discover()
                .ok()
                .and_then(|paths| twyx_protocol::offers::first_run(&paths)),
            reviews: Reviews::default(),
            documents: Default::default(),
            notices: Vec::new(),
            ring: false,
            found: Vec::new(),
        }));
        let this = cx.weak_entity();
        cx.on_system_notification_response(move |response, cx| {
            let _ = this.update(cx, |terminal, cx| {
                match noticed(&response.tag) {
                    (machine, Some(pane)) => terminal.inbox(&machine, InboxKey::Jump(pane)),
                    // A landing has no pane: its inbox item opens it.
                    (_, None) => terminal.list = Some(List::Inbox { selected: 0 }),
                }
                cx.activate(true);
                cx.notify();
            });
        });
        // The task that reads the daemon needs the entity to be registered,
        // so the connection starts on the first render.
        Self {
            shared,
            daemon: None,
            home: None,
            links: None,
            machines: config.machines,
            aged: std::time::Instant::now(),
            metrics,
            family,
            focus: cx.focus_handle(),
            grid: (80, 24),
            keymap: config.keymap,
            theme: config.theme,
            watch,
            config_error: error,
            keys: false,
            focused_once: false,
            connected: false,
            placement: Placement::default(),
            drag: None,
            drop: None,
            mark: None,
            tab_mark: None,
            sheet_mark: None,
            fades: HashMap::new(),
            fading: false,
            default_agent: config.default_agent,
            picker: None,
            list: None,
            finder: None,
            files_view: false,
            files_focus: false,
            files_asked: None,
            selection: None,
            held: None,
            hover_link: None,
            link_press: None,
            opened_here: false,
            review_leaves: Vec::new(),
            document_leaves: Vec::new(),
            document_scroll: HashMap::new(),
            keys_scroll: gpui::ScrollHandle::new(),
            pictures: HashMap::new(),
            review_wheel: 0.0,
            pane_wheel: Travel::default(),
            notch: config.scroll_lines,
            copying: None,
            window: window.window_handle(),
            tab_wheel: 0.0,
            tab_drag: None,
            highlighter: Highlighter::default(),
            edge: std::time::Instant::now(),
            badge: 0,
            colours_sent: None,
            focused: true,
        }
    }

    /// Connects to every machine, and takes what they bring from here on.
    fn start(&mut self, cx: &mut Context<Self>) {
        // Who starts the app is there; each daemon hears it as it answers.
        self.shared().workspaces.touched(0);
        self.connect(cx);
        if let Ok(paths) = Paths::discover() {
            let (tell, news) = channel();
            let mut links = Links::new(&paths, move |event| tell.send(event).is_ok());
            links.keep(&self.machines);
            self.links = Some((links, news));
        }
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(8))
                    .await;
                if this.update(cx, Self::tick).is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    /// Connects to this machine's daemon, away from the window's thread: a
    /// daemon that has to start holds up no other machine.
    fn connect(&mut self, cx: &mut Context<Self>) {
        let paths = match Paths::discover() {
            Ok(paths) => paths,
            Err(error) => {
                eprintln!("twyx-desktop: {error:#}");
                return;
            }
        };
        let view = {
            let shared = self.shared();
            let shown = shared.workspace.as_ref().map(|shown| shown.workspace);
            shared.workspaces.view.is_none().then_some(shown)
        };
        let (grid, opened) = (self.grid, self.opened_here);
        cx.spawn(async move |this, cx| {
            let dialled = cx
                .background_executor()
                .spawn(async move { dial_home(&paths, grid, view, opened) })
                .await;
            let _ = this.update(cx, |terminal, cx| {
                terminal.opened_here |= dialled.opened;
                match dialled.connection {
                    Ok(connection) => terminal.home_is(connection.split()),
                    Err(error) => {
                        eprintln!("twyx-desktop: {error:#}");
                        terminal.retry_connect(cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Takes a new connection to this machine's daemon.
    fn home_is(&mut self, mut parts: Parts) {
        let (_, unused) = channel();
        self.home = Some(std::mem::replace(&mut parts.incoming, unused));
        let (parts, leaf) = {
            let mut shared = self.shared();
            // A daemon before 0.3.0 says nothing of bells.
            if shared.workspaces.view.is_none() {
                shared.workspaces.bells.clear();
            }
            (shared.workspaces.connected(&None, parts), shared.leaf)
        };
        // Another machine may be in view.
        if let Some(parts) = parts {
            let _ = parts.outgoing.send(ToDaemon::WatchOverview);
            self.enter(parts, leaf);
        }
    }

    /// Shows the daemon at the other end of `parts`, with the focus on
    /// `leaf` where the client had it there before.
    fn enter(&mut self, parts: Parts, leaf: Option<LeafId>) {
        self.colours_sent = None;
        self.keymap.reset();
        self.drag = None;
        // The daemon takes a client that just came for focused.
        if !self.focused {
            let _ = parts
                .outgoing
                .send(ToDaemon::Input(InputEvent::Focus(false)));
        }
        // A reconnect keeps this window's own focus: the daemon keeps the
        // leaves.
        if let Some(leaf) = leaf {
            let _ = parts.outgoing.send(ToDaemon::FocusLeaf { leaf });
        }
        // The daemon says what to show.
        let mut shared = self.shared();
        shared.welcome(&parts.hello);
        shared.workspace = None;
        shared.views.clear();
        shared.asked_screens.clear();
        shared.tab = None;
        shared.leaf = None;
        drop(shared);
        self.daemon = Some(parts);
    }

    /// Comes into the view of another machine, on `workspace`. Nothing of
    /// the machine before stays: two daemons use the same numbers.
    fn attend(&mut self, parts: Parts, workspace: Option<u64>, leaf: Option<LeafId>) {
        let _ = parts.outgoing.send(ToDaemon::Attend {
            cols: self.grid.0,
            rows: self.grid.1,
            workspace,
        });
        self.drop = None;
        self.mark = None;
        self.tab_mark = None;
        self.picker = None;
        self.list = None;
        self.finder = None;
        self.files_focus = false;
        self.files_asked = None;
        self.selection = None;
        self.held = None;
        self.hover_link = None;
        self.link_press = None;
        self.copying = None;
        self.tab_drag = None;
        self.document_scroll.clear();
        {
            let mut shared = self.shared();
            shared.had_panes = false;
            shared.asked = false;
            // The app's own directory is for its first workspace only.
            shared.first = None;
            shared.here = false;
            shared.dialog = None;
            shared.reviews = Reviews::default();
            shared.documents = Default::default();
            shared.found.clear();
            shared.opens.clear();
        }
        self.enter(parts, leaf);
    }

    /// Puts another machine in view; whether it is there.
    fn turn(&mut self, machine: Option<String>) -> bool {
        let Some(now) = self.daemon.take() else {
            self.shared().workspaces.message = Some("connecting".to_owned());
            return false;
        };
        let (next, turned) = {
            let mut shared = self.shared();
            let shown = shared.workspace.as_ref().map(|shown| shown.workspace);
            shared.workspaces.turn(machine, shown, now)
        };
        match turned {
            Some(workspace) => {
                self.attend(next, workspace, None);
                true
            }
            None => {
                self.daemon = Some(next);
                false
            }
        }
    }

    /// Takes a message of a machine, in view or not.
    fn hear(&mut self, machine: Option<String>, message: FromDaemon) {
        let effect = {
            let mut shared = self.shared();
            match message {
                FromDaemon::Notify {
                    title,
                    body,
                    sound,
                    pane,
                } => {
                    let body = shared.workspaces.titled(&machine, &body);
                    shared.notices.push(Notice {
                        machine,
                        title,
                        body,
                        sound,
                        pane,
                    });
                    None
                }
                FromDaemon::Bell { .. } => {
                    shared.ring = true;
                    None
                }
                message if machine == shared.workspaces.view => receive(&mut shared, message),
                message => Some(shared.workspaces.hear(&machine, message)),
            }
        };
        if let Some(effect) = effect {
            self.apply(effect);
        }
    }

    /// Takes what every connection brought. Whether anything came.
    fn take_news(&mut self, cx: &mut Context<Self>) -> bool {
        let mut came = false;
        while let Some(home) = &self.home {
            match home.try_recv() {
                Ok(message) => self.hear(None, message),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    // Reconnect now rather than on the next paint: a covered
                    // window does not paint.
                    self.home = None;
                    let trouble = Trouble::Offline("the daemon ended".to_owned());
                    self.shared().workspaces.lost(&None, trouble);
                    self.connect(cx);
                }
            }
            came = true;
        }
        while let Some(event) = self
            .links
            .as_ref()
            .and_then(|(_, news)| news.try_recv().ok())
        {
            if !self
                .links
                .as_ref()
                .is_some_and(|(links, _)| links.current(&event))
            {
                continue;
            }
            came = true;
            let machine = Some(event.machine);
            match event.news {
                News::Message(message) => self.hear(machine, *message),
                News::Down(trouble) => {
                    let effect = self.shared().workspaces.lost(&machine, trouble);
                    self.apply(effect);
                }
                News::Up(parts) => {
                    let (back, shown, leaf) = {
                        let mut shared = self.shared();
                        (
                            shared.workspaces.connected(&machine, *parts),
                            shared.workspace.as_ref().map(|shown| shown.workspace),
                            shared.leaf,
                        )
                    };
                    // The machine in view is back: its panes went on.
                    if let Some(parts) = back {
                        self.attend(parts, shown, leaf);
                    }
                }
            }
        }
        came
    }

    /// Asks for what the shown workspace needs: its first pane, and the
    /// screens, reviews and documents not here yet. Whether the window has
    /// nothing left to show.
    fn ask_wanted(&mut self) -> bool {
        let mut shared = self.shared();
        let state = &mut *shared;
        let mut requests = Vec::new();
        let empty = state
            .workspace
            .as_ref()
            .is_some_and(|workspace| workspace.tabs.is_empty());
        if empty && state.had_panes {
            // The last pane closed.
            if state.workspaces.view.is_none() {
                return true;
            }
            state.had_panes = false;
            state.asked = true;
            let effect = state.workspaces.go_home();
            drop(shared);
            self.apply(effect);
            return false;
        }
        if empty && !state.asked {
            state.asked = true;
            let first = state.first.is_some()
                && state.workspace.as_ref().map(|shown| shown.workspace) == state.first;
            requests.push(ToDaemon::NewPane {
                launch: Launch::Shell,
                // Elsewhere the daemon starts it in the workspace's
                // directory.
                cwd: if first {
                    working_directory()
                } else {
                    String::new()
                },
                place: Place::NewTab,
                history: true,
            });
        } else if state.workspace.is_some() && !empty {
            state.had_panes = true;
        }
        // A shown pane with no screen yet asks for one.
        let missing: Vec<u64> = state
            .tab_info()
            .map(|tab| tab.layout.shown())
            .unwrap_or_default()
            .into_iter()
            .map(|pane| pane.raw())
            .filter(|pane| !state.views.contains_key(pane))
            .collect();
        for pane in missing {
            if state.asked_screens.insert(pane) {
                requests.push(ToDaemon::Snapshot { pane });
            }
        }
        let shown = state.shown_reviews();
        requests.extend(
            state
                .reviews
                .wanted(&shown, state.workspaces.overview.as_ref()),
        );
        let shown = state.shown_documents();
        requests.extend(state.documents.wanted(&shown));
        drop(shared);
        for request in requests {
            self.request(request);
        }
        false
    }

    /// One turn of the loop beside the window's own events.
    fn tick(&mut self, cx: &mut Context<Self>) {
        let mut dirty = self.take_news(cx);
        if self.ask_wanted() {
            cx.quit();
            return;
        }
        // The row of a machine out of reach says since when.
        if self.aged.elapsed() >= Duration::from_secs(1) && self.shared().workspaces.ages() {
            self.aged = std::time::Instant::now();
            dirty = true;
        }
        let (notices, ring) = {
            let mut shared = self.shared();
            (
                std::mem::take(&mut shared.notices),
                std::mem::take(&mut shared.ring),
            )
        };
        if ring {
            let window = self.window;
            cx.defer(move |cx| {
                let _ = window.update(cx, |_, window, _| window.play_system_bell());
            });
        }
        self.scroll_edge();
        dirty |= self.reload();
        let found = std::mem::take(&mut self.shared().found);
        if let Some(finder) = self.finder.as_mut() {
            for answer in found {
                finder.answer(answer);
            }
        }
        let wanted = self.files_view
            || self
                .picker
                .as_ref()
                .is_some_and(|picker| picker.scope != Scope::Switcher);
        self.refresh_files(wanted);
        let unread = self
            .shared()
            .workspaces
            .inbox
            .iter()
            .filter(|item| !item.read)
            .count();
        if unread != self.badge {
            self.badge = unread;
            crate::dock::badge(unread);
        }
        for notice in notices {
            cx.show_system_notification(SystemNotification {
                tag: notice_tag(&notice.machine, notice.pane).into(),
                title: notice.title.into(),
                body: notice.body.into(),
                actions: Vec::new(),
            });
            if notice.sound {
                notice_sound();
            }
        }
        if dirty {
            cx.notify();
        }
    }

    /// Tries the connection again shortly.
    fn retry_connect(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(500))
                .await;
            let _ = this.update(cx, |terminal, cx| terminal.connect(cx));
        })
        .detach();
    }

    /// Takes the config again when its file changed; a bad file keeps the
    /// last good config. Whether anything changed.
    fn reload(&mut self) -> bool {
        let Some(reloaded) = self.watch.as_mut().and_then(Watch::poll) else {
            return false;
        };
        match reloaded {
            Ok(config) => {
                self.config_error = config.notice();
                self.keymap = config.keymap;
                self.theme = config.theme;
                self.default_agent = config.default_agent;
                self.notch = config.scroll_lines;
                self.machines = config.machines;
                let effect = self.shared().workspaces.machines(&self.machines);
                if let Some((links, _)) = &mut self.links {
                    links.keep(&self.machines);
                }
                self.apply(effect);
            }
            Err(error) => self.config_error = Some(error.brief()),
        }
        true
    }

    /// The tones for this window: the config's variant, else the system's,
    /// with the config's accent.
    fn tones(&self, window: &Window) -> Tones {
        let variant = self
            .theme
            .variant
            .unwrap_or_else(|| paint::variant(window.appearance()));
        Tones::of(variant).with_accent(self.theme.accent)
    }

    /// Sends a workspace action's requests and opens its dialog.
    fn apply(&mut self, mut effect: Effect) {
        if let Some(machine) = effect.view.take() {
            if !self.turn(machine) {
                return;
            }
            self.shared().workspaces.sets_up(effect.setup.take());
        }
        for request in effect.requests {
            self.request(request);
        }
        if let Some(dialog) = effect.dialog {
            self.keymap.reset();
            // The question stands in for the view that asked it.
            if matches!(self.list, Some(List::Landing { .. })) {
                self.list = None;
            }
            self.shared().dialog = Some(dialog);
        }
        if let Some(worktree) = effect.landing {
            self.keymap.reset();
            let request = self.shared().workspaces.open_landing(worktree);
            self.request(request);
            self.list = Some(List::Landing {
                worktree,
                selected: 0,
            });
        }
        if effect.switcher {
            self.keymap.reset();
            self.picker = Some(Picker::switcher());
        }
        if effect.leave {
            self.keymap.reset();
        }
    }

    /// Takes one key for the open dialog.
    fn dialog_key(&mut self, chord: twyx_core::keys::Chord, cx: &mut Context<Self>) {
        let answer = {
            let mut shared = self.shared();
            let Some(dialog) = shared.dialog.as_mut() else {
                return;
            };
            let answer = dialog.key(chord);
            if !matches!(answer, Answer::Stay | Answer::Ask(_)) {
                shared.dialog = None;
            }
            answer
        };
        let effect = {
            let mut shared = self.shared();
            let workspaces = &mut shared.workspaces;
            match answer {
                Answer::Stay | Answer::Close => return,
                Answer::Ask(request) => {
                    drop(shared);
                    self.request(request);
                    return;
                }
                Answer::Prompted { purpose, text } => workspaces.prompted(purpose, text),
                Answer::Submitted { purpose, values } => workspaces.submitted(purpose, values),
                Answer::Confirmed {
                    purpose: Purpose::Integrations,
                    ..
                } => {
                    if let Ok(paths) = Paths::discover() {
                        workspaces.message = Some(twyx_protocol::offers::install(&paths));
                    }
                    return;
                }
                Answer::Confirmed {
                    purpose: Purpose::OpenLink { target },
                    ..
                } => {
                    cx.open_url(&target);
                    return;
                }
                Answer::Confirmed { purpose, key } => workspaces.confirmed(purpose, key),
            }
        };
        self.apply(effect);
    }

    fn request(&self, message: ToDaemon) {
        if let Some(daemon) = &self.daemon {
            let _ = daemon.outgoing.send(message);
        }
    }

    /// Sends an event to the focused pane.
    fn send(&self, event: InputEvent) {
        self.request(ToDaemon::Input(event));
    }

    /// The user is at the window: no daemon takes them for gone.
    fn touched(&self) {
        let Some(minor) = self.daemon.as_ref().map(|daemon| daemon.hello.minor) else {
            return;
        };
        let present = self.shared().workspaces.touched(minor);
        if let Some(present) = present {
            self.request(present);
        }
    }

    /// Whether a sheet, a list or a dialog is open over the panes.
    fn covered(&self) -> bool {
        self.picker.is_some()
            || self.list.is_some()
            || self.finder.is_some()
            || self.shared().dialog.is_some()
            || self.keys
    }

    fn on_key(&mut self, event: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        match keys::shortcut(&event.keystroke) {
            Some(Shortcut::Paste) => self.paste(cx),
            // The holder's selection: its text comes back as `Selected`.
            Some(Shortcut::Copy) if self.held.is_some() => {
                if let Some(pane) = self.held {
                    self.request(ToDaemon::Select {
                        pane,
                        action: SelectAction::Copy,
                    });
                }
            }
            Some(Shortcut::Copy) => {
                let text = self.selection.and_then(|selection| {
                    let shared = self.shared();
                    let text = shared.views.get(&selection.pane)?.selected_text(&selection);
                    (!text.is_empty()).then_some(text)
                });
                if let Some(text) = text {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                }
            }
            // A shortcut runs only where a key would reach the panes.
            Some(Shortcut::Run(command)) if !self.covered() => {
                self.keymap.reset();
                self.run(command, cx);
            }
            Some(Shortcut::Run(_)) => {}
            None => self.key(event, cx),
        }
    }

    /// Pastes the clipboard where typing goes: the palette, a dialog, or
    /// the pane.
    fn paste(&mut self, cx: &mut Context<Self>) {
        {
            if let Some(item) = cx.read_from_clipboard()
                && let Some(text) = item.text()
            {
                if let Some(picker) = self.picker.as_mut() {
                    picker.paste(&text);
                    cx.notify();
                    return;
                }
                if let Some(finder) = self.finder.as_mut() {
                    if let twyx_protocol::files::FindKey::Send(request) = finder.paste(&text) {
                        self.request(request);
                    }
                    cx.notify();
                    return;
                }
                let mut shared = self.shared();
                match shared.dialog.as_mut() {
                    Some(dialog) => {
                        dialog.paste(&text);
                        cx.notify();
                    }
                    None => {
                        drop(shared);
                        self.send(InputEvent::Paste(text));
                    }
                }
            }
        }
    }

    fn key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let Some(key) = keys::key_event(event) else {
            return;
        };
        self.shared().workspaces.message = None;
        if self.shared().dialog.is_some() {
            if let Some(chord) = key.chord() {
                self.dialog_key(chord, cx);
            }
            cx.notify();
            return;
        }
        if let Some(mut picker) = self.picker.take() {
            let pick = match key.chord() {
                Some(chord) => picker.key(chord, &self.entries(picker.scope)),
                None => Pick::Stay,
            };
            match pick {
                Pick::Stay => self.picker = Some(picker),
                Pick::Close => {}
                Pick::Choose(choice) => self.choose(choice, cx),
            }
            cx.notify();
            return;
        }
        if let Some(list) = self.list.take() {
            if let Some(chord) = key.chord() {
                self.list_key(list, chord);
            } else {
                self.list = Some(list);
            }
            cx.notify();
            return;
        }
        if let Some(finder) = self.finder.take() {
            match key.chord() {
                Some(chord) => self.find_key(finder, chord),
                None => self.finder = Some(finder),
            }
            cx.notify();
            return;
        }
        // The file tree takes every key but the prefix while it has them.
        if self.files_focus
            && self.files_view
            && self.keymap.mode() == Mode::Normal
            && let Some(chord) = key.chord().filter(|chord| *chord != self.keymap.prefix)
        {
            self.tree_key(chord);
            cx.notify();
            return;
        }
        // The key sheet takes every key while it shows: these close it, and
        // the others that mean something there scroll it.
        if self.keys {
            if matches!(
                event.keystroke.key.as_str(),
                "escape" | "enter" | "return" | "?" | "q"
            ) || event.keystroke.key_char.as_deref() == Some("?")
            {
                self.keys = false;
            } else {
                self.scroll_key_sheet(event.keystroke.key.as_str());
            }
            cx.notify();
            return;
        }

        let before = self.keymap.mode();
        let outcome = match key.chord() {
            Some(chord) => self.keymap.press(chord),
            None if self.keymap.mode() == Mode::Normal => Outcome::ToPane,
            None => Outcome::Consumed,
        };
        let after = self.keymap.mode();
        if before != after && (before == Mode::Copy || after == Mode::Copy) {
            let pane = focused_pane(&self.shared());
            // Copy mode lives in the pane's holder; it opens and closes with the
            // keymap's copy mode.
            self.copying = pane.filter(|_| after == Mode::Copy);
            self.request(ToDaemon::Copy(if after == Mode::Copy {
                CopyAction::Enter
            } else {
                CopyAction::Exit
            }));
        }
        if outcome == Outcome::Run(Command::CopyYank) {
            // The holder leaves copy mode once it has copied.
            self.keymap.reset();
        }
        if before != after && after == Mode::Workspace {
            self.shared().workspaces.focus_current();
        }
        if before != after {
            cx.notify();
        }
        let document = self.shared().focused_document();
        if let (Outcome::ToPane, Some(leaf), Some(chord)) = (&outcome, document, key.chord()) {
            self.document_key(leaf, chord, cx);
            return;
        }
        let review = self.shared().focused_review();
        match (outcome, review) {
            // A review leaf takes its keys itself.
            (Outcome::ToPane, Some((leaf, worktree))) => {
                if let Some(chord) = key.chord() {
                    self.review_key(leaf, worktree, chord);
                    cx.notify();
                }
            }
            (Outcome::ToPane, None) => self.send(InputEvent::Key(key)),
            (Outcome::Consumed, _) => {}
            (Outcome::Run(command), _) => self.run(command, cx),
        }
    }

    /// Takes a key in a focused review leaf.
    fn review_key(&mut self, leaf: LeafId, worktree: u64, chord: twyx_core::keys::Chord) {
        let action = self.shared().reviews.key(leaf, worktree, chord);
        let mut shared = self.shared();
        match action {
            None => {}
            Some(ReviewAction::Send(request)) => {
                drop(shared);
                self.request(request);
            }
            Some(ReviewAction::SendNotes) => {
                let agents: Vec<PaneInfo> = shared
                    .workspace
                    .iter()
                    .flat_map(|workspace| &workspace.tabs)
                    .flat_map(|tab| tab.layout.panes())
                    .filter_map(|pane| shared.panes.get(&pane.raw()).cloned())
                    .collect();
                shared.dialog = twyx_protocol::review::notes_target(worktree, &agents);
                if shared.dialog.is_none() {
                    shared.workspaces.message = Some("no agent runs in this workspace".to_owned());
                }
            }
            Some(action) => shared.dialog = action.dialog(worktree, self.default_agent.as_deref()),
        }
    }

    /// What the palette, the switcher or quick open offers now. The
    /// desktop palette also offers the shown workspace's files.
    fn entries(&self, scope: Scope) -> Vec<Entry> {
        let shared = self.shared();
        let shown = shared.workspace.as_ref().map(|shown| shown.workspace);
        let files = shared
            .workspaces
            .files
            .list
            .as_ref()
            .filter(|list| Some(list.workspace) == shown)
            .map_or(&[][..], |list| list.paths.as_slice());
        entries(
            &self.keymap,
            shared.workspace.as_ref(),
            shared.workspaces.view.as_deref(),
            shared.workspaces.overview.as_ref(),
            &shared.workspaces.listed(),
            |leaf| shared.title(leaf),
            |pane| {
                shared
                    .panes
                    .get(&pane)
                    .map(|pane| pane.name.clone())
                    .unwrap_or_default()
            },
            files,
            scope,
        )
    }

    /// The name of what is open over the panes and takes the keys.
    fn front(&self, shared: &Shared) -> Option<String> {
        if let Some(dialog) = &shared.dialog {
            return Some(dialog.title().to_owned());
        }
        if self.keys {
            return Some("keys".to_owned());
        }
        if let Some(picker) = &self.picker {
            return Some(picker.scope.title().to_owned());
        }
        if self.finder.is_some() {
            return Some("find in files".to_owned());
        }
        self.list.map(|list| {
            match list {
                List::Inbox { .. } => "inbox",
                List::Checks { .. } => "checks",
                List::Landing { .. } => "landing",
            }
            .to_owned()
        })
    }

    /// Does what a palette entry stands for.
    fn choose(&mut self, choice: Choice, cx: &mut Context<Self>) {
        self.picker = None;
        match choice {
            Choice::Command(command) => self.run(command, cx),
            choice => {
                let effect = self.shared().workspaces.choose(choice);
                self.apply(effect);
            }
        }
        cx.notify();
    }

    /// Runs a command from a key or the palette.
    pub(super) fn run(&mut self, command: Command, cx: &mut Context<Self>) {
        match command {
            Command::Detach => cx.quit(),
            Command::Palette => {
                self.keymap.reset();
                self.picker = Some(Picker::palette());
                cx.notify();
            }
            Command::Help => {
                self.keys = true;
                self.keys_scroll = gpui::ScrollHandle::new();
                cx.notify();
            }
            command @ (Command::ToggleSidebar
            | Command::SidebarUp
            | Command::SidebarDown
            | Command::SidebarOpen
            | Command::NextWorkspace
            | Command::PreviousWorkspace
            | Command::NewWorktree
            | Command::RemoveWorktree
            | Command::SetupWorktree
            | Command::OpenProject
            | Command::Switcher
            | Command::LastPane
            | Command::LastTab
            | Command::LastWorkspace
            | Command::GoToWorkspace(_)) => {
                let in_mode = self.keymap.mode() == Mode::Workspace;
                let effect = {
                    let mut shared = self.shared();
                    let shown = shared.workspace.clone();
                    shared.workspaces.command(command, in_mode, shown.as_ref())
                };
                self.apply(effect);
                cx.notify();
            }
            Command::RenameTab
            | Command::CopySearch
            | Command::CopySearchBack
            | Command::Resume
            | Command::Integrations => {
                // A search keeps copy mode: the holder finds the text there.
                if !matches!(command, Command::CopySearch | Command::CopySearchBack) {
                    self.keymap.reset();
                }
                let offer = {
                    let shared = self.shared();
                    match command {
                        Command::RenameTab => {
                            Workspaces::rename_tab(shared.workspace.as_ref(), shared.tab)
                                .ok_or_else(|| "no tab to rename".to_owned())
                        }
                        Command::CopySearch | Command::CopySearchBack => {
                            Ok(Workspaces::copy_search(
                                command == Command::CopySearchBack,
                                shared.minor,
                            ))
                        }
                        Command::Resume => twyx_protocol::offers::resume_offer(
                            focused_pane(&shared).and_then(|pane| shared.panes.get(&pane)),
                            shared.workspace.as_ref(),
                            &shared.panes,
                        ),
                        // They go into the agents' files on this machine.
                        _ if shared.workspaces.view.is_some() => {
                            Err("this installs on this machine; show it first".to_owned())
                        }
                        _ => Paths::discover()
                            .map_err(|error| format!("{error:#}"))
                            .and_then(|paths| twyx_protocol::offers::integrations_offer(&paths)),
                    }
                };
                let mut shared = self.shared();
                match offer {
                    Ok(dialog) => shared.dialog = Some(dialog),
                    Err(why) => shared.workspaces.message = Some(why),
                }
                cx.notify();
            }
            Command::OpenFile => {
                self.keymap.reset();
                // A file made a moment ago is in the list.
                self.files_asked = None;
                self.picker = Some(Picker::files());
                cx.notify();
            }
            Command::FindInFiles => {
                self.keymap.reset();
                let workspace = self
                    .shared()
                    .workspace
                    .as_ref()
                    .map(|shown| shown.workspace);
                if let Some(workspace) = workspace {
                    self.finder = Some(Finder::new(workspace));
                }
                cx.notify();
            }
            Command::Files => {
                self.keymap.reset();
                self.toggle_files();
                cx.notify();
            }
            Command::Inbox => {
                self.keymap.reset();
                self.list = Some(List::Inbox { selected: 0 });
                cx.notify();
            }
            Command::Checks => {
                self.keymap.reset();
                let worktree = self
                    .shared()
                    .workspace
                    .as_ref()
                    .and_then(|shown| shown.worktree.as_ref())
                    .map(|worktree| worktree.worktree);
                match worktree {
                    Some(worktree) => {
                        self.request(ToDaemon::Checks { worktree });
                        self.list = Some(List::Checks {
                            worktree,
                            selected: 0,
                        });
                    }
                    None => {
                        self.shared().workspaces.message = Some("not in a Git worktree".to_owned());
                    }
                }
                cx.notify();
            }
            Command::Landing => {
                self.keymap.reset();
                let worktree = self
                    .shared()
                    .workspace
                    .as_ref()
                    .and_then(|shown| shown.worktree.as_ref())
                    .map(|worktree| worktree.worktree);
                match worktree {
                    Some(worktree) => self.apply(Effect {
                        landing: Some(worktree),
                        ..Effect::default()
                    }),
                    None => {
                        self.shared().workspaces.message = Some("not in a Git worktree".to_owned());
                    }
                }
                cx.notify();
            }
            Command::NewTask => {
                self.keymap.reset();
                let effect = {
                    let mut shared = self.shared();
                    let shown = shared.workspace.clone();
                    shared
                        .workspaces
                        .new_task(shown.as_ref(), self.default_agent.as_deref())
                };
                self.apply(effect);
                cx.notify();
            }
            Command::NewLoop => {
                self.keymap.reset();
                let effect = {
                    let mut shared = self.shared();
                    let shown = shared.workspace.clone();
                    shared
                        .workspaces
                        .new_loop(shown.as_ref(), self.default_agent.as_deref())
                };
                self.apply(effect);
                cx.notify();
            }
            Command::Run(index) => {
                let request = {
                    let shared = self.shared();
                    let focused = focused_pane(&shared).and_then(|pane| shared.panes.get(&pane));
                    self.keymap
                        .run(index)
                        .map(|run| twyx_protocol::client::run_request(run, focused, shared.minor))
                };
                if let Some(request) = request {
                    self.request(request);
                }
            }
            command => {
                let request = {
                    let shared = self.shared();
                    let focused = focused_pane(&shared).and_then(|pane| shared.panes.get(&pane));
                    request(command, focused, shared.minor)
                };
                if let Some(request) = request {
                    self.request(request);
                } else {
                    let mut shared = self.shared();
                    if let Some(note) = twyx_protocol::client::too_old(command, shared.minor) {
                        shared.workspaces.message = Some(note.to_owned());
                        cx.notify();
                    }
                }
            }
        }
    }

    /// A mouse event in a pane's own cells, cut to its edges.
    fn to_pane(
        &self,
        placed: &Placed,
        col: u16,
        row: u16,
        button: MouseButton,
        action: MouseAction,
    ) {
        let mods = Modifiers::empty();
        if let Some(event) = report(placed, (col, row), mouse_button(button), action, mods) {
            self.send(event);
        }
    }

    fn focused_placed(&self) -> Option<Placed> {
        let placement = &self.placement;
        placement
            .placed
            .iter()
            .find(|p| Some(p.leaf.id) == placement.focus && p.content)
            .cloned()
    }

    /// A press on another pane focuses it. A press on a tiled pane's title
    /// row drags the pane to a new place; on a rule between panes it drags
    /// the rule; on a floating pane's top rule it moves the pane, and on its
    /// bottom right corner it resizes it. A press in the focused pane goes
    /// to it.
    fn on_press(&mut self, event: &MouseDownEvent, cx: &mut Context<Self>) {
        let Some((col, row)) = self.cell(event.position) else {
            return;
        };
        // The position on a pane's bottom rule goes back to its live screen.
        if let Some(pane) = self.position_at(col, row) {
            self.request(ToDaemon::Scroll {
                pane,
                lines: i32::MAX,
            });
            return;
        }
        let placement = &self.placement;
        if let Some(floating) = placement
            .placed
            .iter()
            .rev()
            .find(|p| p.floating && p.holds(col, row))
            .cloned()
        {
            let leaf = floating.leaf.id;
            if Some(leaf) != placement.focus {
                self.request(ToDaemon::FocusLeaf { leaf });
            }
            let outer = floating.outer;
            let corner = col + 1 == outer.right() && row + 1 == outer.bottom();
            let geometry = placement
                .floating
                .iter()
                .find(|(id, _)| *id == leaf)
                .map(|(_, geometry)| *geometry);
            if (row == outer.y || corner)
                && let Some(geometry) = geometry
            {
                self.drag = Some(Drag::Floating {
                    leaf,
                    start: (col, row),
                    geometry,
                    resize: corner,
                });
                return;
            }
            if Some(leaf) != placement.focus {
                return;
            }
        } else if let Some(titled) = under(&placement.placed, col, row)
            .filter(|p| !p.floating && row == p.outer.y)
            .cloned()
        {
            // A title row moves its pane, even where it borders a rule.
            if Some(titled.leaf.id) != placement.focus {
                self.request(ToDaemon::FocusLeaf {
                    leaf: titled.leaf.id,
                });
            }
            self.drag = Some(Drag::Move {
                leaf: titled.leaf.id,
            });
            cx.notify();
            return;
        } else if let Some((leaf, side)) = rule_at(&placement.placed, placement.area, col, row) {
            self.drag = Some(Drag::Rule {
                leaf,
                side,
                last: (col, row),
            });
            return;
        }

        let Some(target) = under(&placement.placed, col, row).cloned() else {
            return;
        };
        // Cmd-click (Ctrl-click on Linux) opens a link, a URL or a path.
        let link_click = if cfg!(target_os = "macos") {
            event.modifiers.platform
        } else {
            event.modifiers.control
        };
        // On a plain URL or path it opens once the button comes up on the
        // same cell, where a click would select: in a pane whose program
        // did not ask for the mouse, or with shift held. A program never
        // sees cmd, so on macOS cmd-click is always twyx's.
        let takes = event.modifiers.shift || (link_click && cfg!(target_os = "macos"));
        let pane_at = target.leaf.terminal().map(|pane| pane.raw());
        let wants = pane_at.is_some_and(|pane| self.placement.mouse.contains(&pane));
        self.link_press = pane_at
            .zip(target.local(col, row))
            .filter(|_| link_click && (takes || !wants))
            .map(|(pane, local)| LinkPress {
                pane,
                local,
                at: (col, row),
            });
        if Some(target.leaf.id) != self.placement.focus {
            self.request(ToDaemon::FocusLeaf {
                leaf: target.leaf.id,
            });
            cx.notify();
            return;
        }
        let Some(local) = target.local(col, row) else {
            return;
        };
        let Some(pane) = pane_at else {
            return;
        };
        self.selection = None;
        if let Some(held) = self.held.take() {
            self.request(ToDaemon::Select {
                pane: held,
                action: SelectAction::Clear,
            });
        }
        // A link a program printed (OSC 8) shows its target first, also in
        // a pane that takes the mouse.
        if link_click {
            let target = {
                let shared = self.shared();
                shared.views.get(&pane).and_then(|view| {
                    let cell = view.cell(local.0, local.1)?;
                    view.link(cell)
                        .filter(|target| twyx_core::text::link_allowed(target))
                        .map(str::to_owned)
                })
            };
            if let Some(target) = target {
                self.link_press = None;
                self.shared().dialog = Some(Dialog::open_link(&target));
                cx.notify();
                return;
            }
        }
        if wants && !takes {
            self.drag = Some(Drag::Pane);
            self.to_pane(&target, col, row, event.button, MouseAction::Press);
        } else if self.holder_selects(pane) {
            // A double click selects a word, a triple click the line; a
            // modifier-click is always a click.
            let count = if self.link_press.is_some() {
                1
            } else {
                event.click_count
            };
            let unit = match count {
                0 | 1 => SelectUnit::Cell,
                2 => SelectUnit::Word,
                _ => SelectUnit::Line,
            };
            let started = unit != SelectUnit::Cell;
            if started {
                self.select_start(pane, local, unit);
            }
            self.drag = Some(Drag::Held {
                pane,
                anchor: local,
                unit,
                started,
                head: local,
                past: 0,
            });
        } else {
            self.drag = Some(Drag::Select);
            self.selection = Some(Selection {
                pane,
                anchor: local,
                head: local,
            });
        }
        cx.notify();
    }

    /// The pane whose position is written at a cell.
    fn position_at(&self, col: u16, row: u16) -> Option<u64> {
        let target = under(&self.placement.placed, col, row).filter(|p| p.content)?;
        let pane = target.leaf.terminal()?.raw();
        let shared = self.shared();
        let cells = shared
            .views
            .get(&pane)
            .filter(|_| running(&shared, pane))?
            .position()?
            .label(target.outer)?
            .cells;
        (row == cells.y && (cells.x..cells.right()).contains(&col)).then_some(pane)
    }

    /// Whether the pane's holder keeps the selection: a daemon of client
    /// protocol minor 20 and a running holder of minor 8 or later, outside
    /// copy mode, which has the holder's selection.
    fn holder_selects(&self, pane: u64) -> bool {
        let shared = self.shared();
        shared.minor >= 20
            && self.keymap.mode() != Mode::Copy
            && shared
                .panes
                .get(&pane)
                .is_some_and(|info| info.state == PaneState::Running)
            && shared.views.get(&pane).is_some_and(|view| view.selects)
    }

    fn select_start(&mut self, pane: u64, (col, row): (u16, u16), unit: SelectUnit) {
        self.held = Some(pane);
        self.request(ToDaemon::Select {
            pane,
            action: SelectAction::Start { col, row, unit },
        });
    }

    /// Takes the end of the selection a drag makes to the pointer, or to the
    /// edge of the pane that it is past.
    fn hold_to(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(Drag::Held {
            pane,
            anchor,
            unit,
            started,
            head,
            past: before,
        }) = self.drag
        else {
            return;
        };
        let placement = &self.placement;
        let target = placement
            .placed
            .iter()
            .find(|p| p.leaf.terminal().map(|each| each.raw()) == Some(pane));
        let (Some(target), Some(grid)) = (target, &placement.grid) else {
            return;
        };
        let inner = target.inner;
        let (x, y) = grid.past(position);
        let within = |at: i32, from: u16, to: u16| {
            at.clamp(i32::from(from), i32::from(to.saturating_sub(1).max(from))) as u16
        };
        let col = within(x, inner.x, inner.right()) - inner.x;
        let row = within(y, inner.y, inner.bottom());
        let past = y - i32::from(row);
        let at = (col, row - inner.y);
        if at == head && past == before && (started || at == anchor) {
            return;
        }
        if !started {
            self.select_start(pane, anchor, unit);
        }
        self.drag = Some(Drag::Held {
            pane,
            anchor,
            unit,
            started: true,
            head: at,
            past,
        });
        if past != 0 && before == 0 {
            // The history scrolls at once, then at a steady rate.
            self.edge = std::time::Instant::now();
            self.scroll_edge();
        } else if at != head || !started {
            self.extend(pane, at, 0);
        }
        cx.notify();
    }

    /// Scrolls the history of a pane while a drag holds the pointer past its
    /// edge, when it is time.
    fn scroll_edge(&mut self) {
        let Some(Drag::Held {
            pane, head, past, ..
        }) = self.drag
        else {
            return;
        };
        let now = std::time::Instant::now();
        if past != 0 && now >= self.edge {
            self.edge = now + EDGE_SCROLL;
            self.extend(pane, head, edge_lines(past));
        }
    }

    fn extend(&mut self, pane: u64, (col, row): (u16, u16), scroll: i32) {
        self.request(ToDaemon::Select {
            pane,
            action: SelectAction::Extend { col, row, scroll },
        });
    }

    /// Opens the URL or the path at a cell of a pane: from the line the
    /// pane's holder gives, soft wraps joined, which comes back as
    /// `LineAt`; or, from a holder before minor 8 or a daemon before
    /// client protocol minor 20, from the row this window shows.
    fn open_at(&mut self, pane: u64, (col, row): (u16, u16), cx: &mut Context<Self>) {
        let found = {
            let shared = self.shared();
            let running = shared
                .panes
                .get(&pane)
                .is_some_and(|info| info.state == PaneState::Running);
            let Some(view) = shared.views.get(&pane) else {
                return;
            };
            if shared.minor >= 20 && running && view.selects {
                None
            } else {
                Some(
                    view.line_at(col, row)
                        .and_then(|(text, at)| twyx_core::links::find(&text, at)),
                )
            }
        };
        match found {
            None => self.request(ToDaemon::LineAt { pane, col, row }),
            Some(Some(target)) => self.open_target(pane, target, cx),
            Some(None) => {}
        }
    }

    /// Opens what a modifier-click found: a URL in the browser, as what
    /// the pane shows is the address; a path in the Neovim of the pane's
    /// workspace, from where the pane is.
    fn open_target(&mut self, pane: u64, target: Target, cx: &mut Context<Self>) {
        match target {
            Target::Url(url) if twyx_core::text::link_allowed(&url) => cx.open_url(&url),
            Target::Url(url) => {
                cx.write_to_clipboard(ClipboardItem::new_string(url.clone()));
                self.shared().workspaces.message = Some(format!(
                    "copied {url}: twyx opens only http, https and file links"
                ));
                cx.notify();
            }
            Target::Path { path, line, .. } => {
                let minor = self.shared().minor;
                if minor >= 20 {
                    self.request(ToDaemon::OpenPathFrom { pane, path, line });
                } else {
                    self.request(ToDaemon::OpenInEditor { path, line });
                }
            }
        }
    }

    /// The pane and link id of the link from pane output at a point.
    fn link_at(&self, position: Point<Pixels>) -> Option<(u64, u32)> {
        let (col, row) = self.cell(position)?;
        let target = under(&self.placement.placed, col, row)?;
        let (local_col, local_row) = target.local(col, row)?;
        let pane = target.leaf.terminal()?.raw();
        let link = self
            .shared()
            .views
            .get(&pane)?
            .cell(local_col, local_row)?
            .link?;
        Some((pane, link))
    }

    fn on_move(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        let hover = self.link_at(event.position);
        if hover != self.hover_link {
            self.hover_link = hover;
            cx.notify();
        }
        // A move off the cell is a drag, not a click.
        if let Some(press) = self.link_press
            && self.cell(event.position) != Some(press.at)
        {
            self.link_press = None;
        }
        let Some(drag) = self.drag else {
            return;
        };
        if event.pressed_button.is_none() {
            self.drag = None;
            self.drop = None;
            cx.notify();
            return;
        }
        if let Drag::Held { .. } = drag {
            self.hold_to(event.position, cx);
            return;
        }
        let Some((col, row)) = self.cell(event.position) else {
            return;
        };
        match drag {
            Drag::Rule { leaf, side, last } => {
                let cells = match side {
                    Side::Right => i32::from(col) - i32::from(last.0),
                    _ => i32::from(row) - i32::from(last.1),
                };
                if cells != 0 {
                    self.drag = Some(Drag::Rule {
                        leaf,
                        side,
                        last: (col, row),
                    });
                    self.request(ToDaemon::DragRule { leaf, side, cells });
                }
            }
            Drag::Floating {
                leaf,
                start,
                geometry,
                resize,
            } => {
                let area = self.placement.area;
                let dx = (f32::from(col) - f32::from(start.0)) / f32::from(area.width.max(1));
                let dy = (f32::from(row) - f32::from(start.1)) / f32::from(area.height.max(1));
                let geometry = if resize {
                    Fractions {
                        width: geometry.width + dx,
                        height: geometry.height + dy,
                        ..geometry
                    }
                } else {
                    Fractions {
                        x: geometry.x + dx,
                        y: geometry.y + dy,
                        ..geometry
                    }
                };
                self.request(ToDaemon::MoveFloating { leaf, geometry });
            }
            Drag::Move { leaf } => {
                let drop = self.drop_at(leaf, col, row, event.modifiers.alt);
                if drop != self.drop {
                    self.drop = drop;
                    cx.notify();
                }
            }
            // Handled above, wherever the pointer is.
            Drag::Held { .. } => {}
            Drag::Select => {
                let Some(selection) = self.selection else {
                    return;
                };
                let Some(target) = self
                    .placement
                    .placed
                    .iter()
                    .find(|p| p.leaf.terminal().map(|pane| pane.raw()) == Some(selection.pane))
                else {
                    return;
                };
                let inner = target.inner;
                let head = (
                    col.clamp(inner.x, inner.right().saturating_sub(1)) - inner.x,
                    row.clamp(inner.y, inner.bottom().saturating_sub(1)) - inner.y,
                );
                if head != selection.head {
                    self.selection = Some(Selection { head, ..selection });
                    cx.notify();
                }
            }
            Drag::Pane => {
                if let Some(focused) = self.focused_placed() {
                    let button = event.pressed_button.unwrap_or(MouseButton::Left);
                    self.to_pane(&focused, col, row, button, MouseAction::Motion);
                }
            }
        }
    }

    fn on_release(&mut self, event: &MouseUpEvent, cx: &mut Context<Self>) {
        let press = self.link_press.take();
        let Some((col, row)) = self.cell(event.position) else {
            self.drag = None;
            self.drop = None;
            return;
        };
        if let Some(press) = press
            && press.at == (col, row)
        {
            self.drag = None;
            self.open_at(press.pane, press.local, cx);
            return;
        }
        match self.drag.take() {
            Some(Drag::Pane) => {
                if let Some(focused) = self.focused_placed() {
                    self.to_pane(&focused, col, row, event.button, MouseAction::Release);
                }
            }
            Some(Drag::Move { leaf }) => {
                if let Some(drop) = self.drop_at(leaf, col, row, event.modifiers.alt) {
                    self.request(ToDaemon::DropLeaf { leaf, drop });
                }
                self.drop = None;
                cx.notify();
            }
            _ => {}
        }
    }

    fn drop_at(&self, leaf: LeafId, col: u16, row: u16, float: bool) -> Option<Drop> {
        let placement = &self.placement;
        drop_at(&placement.placed, placement.area, leaf, col, row, float)
    }

    /// The cells a drop would give the moved leaf.
    fn preview(&self) -> Option<Cells> {
        let placement = &self.placement;
        let target = |id: LeafId| {
            placement
                .placed
                .iter()
                .find(|p| p.leaf.id == id)
                .map(|p| p.outer)
        };
        match self.drop? {
            Drop::Stack(id) => target(id),
            Drop::Beside(id, side) => {
                let outer = target(id)?;
                let (half_width, half_height) = (outer.width / 2, outer.height / 2);
                Some(match side {
                    Side::Left => Cells {
                        width: half_width,
                        ..outer
                    },
                    Side::Right => Cells {
                        x: outer.x + outer.width - half_width,
                        width: half_width,
                        ..outer
                    },
                    Side::Up => Cells {
                        height: half_height,
                        ..outer
                    },
                    Side::Down => Cells {
                        y: outer.y + outer.height - half_height,
                        height: half_height,
                        ..outer
                    },
                })
            }
            Drop::Float(geometry) => {
                let area = placement.area;
                let cells = |fraction: f32, length: u16| (fraction * f32::from(length)) as u16;
                Some(Cells {
                    x: area.x + cells(geometry.x, area.width),
                    y: area.y + cells(geometry.y, area.height),
                    width: cells(geometry.width, area.width),
                    height: cells(geometry.height, area.height),
                })
            }
        }
    }

    /// The wheel over the pane under the pointer, focused or not, which
    /// keeps the focus where it is. [`twyx_protocol::wheel`] says what it
    /// does there, as in the TUI. A trackpad moves the text with the
    /// fingers, and a program that asked for the mouse gets a report for
    /// each line of its travel.
    fn on_scroll(&mut self, event: &ScrollWheelEvent, cx: &mut Context<Self>) {
        if event.touch_phase == TouchPhase::Started {
            self.pane_wheel.restart();
        }
        let Some((col, row)) = self.cell(event.position) else {
            return;
        };
        let Some(target) = under(&self.placement.placed, col, row)
            .filter(|p| p.content)
            .cloned()
        else {
            return;
        };
        let Some(pane) = target.leaf.terminal().map(|pane| pane.raw()) else {
            return;
        };
        let (axis, turn) = turn(event.delta, self.metrics.line_height);
        let shared = Arc::clone(&self.shared);
        let shared = shared.lock().unwrap_or_else(|poison| poison.into_inner());
        let Some(view) = shared.views.get(&pane) else {
            return;
        };
        let over = Over {
            pane,
            view,
            running: running(&shared, pane),
            focused: Some(target.leaf.id) == self.placement.focus,
            copying: self.keymap.mode() == Mode::Copy,
            targets: shared.minor >= 18,
        };
        let wheel = match axis {
            Axis::Vertical => over.wheel(turn.is_up()),
            Axis::Sideways if over.sideways() => Wheel::Report,
            Axis::Sideways => Wheel::Nothing,
        };
        // A program that asked for the mouse gets a notch at a time.
        let notch = match wheel {
            Wheel::Nothing => return,
            Wheel::Report => 1,
            _ => self.notch,
        };
        let steps = self.pane_wheel.take(pane, axis, turn, notch);
        if steps == 0 {
            return;
        }
        if wheel == Wheel::Report {
            let button = match (axis, steps > 0) {
                (Axis::Vertical, true) => twyx_protocol::input::MouseButton::WheelUp,
                (Axis::Vertical, false) => twyx_protocol::input::MouseButton::WheelDown,
                (Axis::Sideways, true) => twyx_protocol::input::MouseButton::WheelLeft,
                (Axis::Sideways, false) => twyx_protocol::input::MouseButton::WheelRight,
            };
            let mods = keys::modifiers(&event.modifiers);
            let Some(report) = report(&target, (col, row), button, MouseAction::Press, mods) else {
                return;
            };
            for _ in 0..steps.unsigned_abs() {
                self.request(over.input(report.clone()));
            }
            return;
        }
        if wheel == Wheel::OpenCopy {
            self.keymap.open(Mode::Copy);
            self.copying = Some(pane);
            cx.notify();
        }
        for request in over.scroll(wheel, -steps) {
            self.request(request);
        }
    }

    /// Files dropped on a pane: their paths go into it as a paste, quoted
    /// for a shell, and the pane gets the focus, as the user goes on typing
    /// there. A pane that ended or is in copy mode takes nothing.
    fn on_files(&mut self, files: &ExternalPaths, at: Point<Pixels>, cx: &mut Context<Self>) {
        if self.covered() || files.paths().is_empty() {
            return;
        }
        let Some(target) = self
            .cell(at)
            .and_then(|(col, row)| under(&self.placement.placed, col, row))
            .filter(|p| p.content)
        else {
            return;
        };
        let leaf = target.leaf.id;
        let Some(pane) = target.leaf.terminal().map(|pane| pane.raw()) else {
            return;
        };
        let (running, minor) = {
            let shared = self.shared();
            (running(&shared, pane), shared.minor)
        };
        // Their paths are of this machine, and mean nothing on another.
        let view = self.shared().workspaces.view.clone();
        if let Some(machine) = view {
            self.shared().workspaces.message = Some(format!(
                "these files are on this machine, not on {machine}; nothing is pasted"
            ));
            cx.notify();
            return;
        }
        let copying = self.keymap.mode() == Mode::Copy;
        if !running || (copying && self.copying == Some(pane)) {
            return;
        }
        let paste = InputEvent::Paste(twyx_core::quote::words(files.paths()));
        if Some(leaf) == self.placement.focus {
            self.send(paste);
            return;
        }
        // Focus leaving a pane in copy mode closes copy mode there.
        if copying {
            self.request(ToDaemon::Copy(CopyAction::Exit));
            self.keymap.reset();
        }
        self.request(ToDaemon::FocusLeaf { leaf });
        self.request(if minor >= 18 {
            ToDaemon::InputTo { pane, event: paste }
        } else {
            ToDaemon::Input(paste)
        });
        cx.notify();
    }

    /// The tab-area cell under a window point.
    fn cell(&self, position: Point<Pixels>) -> Option<(u16, u16)> {
        self.placement.grid.as_ref()?.cell(position)
    }

    /// Connects on the first render, takes a clipboard write the pane asked
    /// for, and sends a resize when the tab area changed shape.
    fn sync(&mut self, area: gpui::Size<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let grid = (
            self.metrics.columns(area.width),
            self.metrics.rows(area.height),
        );
        if grid != self.grid {
            // The panes follow only if this client holds the lease.
            self.grid = grid;
            self.request(ToDaemon::Resize {
                cols: grid.0,
                rows: grid.1,
            });
        }
        if !self.connected {
            self.connected = true;
            self.start(cx);
        }

        let clipboard = self.shared().clipboard.take();
        if let Some(text) = clipboard {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
        let opens = std::mem::take(&mut self.shared().opens);
        for (pane, target) in opens {
            self.open_target(pane, target, cx);
        }

        if !self.focused_once {
            self.focused_once = true;
            self.focus.focus(window, cx);
        }
    }

    /// The tab area for this frame: each shown leaf, and where the mark is.
    fn scene(&mut self, grid: Grid, bounds: Bounds<Pixels>, tones: Tones, reduced: bool) -> Scene {
        let shared = Arc::clone(&self.shared);
        let shared = shared.lock().unwrap_or_else(|poison| poison.into_inner());
        let palette = paint::Palette {
            cursor: tones.accent,
            ..paint::Palette::of(tones.theme.variant)
        };
        let mut scene = Scene {
            grid: grid.clone(),
            bounds,
            leaves: Vec::new(),
            mark: None,
            preview: None,
            tones,
            palette,
            family: self.family,
        };
        // The preview reads the last placement, which the mouse used too.
        scene.preview = self.preview().map(|cells| grid.rect(cells));
        self.placement = Placement {
            grid: Some(grid.clone()),
            ..Placement::default()
        };
        let Some(tab) = shared.tab_info() else {
            self.mark = None;
            self.review_leaves.clear();
            self.document_leaves.clear();
            return scene;
        };
        // The leaves are placed at the leaseholder's tab area: another
        // client's smaller area pads them, a larger one crops them.
        let area = Cells {
            x: 0,
            y: 0,
            width: tab.cols,
            height: tab.rows,
        };
        let placed = tab.layout.place(area);
        // While something is open over the panes, it takes the keys and no
        // pane has the focus.
        let front = if self.front(&shared).is_some() {
            None
        } else {
            shared.leaf
        };
        self.review_leaves = placed
            .iter()
            .filter(|p| p.frame && p.content)
            .filter_map(|p| match p.leaf.content {
                Content::Review(worktree) => {
                    let mut bounds = grid.rect(p.inner);
                    bounds.origin -= grid.origin;
                    Some(ReviewLeaf {
                        leaf: p.leaf.id,
                        worktree,
                        bounds,
                        cols: p.inner.width,
                        focused: Some(p.leaf.id) == front,
                    })
                }
                Content::Pane(_) | Content::Document(_) => None,
            })
            .collect();
        self.document_leaves = placed
            .iter()
            .filter(|p| p.frame && p.content && matches!(p.leaf.content, Content::Document(_)))
            .map(|p| {
                let mut bounds = grid.rect(p.inner);
                bounds.origin -= grid.origin;
                DocumentLeaf {
                    leaf: p.leaf.id,
                    bounds,
                    focused: Some(p.leaf.id) == front,
                }
            })
            .collect();
        for each in &placed {
            if !each.frame {
                continue;
            }
            let focused = Some(each.leaf.id) == front;
            let title = shared.title(&each.leaf);
            let title = if each.floating {
                title
            } else {
                frame_title(&placed, title)
            };
            let view = each
                .leaf
                .terminal()
                .and_then(|pane| shared.views.get(&pane.raw()))
                .map(|view| {
                    let mut view = view.clone();
                    view.cursor.visible &= focused;
                    if let Some((pane, link)) = self.hover_link
                        && Some(pane) == each.leaf.terminal().map(|pane| pane.raw())
                    {
                        // The link under the mouse is underlined, all of it.
                        for cell in view.cells.iter_mut().flatten() {
                            if cell.link == Some(link) {
                                cell.underline = twyx_protocol::grid::Underline::Single;
                            }
                        }
                    }
                    view
                });
            // At the live screen, and in a pane that ended, there is nothing
            // to say: no holder scrolls its history any more.
            let position = view
                .as_ref()
                .filter(|_| {
                    each.content
                        && each
                            .leaf
                            .terminal()
                            .is_some_and(|pane| running(&shared, pane.raw()))
                })
                .and_then(View::position);
            let selection = self.selection.filter(|selection| {
                each.leaf.terminal().map(|pane| pane.raw()) == Some(selection.pane)
            });
            scene.leaves.push(Shown {
                placed: each.clone(),
                title,
                position,
                view,
                focused,
                selection,
            });
        }
        if let Some(focused) = placed.iter().find(|p| p.frame && Some(p.leaf.id) == front) {
            let to = grid.frame(focused.outer);
            let mark = self
                .mark
                .get_or_insert_with(|| FocusMark::at(focused.leaf.id, to));
            mark.go(focused.leaf.id, to, reduced);
            scene.mark = Some(mark.now(reduced));
        } else {
            self.mark = None;
        }
        self.placement = Placement {
            grid: Some(grid),
            area,
            focus: shared.leaf,
            floating: tab
                .layout
                .floating
                .iter()
                .map(|floating| (floating.leaf.id, floating.geometry))
                .collect(),
            mouse: placed
                .iter()
                .filter_map(|p| p.leaf.terminal())
                .map(|pane| pane.raw())
                .filter(|pane| {
                    shared
                        .views
                        .get(pane)
                        .is_some_and(|view| view.modes.mouse != MouseMode::Off)
                })
                .collect(),
            placed,
        };
        scene
    }
}

/// Takes one message from the daemon into the shared state; an answer to a
/// workspace action can ask for more.
fn receive(state: &mut Shared, message: FromDaemon) -> Option<Effect> {
    if let Some(dialog) = &mut state.dialog {
        dialog.hear(&message);
    }
    match message {
        FromDaemon::Workspace(workspace) => {
            let id = workspace.workspace;
            if state
                .workspace
                .as_ref()
                .is_some_and(|shown| shown.workspace != id)
            {
                // Another workspace: its emptiness is not the end of the
                // window.
                state.had_panes = false;
                state.asked = false;
            }
            if state.here {
                state.first.get_or_insert(id);
            }
            state.workspace = Some(workspace);
        }
        FromDaemon::Focus { tab, leaf } => {
            state.tab = tab;
            state.leaf = leaf;
        }
        FromDaemon::Snapshot { pane, body, .. } => {
            if let Ok(snapshot) = wire::decode_body::<Snapshot>(&body) {
                state.asked_screens.remove(&pane);
                state
                    .views
                    .entry(pane)
                    .or_insert_with(|| View::new(snapshot.screen.cols, snapshot.screen.rows))
                    .apply_snapshot(snapshot);
            }
        }
        FromDaemon::Frame { pane, body, .. } => {
            // A frame for a pane with no screen yet waits for its snapshot.
            if let (Some(view), Ok(frame)) = (
                state.views.get_mut(&pane),
                wire::decode_body::<Frame>(&body),
            ) {
                view.apply_frame(frame);
            }
        }
        FromDaemon::Clipboard { text, .. } => state.clipboard = Some(text),
        FromDaemon::Selected { text, .. } if !text.is_empty() => state.clipboard = Some(text),
        FromDaemon::Selected { .. } => {}
        FromDaemon::LineAt { pane, text, at } => {
            if let Some(target) = twyx_core::links::find(&text, at as usize) {
                state.opens.push((pane, target));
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
        | FromDaemon::Bells { .. }) => return Some(state.workspaces.answer(&answer)),
        // The form that asked heard them above.
        FromDaemon::TaskItems { .. } | FromDaemon::TaskItem { .. } => {}
        FromDaemon::Found(found) => state.found.push(found),
        FromDaemon::Review(info) => state.reviews.answer(info),
        FromDaemon::Document(text) => state.documents.answer(text),
        FromDaemon::Notes { worktree, notes } => {
            state.reviews.notes.insert(worktree, notes);
        }
        FromDaemon::Pane(info) => {
            state.panes.insert(info.pane, info);
        }
        FromDaemon::PaneClosed { pane } => {
            state.panes.remove(&pane);
            state.views.remove(&pane);
            state.asked_screens.remove(&pane);
        }
        // The answer to a client that comes back into this view.
        FromDaemon::Welcome(hello) => state.welcome(&hello),
        // `hear` took these.
        FromDaemon::Notify { .. } | FromDaemon::Bell { .. } => {}
        FromDaemon::Opened { .. }
        | FromDaemon::Switched { .. }
        | FromDaemon::Synced { .. }
        | FromDaemon::Loops(_)
        | FromDaemon::LoopSteps { .. }
        | FromDaemon::Loop(_)
        | FromDaemon::Recipes(_)
        | FromDaemon::RecipeOpened { .. }
        | FromDaemon::RecipeTrusted { .. }
        | FromDaemon::PaneText { .. }
        | FromDaemon::Unsupported { .. } => {}
    }
    None
}

fn focused_pane(state: &Shared) -> Option<u64> {
    Some(
        state
            .tab_info()?
            .layout
            .leaf(state.leaf?)?
            .terminal()?
            .raw(),
    )
}

/// Whether the pane's program runs, so it has a holder.
fn running(state: &Shared, pane: u64) -> bool {
    state
        .panes
        .get(&pane)
        .is_some_and(|info| info.state == PaneState::Running)
}

/// The `Lines` of a [`ScrollDelta`] one notch of a wheel turns: GPUI's
/// Linux backends count three, and macOS counts one for a slow notch and
/// more for a fast one.
const NOTCH_LINES: f32 = if cfg!(target_os = "macos") { 1.0 } else { 3.0 };

/// What one wheel event turned, along the way it turned most: a trackpad
/// mixes a little of the other into every swipe.
fn turn(delta: ScrollDelta, line_height: Pixels) -> (Axis, Turn) {
    let (x, y) = match delta {
        ScrollDelta::Lines(lines) => (lines.x, lines.y),
        ScrollDelta::Pixels(pixels) => (f32::from(pixels.x), f32::from(pixels.y)),
    };
    let (axis, by) = if x.abs() > y.abs() {
        (Axis::Sideways, x)
    } else {
        (Axis::Vertical, y)
    };
    let turn = match delta {
        ScrollDelta::Lines(_) => Turn::Notches(by / NOTCH_LINES),
        ScrollDelta::Pixels(_) => Turn::Lines(by / f32::from(line_height).max(1.0)),
    };
    (axis, turn)
}

/// A mouse event in a pane's own cells, cut to its edges.
fn report(
    placed: &Placed,
    (col, row): (u16, u16),
    button: twyx_protocol::input::MouseButton,
    action: MouseAction,
    mods: Modifiers,
) -> Option<InputEvent> {
    let inner = placed.inner;
    if inner.width == 0 || inner.height == 0 {
        return None;
    }
    Some(InputEvent::Mouse(MouseEvent {
        col: col.clamp(inner.x, inner.right() - 1) - inner.x,
        row: row.clamp(inner.y, inner.bottom() - 1) - inner.y,
        button,
        action,
        mods,
        pixel_col: None,
        pixel_row: None,
    }))
}

fn mouse_button(button: MouseButton) -> twyx_protocol::input::MouseButton {
    match button {
        MouseButton::Left => twyx_protocol::input::MouseButton::Left,
        MouseButton::Right => twyx_protocol::input::MouseButton::Right,
        MouseButton::Middle => twyx_protocol::input::MouseButton::Middle,
        _ => twyx_protocol::input::MouseButton::None,
    }
}

/// The system's notification sound, played beside the notification.
// workaround: upstream draft gpui-notification-sound
fn notice_sound() {
    let (program, args): (&str, &[&str]) = if cfg!(target_os = "macos") {
        ("afplay", &["/System/Library/Sounds/Glass.aiff"])
    } else {
        ("canberra-gtk-play", &["--id", "message-new-instant"])
    };
    let played = std::process::Command::new(program)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
    if let Ok(mut child) = played {
        std::thread::spawn(move || child.wait());
    }
}

/// What came of dialling this machine's daemon.
struct Dialled {
    connection: anyhow::Result<connection::Connection>,
    /// Whether the repository the app started in has its workspace open.
    opened: bool,
}

/// Connects to this machine's daemon: as a client that shows the workspace
/// in `view`, or as one at rest while another machine is in view.
fn dial_home(
    paths: &Paths,
    (cols, rows): (u16, u16),
    view: Option<Option<u64>>,
    mut opened: bool,
) -> Dialled {
    let mut shown = view.flatten();
    // Started in a repository, the first window shows its workspace, as
    // `twyx` does.
    if !opened {
        match connection::open_here(paths) {
            Ok(here) => {
                opened = true;
                shown = shown.or(here);
            }
            Err(error) => eprintln!("twyx-desktop: {error:#}"),
        }
    }
    // The window has no prompt yet, so a daemon from another build that
    // other clients use is kept rather than replaced.
    let connection = connection::attach(paths, cols, rows, view.is_some(), shown, |others| {
        eprintln!("twyx-desktop: the daemon runs another build; {others} other clients use it");
        false
    });
    Dialled { connection, opened }
}

fn working_directory() -> String {
    std::env::current_dir()
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_else(|_| "/".to_owned())
}

impl Render for Terminal {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (docked, overlaid) = {
            let mut shared = self.shared();
            let (workspace, leaf, panes) =
                (shared.workspace.clone(), shared.leaf, shared.panes.clone());
            shared.workspaces.refresh(workspace.as_ref(), leaf, &panes);
            let docked = shared.workspaces.docked;
            (docked, !docked && self.keymap.mode() == Mode::Workspace)
        };
        let viewport = window.viewport_size();
        let left = if docked { px(DESKTOP.sidebar) } else { px(0.0) };
        let area = size(
            (viewport.width - left).max(px(0.0)),
            (viewport.height - px(DESKTOP.tab_bar + DESKTOP.status_bar)).max(px(0.0)),
        );
        self.sync(area, window, cx);

        let tones = self.tones(window);
        // The panes' programs read the paper they are shown on.
        let sheet = twyx_core::theme::Sheet::of(tones.theme.variant);
        let colours = twyx_protocol::holder::PaneColours {
            paper: [sheet.paper.r, sheet.paper.g, sheet.paper.b],
            ink: [sheet.ink.r, sheet.ink.g, sheet.ink.b],
        };
        if self.daemon.is_some() && self.colours_sent != Some(colours) {
            self.colours_sent = Some(colours);
            self.request(ToDaemon::Colours(colours));
        }
        let reduced = cx.reduce_motion();
        let origin = point(left, px(DESKTOP.tab_bar));
        let grid = Grid {
            origin,
            metrics: self.metrics.clone(),
        };
        let scene = Arc::new(self.scene(grid, Bounds::new(origin, area), tones, reduced));
        let review_leaves = self.review_leaves.clone();
        let floating_reviews: HashSet<LeafId> = scene
            .leaves
            .iter()
            .filter(|shown| shown.placed.floating)
            .map(|shown| shown.placed.leaf.id)
            .collect();
        let (tiled, floating): (Vec<ReviewLeaf>, Vec<ReviewLeaf>) = review_leaves
            .into_iter()
            .partition(|shown| !floating_reviews.contains(&shown.leaf));
        let tiled: Vec<_> = tiled
            .into_iter()
            .map(|shown| self.review_leaf(shown, tones, cx))
            .collect();
        let mut floating: Vec<_> = floating
            .into_iter()
            .map(|shown| self.review_leaf(shown, tones, cx))
            .collect();
        let (tiled_documents, floating_documents): (Vec<DocumentLeaf>, Vec<DocumentLeaf>) = self
            .document_leaves
            .clone()
            .into_iter()
            .partition(|shown| !floating_reviews.contains(&shown.leaf));
        let tiled: Vec<_> = tiled
            .into_iter()
            .chain(
                tiled_documents
                    .into_iter()
                    .map(|shown| self.document_leaf(shown, tones, cx)),
            )
            .collect();
        floating.extend(
            floating_documents
                .into_iter()
                .map(|shown| self.document_leaf(shown, tones, cx)),
        );
        let over = Arc::clone(&scene);
        let selecting = matches!(self.drag, Some(Drag::Held { .. })).then(|| cx.entity());
        let tab_bar = self.tab_bar(tones, reduced, cx);
        let status_bar = self.status_bar(tones, cx);
        let sheet = self.keys.then(|| self.key_sheet(tones, window));
        if self.list.is_none() && self.picker.is_none() && self.finder.is_none() {
            self.sheet_mark = None;
        }
        let list = self
            .list
            .map(|list| self.list_sheet(list, tones, reduced, window, cx));
        if let Some(dialog) = &mut self.shared().dialog {
            dialog::fit(dialog, window);
        }
        let dialog = self
            .shared()
            .dialog
            .clone()
            .map(|dialog| self.dialog_sheet(&dialog, tones, window));
        self.fading = false;
        let sidebar = (docked || overlaid).then(|| self.sidebar(tones, reduced, cx));
        let picker = self
            .picker
            .clone()
            .map(|picker| self.palette_sheet(&picker, tones, reduced, window, cx));
        let finder = self
            .finder
            .clone()
            .map(|finder| self.find_sheet(&finder, tones, reduced, window, cx));
        if self.mark.is_some_and(|mark| mark.moving(reduced))
            || self.tab_mark.is_some_and(|mark| mark.moving(reduced))
            || self.sheet_mark.is_some_and(|mark| mark.moving(reduced))
            || self.fading
        {
            window.request_animation_frame();
        }

        let main = div()
            .flex_1()
            .h_full()
            .min_w(px(0.0))
            .flex()
            .flex_col()
            .child(tab_bar)
            .child(
                div()
                    .flex_1()
                    .relative()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, event: &MouseDownEvent, _, cx| {
                            this.on_press(event, cx);
                            cx.stop_propagation();
                        }),
                    )
                    .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                        this.on_move(event, cx);
                    }))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|this, event: &MouseUpEvent, _, cx| {
                            this.on_release(event, cx);
                            cx.stop_propagation();
                        }),
                    )
                    // A drag let go outside the panes lands nowhere.
                    .on_mouse_up_out(
                        MouseButton::Left,
                        cx.listener(|this, _: &MouseUpEvent, _, cx| {
                            if this.drag.take().is_some() {
                                this.drop = None;
                                cx.notify();
                            }
                        }),
                    )
                    .on_scroll_wheel(cx.listener(|this, event: &ScrollWheelEvent, _, cx| {
                        this.touched();
                        if !this.covered() {
                            this.on_scroll(event, cx);
                        }
                        cx.stop_propagation();
                    }))
                    // GPUI hovers nothing after a key until the mouse moves,
                    // and files dragged in from another app are no mouse
                    // move to it: their drop would find no element. The move
                    // is told as one.
                    .on_drag_move::<ExternalPaths>(|event, window, cx| {
                        if window.last_input_was_keyboard() {
                            let moved = PlatformInput::MouseMove(event.event.clone());
                            window.defer(cx, |window, cx| {
                                window.dispatch_event(moved, cx);
                            });
                        }
                    })
                    .on_drop(cx.listener(|this, files: &ExternalPaths, window, cx| {
                        this.on_files(files, window.mouse_position(), cx);
                    }))
                    .child(
                        canvas(
                            |_, _, _| {},
                            move |bounds, _, window, cx| {
                                panes::paint(&scene, Layer::Tiled, window, cx);
                                let Some(terminal) = selecting else {
                                    return;
                                };
                                // A selection goes on past the panes, and
                                // past the window.
                                window.on_mouse_event(
                                    move |event: &MouseMoveEvent, phase, _, cx| {
                                        if phase.bubble() && !bounds.contains(&event.position) {
                                            terminal.update(cx, |this, cx| this.on_move(event, cx));
                                        }
                                    },
                                );
                            },
                        )
                        .absolute()
                        .size_full(),
                    )
                    // The review leaves lie between the tiled panes and the
                    // floating layer.
                    .children(tiled)
                    .child(
                        canvas(
                            |_, _, _| {},
                            move |_, _, window, cx| {
                                panes::paint(&over, Layer::Floating, window, cx);
                            },
                        )
                        .absolute()
                        .size_full(),
                    )
                    .children(floating),
            )
            .child(status_bar);

        let mut root = div()
            .size_full()
            .relative()
            .flex()
            .flex_row()
            .bg(tones.paper)
            .text_color(tones.ink)
            .font_family(self.family)
            .text_size(px(DESKTOP.size.body))
            .track_focus(&self.focus)
            .capture_key_down(cx.listener(|this, _, _, _| this.touched()))
            .capture_any_mouse_down(cx.listener(|this, _, _, _| this.touched()))
            .on_key_down(cx.listener(Self::on_key));
        match sidebar {
            Some(sidebar) if docked => root = root.child(sidebar).child(main),
            Some(sidebar) => {
                // In workspace mode an undocked sidebar shows over the panes.
                root = root.child(main).child(
                    div()
                        .absolute()
                        .left(px(0.0))
                        .top(px(DESKTOP.tab_bar))
                        .bottom(px(DESKTOP.status_bar))
                        // The panes under it take no wheel and no drop.
                        .occlude()
                        .child(sidebar.h_full()),
                );
            }
            None => root = root.child(main),
        }
        root.children(sheet)
            .children(picker)
            .children(finder)
            .children(list)
            .children(dialog)
    }
}

#[cfg(test)]
mod tests {
    use super::{notice_tag, noticed};

    #[test]
    fn a_notification_leads_back_to_its_machine_and_pane() {
        for (machine, pane) in [
            (None, Some(7)),
            (None, None),
            (Some("workbox".to_owned()), Some(7)),
            (Some("a/b".to_owned()), None),
        ] {
            let tag = notice_tag(&machine, pane);
            assert_eq!(noticed(&tag), (machine, pane), "{tag}");
        }
    }

    use super::*;

    #[test]
    fn a_wheels_notch_and_a_trackpads_line_are_told_apart() {
        let line = px(20.0);
        let lines = |x, y| turn(ScrollDelta::Lines(point(x, y)), line);
        assert_eq!(
            lines(0.0, NOTCH_LINES),
            (Axis::Vertical, Turn::Notches(1.0))
        );
        assert_eq!(
            lines(-NOTCH_LINES, 0.0),
            (Axis::Sideways, Turn::Notches(-1.0))
        );
        let pixels = |x, y| turn(ScrollDelta::Pixels(point(px(x), px(y))), line);
        assert_eq!(pixels(3.0, -10.0), (Axis::Vertical, Turn::Lines(-0.5)));
        assert_eq!(pixels(30.0, 10.0), (Axis::Sideways, Turn::Lines(1.5)));
    }
}
