//! The keymap both clients share: the prefix, command mode, the sticky
//! modes, and what each key does in each.
//!
//! Every key goes to the focused pane except the prefix and the keys the
//! user binds without it, which are none by default. The prefix opens
//! command mode for one key; a mode key there opens a sticky mode, which
//! stays until Esc or a key that makes, closes or names something. The
//! prefix twice sends the prefix to the pane.

use std::fmt;
use std::str::FromStr;

use crate::layout::Side;

/// A key as the keymap sees it: shifted characters are their own keys, so
/// `H` and `|` need no shift modifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Chord {
    pub key: Key,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Key {
    Char(char),
    Enter,
    Tab,
    Backspace,
    Escape,
    Delete,
    Insert,
    Home,
    End,
    PageUp,
    PageDown,
    Up,
    Down,
    Left,
    Right,
    F(u8),
}

impl Chord {
    pub const fn plain(key: Key) -> Self {
        Self {
            key,
            ctrl: false,
            alt: false,
            shift: false,
        }
    }

    pub const fn ctrl(key: Key) -> Self {
        Self {
            ctrl: true,
            ..Self::plain(key)
        }
    }

    /// The chord as twyx takes it: `ctrl-[` is Escape, as a legacy terminal
    /// sends it, so it leaves a mode or a dialog in a kitty keyboard
    /// terminal too, which reports it as its own key.
    pub const fn as_taken(self) -> Self {
        match self {
            Self {
                key: Key::Char('['),
                ctrl: true,
                alt,
                ..
            } => Self {
                alt,
                ..Self::plain(Key::Escape)
            },
            chord => chord,
        }
    }

    /// Whether the chord can be a key without the prefix: one with `ctrl` or
    /// `alt`, or a function key, so typed text still reaches the pane.
    pub const fn fits_without_prefix(self) -> bool {
        self.ctrl || self.alt || matches!(self.key, Key::F(_))
    }
}

const NAMED: &[(&str, Key)] = &[
    ("enter", Key::Enter),
    ("tab", Key::Tab),
    ("backspace", Key::Backspace),
    ("esc", Key::Escape),
    ("delete", Key::Delete),
    ("insert", Key::Insert),
    ("home", Key::Home),
    ("end", Key::End),
    ("pageup", Key::PageUp),
    ("pagedown", Key::PageDown),
    ("up", Key::Up),
    ("down", Key::Down),
    ("left", Key::Left),
    ("right", Key::Right),
    ("space", Key::Char(' ')),
];

impl FromStr for Chord {
    type Err = String;

    /// `ctrl-g`, `alt-shift-left`, `H`, `|`, `f5`, `space`.
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let mut chord = Chord::plain(Key::Escape);
        let mut rest = text;
        loop {
            let lower = rest.to_ascii_lowercase();
            let modifier = ["ctrl-", "alt-", "shift-"]
                .into_iter()
                .find(|prefix| lower.starts_with(prefix) && rest.len() > prefix.len());
            match modifier {
                Some("ctrl-") => chord.ctrl = true,
                Some("alt-") => chord.alt = true,
                Some(_) => chord.shift = true,
                None => break,
            }
            rest = &rest[modifier.map_or(0, str::len)..];
        }
        let lower = rest.to_ascii_lowercase();
        chord.key = if let Some((_, key)) = NAMED.iter().find(|(name, _)| *name == lower) {
            *key
        } else if let Some(number) = lower.strip_prefix('f').and_then(|n| n.parse::<u8>().ok())
            && (1..=35).contains(&number)
        {
            Key::F(number)
        } else {
            let mut chars = rest.chars();
            match (chars.next(), chars.next()) {
                (Some(ch), None) => Key::Char(ch),
                _ => return Err(format!("{text:?} is not a key")),
            }
        };
        Ok(chord)
    }
}

impl fmt::Display for Chord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.ctrl {
            f.write_str("ctrl-")?;
        }
        if self.alt {
            f.write_str("alt-")?;
        }
        if self.shift {
            f.write_str("shift-")?;
        }
        match self.key {
            Key::Char(' ') => f.write_str("space"),
            Key::Char(ch) => write!(f, "{ch}"),
            Key::F(number) => write!(f, "f{number}"),
            key => {
                let name = NAMED
                    .iter()
                    .find(|(_, named)| *named == key)
                    .map_or("?", |(name, _)| name);
                f.write_str(name)
            }
        }
    }
}

/// Where the keys go.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Mode {
    /// Keys go to the focused pane, but the prefix and the keys bound
    /// without it (`[keys.normal]`).
    Normal,
    /// One key after the prefix.
    Command,
    Pane,
    Tab,
    Resize,
    Move,
    Floating,
    /// Moves a cursor over the pane's screen and scrollback, selects and
    /// copies.
    Copy,
    /// Moves through the sidebar's projects, worktrees, workspaces and
    /// panes, and runs worktree actions.
    Workspace,
}

impl Mode {
    /// The modes a user can bind keys in, with their config names.
    pub const BOUND: [(Mode, &'static str); 8] = [
        (Mode::Command, "command"),
        (Mode::Pane, "pane"),
        (Mode::Tab, "tab"),
        (Mode::Resize, "resize"),
        (Mode::Move, "move"),
        (Mode::Floating, "floating"),
        (Mode::Copy, "copy"),
        (Mode::Workspace, "workspace"),
    ];

    pub fn name(self) -> &'static str {
        match self {
            Mode::Normal => "normal",
            Mode::Command => "command",
            Mode::Pane => "pane",
            Mode::Tab => "tab",
            Mode::Resize => "resize",
            Mode::Move => "move",
            Mode::Floating => "floating",
            Mode::Copy => "copy",
            Mode::Workspace => "workspace",
        }
    }
}

/// Where a copy mode key moves the copy cursor.
///
/// The holder protocol carries it, so it only grows at its end, and a
/// motion from a later holder minor goes only to a holder that has it; see
/// [`CopyMotion::holder_minor`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum CopyMotion {
    Left,
    Right,
    Up,
    Down,
    WordForward,
    WordBack,
    LineStart,
    LineEnd,
    Top,
    Bottom,
    PageUp,
    PageDown,
    HalfPageUp,
    HalfPageDown,
    /// To the last character of this word or the next. Since holder minor 8.
    WordEnd,
    /// To the start of the next run of characters that are not blank: a
    /// WORD, as vim calls it. Since holder minor 8.
    BigWordForward,
    /// To the start of this WORD or the one before. Since holder minor 8.
    BigWordBack,
    /// To the last character of this WORD or the next. Since holder minor 8.
    BigWordEnd,
    /// To the shell prompt above the copy cursor, by the prompt marks
    /// (OSC 133) the shell sends. Since holder minor 8.
    PreviousPrompt,
    /// To the shell prompt below the copy cursor. Since holder minor 8.
    NextPrompt,
}

impl CopyMotion {
    /// The first holder protocol minor that reads this motion.
    pub fn holder_minor(self) -> u16 {
        match self {
            CopyMotion::WordEnd
            | CopyMotion::BigWordForward
            | CopyMotion::BigWordBack
            | CopyMotion::BigWordEnd
            | CopyMotion::PreviousPrompt
            | CopyMotion::NextPrompt => 8,
            _ => 1,
        }
    }
}

const MOTIONS: [(CopyMotion, &str); 20] = [
    (CopyMotion::Left, "left"),
    (CopyMotion::Right, "right"),
    (CopyMotion::Up, "up"),
    (CopyMotion::Down, "down"),
    (CopyMotion::WordForward, "word-forward"),
    (CopyMotion::WordBack, "word-back"),
    (CopyMotion::LineStart, "line-start"),
    (CopyMotion::LineEnd, "line-end"),
    (CopyMotion::Top, "top"),
    (CopyMotion::Bottom, "bottom"),
    (CopyMotion::PageUp, "page-up"),
    (CopyMotion::PageDown, "page-down"),
    (CopyMotion::HalfPageUp, "half-page-up"),
    (CopyMotion::HalfPageDown, "half-page-down"),
    (CopyMotion::WordEnd, "word-end"),
    (CopyMotion::BigWordForward, "big-word-forward"),
    (CopyMotion::BigWordBack, "big-word-back"),
    (CopyMotion::BigWordEnd, "big-word-end"),
    (CopyMotion::PreviousPrompt, "previous-prompt"),
    (CopyMotion::NextPrompt, "next-prompt"),
];

/// What a key can do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    SplitRight,
    SplitDown,
    NewStacked,
    NewFloating,
    NewTab,
    ClosePane,
    RunAgain,
    /// Resume an ended pane's agent session, after a confirmation.
    Resume,
    /// Offer the agent integrations again.
    Integrations,
    /// Show the inbox.
    Inbox,
    /// Start a task: new worktrees with an agent and a prompt.
    NewTask,
    /// Start a loop: an agent run as fresh steps in this worktree.
    NewLoop,
    /// Show the review of this worktree.
    Review,
    /// Show this worktree's checks and their results.
    Checks,
    /// Show what stops this worktree's branch from landing.
    Landing,
    /// Choose a file of this workspace to open in Neovim.
    OpenFile,
    /// Find text in this workspace's files.
    FindInFiles,
    /// Show this workspace's file tree in the sidebar, or the spaces again.
    Files,
    Focus(Side),
    Resize(Side),
    Swap(Side),
    MoveFloating(Side),
    ToggleZoom,
    ToggleFloating,
    NextTab,
    PreviousTab,
    GoToTab(u8),
    CloseTab,
    RenameTab,
    Palette,
    /// Show every bound key, by mode.
    Help,
    Detach,
    Enter(Mode),
    CopyMove(CopyMotion),
    CopySelect,
    CopySelectLine,
    CopyYank,
    /// Search down, toward newer output.
    CopySearch,
    /// Search up, toward older output.
    CopySearchBack,
    /// The next match in the direction of the last search.
    CopyNext,
    /// The next match against the direction of the last search.
    CopyPrevious,
    ToggleSidebar,
    Switcher,
    SidebarUp,
    SidebarDown,
    SidebarOpen,
    NextWorkspace,
    PreviousWorkspace,
    NewWorktree,
    RemoveWorktree,
    SetupWorktree,
    /// Ask for a directory and open it as a project.
    OpenProject,
    /// Focus the pane this tab had the focus on before.
    LastPane,
    /// Show the tab this workspace showed before.
    LastTab,
    /// Show the workspace this client showed before.
    LastWorkspace,
    /// Show the workspace at this place in the sidebar, from 1.
    GoToWorkspace(u8),
    /// Run the keymap's program at this index in a new pane; see
    /// [`Keymap::run`].
    Run(u16),
    /// Move the shown tab one place left in the tab bar, wrapping at the
    /// ends.
    MoveTabLeft,
    /// Move the shown tab one place right in the tab bar, wrapping at the
    /// ends.
    MoveTabRight,
}

const SIDES: [(Side, &str); 4] = [
    (Side::Left, "left"),
    (Side::Down, "down"),
    (Side::Up, "up"),
    (Side::Right, "right"),
];

impl Command {
    /// The config name, as `focus-left` or `mode-pane`.
    pub fn name(self) -> String {
        let side = |side: Side| {
            SIDES
                .iter()
                .find(|(named, _)| *named == side)
                .map_or("", |(_, name)| name)
        };
        match self {
            Command::SplitRight => "split-right".to_owned(),
            Command::SplitDown => "split-down".to_owned(),
            Command::NewStacked => "new-stacked".to_owned(),
            Command::NewFloating => "new-floating".to_owned(),
            Command::NewTab => "new-tab".to_owned(),
            Command::ClosePane => "close-pane".to_owned(),
            Command::RunAgain => "run-again".to_owned(),
            Command::Resume => "resume".to_owned(),
            Command::Integrations => "install-integrations".to_owned(),
            Command::Inbox => "inbox".to_owned(),
            Command::NewTask => "new-task".to_owned(),
            Command::NewLoop => "new-loop".to_owned(),
            Command::Review => "review".to_owned(),
            Command::Checks => "checks".to_owned(),
            Command::Landing => "landing".to_owned(),
            Command::OpenFile => "open-file".to_owned(),
            Command::FindInFiles => "find-in-files".to_owned(),
            Command::Files => "files".to_owned(),
            Command::Focus(s) => format!("focus-{}", side(s)),
            Command::Resize(s) => format!("resize-{}", side(s)),
            Command::Swap(s) => format!("swap-{}", side(s)),
            Command::MoveFloating(s) => format!("move-floating-{}", side(s)),
            Command::ToggleZoom => "toggle-zoom".to_owned(),
            Command::ToggleFloating => "toggle-floating".to_owned(),
            Command::NextTab => "next-tab".to_owned(),
            Command::PreviousTab => "previous-tab".to_owned(),
            Command::GoToTab(n) => format!("go-to-tab-{n}"),
            Command::CloseTab => "close-tab".to_owned(),
            Command::RenameTab => "rename-tab".to_owned(),
            Command::Palette => "palette".to_owned(),
            Command::Help => "help".to_owned(),
            Command::Detach => "detach".to_owned(),
            Command::Enter(mode) => format!("mode-{}", mode.name()),
            Command::CopyMove(motion) => format!(
                "copy-{}",
                MOTIONS
                    .iter()
                    .find(|(named, _)| *named == motion)
                    .map_or("", |(_, name)| name)
            ),
            Command::CopySelect => "copy-select".to_owned(),
            Command::CopySelectLine => "copy-select-line".to_owned(),
            Command::CopyYank => "copy-yank".to_owned(),
            Command::CopySearch => "copy-search".to_owned(),
            Command::CopySearchBack => "copy-search-back".to_owned(),
            Command::CopyNext => "copy-next".to_owned(),
            Command::CopyPrevious => "copy-previous".to_owned(),
            Command::ToggleSidebar => "toggle-sidebar".to_owned(),
            Command::Switcher => "switcher".to_owned(),
            Command::SidebarUp => "sidebar-up".to_owned(),
            Command::SidebarDown => "sidebar-down".to_owned(),
            Command::SidebarOpen => "sidebar-open".to_owned(),
            Command::NextWorkspace => "next-workspace".to_owned(),
            Command::PreviousWorkspace => "previous-workspace".to_owned(),
            Command::NewWorktree => "new-worktree".to_owned(),
            Command::RemoveWorktree => "remove-worktree".to_owned(),
            Command::SetupWorktree => "setup-worktree".to_owned(),
            Command::OpenProject => "open-project".to_owned(),
            Command::LastPane => "last-pane".to_owned(),
            Command::LastTab => "last-tab".to_owned(),
            Command::LastWorkspace => "last-workspace".to_owned(),
            Command::GoToWorkspace(n) => format!("go-to-workspace-{n}"),
            // A program has no name of its own; the key sheet shows it.
            Command::Run(_) => "run".to_owned(),
            Command::MoveTabLeft => "move-tab-left".to_owned(),
            Command::MoveTabRight => "move-tab-right".to_owned(),
        }
    }

    /// The word the hint bar shows.
    pub fn hint(self) -> String {
        match self {
            Command::SplitRight => "right".to_owned(),
            Command::SplitDown => "down".to_owned(),
            Command::NewStacked => "stack".to_owned(),
            Command::NewFloating => "new".to_owned(),
            Command::NewTab => "new".to_owned(),
            Command::ClosePane | Command::CloseTab => "close".to_owned(),
            Command::RunAgain => "run again".to_owned(),
            Command::Resume => "resume".to_owned(),
            Command::Integrations => "integrations".to_owned(),
            Command::Inbox => "inbox".to_owned(),
            Command::NewTask => "task".to_owned(),
            Command::NewLoop => "loop".to_owned(),
            Command::Review => "review".to_owned(),
            Command::Checks => "checks".to_owned(),
            Command::Landing => "landing".to_owned(),
            Command::OpenFile => "open file".to_owned(),
            Command::FindInFiles => "find".to_owned(),
            Command::Files => "files".to_owned(),
            Command::Focus(_) => "focus".to_owned(),
            Command::Resize(_) => "resize".to_owned(),
            Command::Swap(_) => "move".to_owned(),
            Command::MoveFloating(_) => "move".to_owned(),
            Command::ToggleZoom => "zoom".to_owned(),
            Command::ToggleFloating => "float".to_owned(),
            Command::NextTab => "next".to_owned(),
            Command::PreviousTab => "previous".to_owned(),
            Command::GoToTab(_) => "go to tab".to_owned(),
            Command::RenameTab => "rename".to_owned(),
            Command::Palette => "palette".to_owned(),
            Command::Help => "keys".to_owned(),
            Command::Detach => "detach".to_owned(),
            Command::Enter(mode) => mode.name().to_owned(),
            Command::CopyMove(motion) => match motion {
                CopyMotion::Left | CopyMotion::Right | CopyMotion::Up | CopyMotion::Down => "move",
                CopyMotion::WordForward => "next word",
                CopyMotion::WordBack => "previous word",
                CopyMotion::WordEnd => "word end",
                CopyMotion::BigWordForward => "next WORD",
                CopyMotion::BigWordBack => "previous WORD",
                CopyMotion::BigWordEnd => "WORD end",
                CopyMotion::PreviousPrompt => "previous prompt",
                CopyMotion::NextPrompt => "next prompt",
                CopyMotion::LineStart => "line start",
                CopyMotion::LineEnd => "line end",
                CopyMotion::Top => "top",
                CopyMotion::Bottom => "end",
                CopyMotion::HalfPageUp => "half page up",
                CopyMotion::HalfPageDown => "half page down",
                CopyMotion::PageUp => "page up",
                CopyMotion::PageDown => "page down",
            }
            .to_owned(),
            Command::CopySelect => "select".to_owned(),
            Command::CopySelectLine => "select line".to_owned(),
            Command::CopyYank => "copy".to_owned(),
            Command::CopySearch => "search".to_owned(),
            Command::CopySearchBack => "search up".to_owned(),
            Command::CopyNext => "next match".to_owned(),
            Command::CopyPrevious => "previous match".to_owned(),
            Command::ToggleSidebar => "sidebar".to_owned(),
            Command::Switcher => "switch".to_owned(),
            Command::SidebarUp | Command::SidebarDown => "move".to_owned(),
            Command::SidebarOpen => "open".to_owned(),
            Command::NextWorkspace | Command::PreviousWorkspace => "workspace".to_owned(),
            Command::NewWorktree => "new worktree".to_owned(),
            Command::RemoveWorktree => "remove".to_owned(),
            Command::SetupWorktree => "set up".to_owned(),
            Command::OpenProject => "open project".to_owned(),
            Command::LastPane => "last pane".to_owned(),
            Command::LastTab => "last tab".to_owned(),
            Command::LastWorkspace => "last workspace".to_owned(),
            Command::GoToWorkspace(_) => "go to workspace".to_owned(),
            Command::Run(_) => "run".to_owned(),
            Command::MoveTabLeft | Command::MoveTabRight => "move tab".to_owned(),
        }
    }

    /// Whether a sticky mode closes after this command, as Zellij's do:
    /// it makes, closes, names or shows something, and nobody presses it
    /// twice in a row. Moving the focus, resizing and the copy motions
    /// stay.
    pub fn ends_mode(self) -> bool {
        matches!(
            self,
            Command::SplitRight
                | Command::SplitDown
                | Command::NewStacked
                | Command::NewFloating
                | Command::NewTab
                | Command::ClosePane
                | Command::CloseTab
                | Command::RenameTab
                | Command::RunAgain
                | Command::Resume
                | Command::ToggleFloating
                | Command::ToggleZoom
                | Command::GoToTab(_)
                | Command::LastPane
                | Command::LastTab
                | Command::LastWorkspace
                | Command::GoToWorkspace(_)
                | Command::Run(_)
        )
    }

    /// Whether the command acts in copy mode, on the copy cursor: the
    /// commands of `[keys.copy]`.
    pub fn is_copy(self) -> bool {
        matches!(
            self,
            Command::CopyMove(_)
                | Command::CopySelect
                | Command::CopySelectLine
                | Command::CopyYank
                | Command::CopySearch
                | Command::CopySearchBack
                | Command::CopyNext
                | Command::CopyPrevious
        )
    }

    /// Every command, in the order the palette lists them. A program a
    /// key runs is the user's, not one of these.
    pub fn every() -> Vec<Command> {
        let mut all = vec![
            Command::SplitRight,
            Command::SplitDown,
            Command::NewStacked,
            Command::NewFloating,
            Command::NewTab,
            Command::ClosePane,
            Command::RunAgain,
            Command::Resume,
            Command::Integrations,
            Command::Inbox,
            Command::NewTask,
            Command::NewLoop,
            Command::Review,
            Command::Checks,
            Command::Landing,
            Command::OpenFile,
            Command::FindInFiles,
            Command::Files,
            Command::ToggleZoom,
            Command::ToggleFloating,
            Command::NextTab,
            Command::PreviousTab,
            Command::CloseTab,
            Command::RenameTab,
            Command::Palette,
            Command::Help,
            Command::Detach,
            Command::ToggleSidebar,
            Command::Switcher,
            Command::NextWorkspace,
            Command::PreviousWorkspace,
            Command::NewWorktree,
            Command::RemoveWorktree,
            Command::SetupWorktree,
            Command::OpenProject,
            Command::SidebarUp,
            Command::SidebarDown,
            Command::SidebarOpen,
        ];
        for (side, _) in SIDES {
            all.extend([
                Command::Focus(side),
                Command::Resize(side),
                Command::Swap(side),
                Command::MoveFloating(side),
            ]);
        }
        all.extend((1..=9).map(Command::GoToTab));
        all.extend([Command::LastPane, Command::LastTab, Command::LastWorkspace]);
        all.extend((1..=9).map(Command::GoToWorkspace));
        all.extend([Command::MoveTabLeft, Command::MoveTabRight]);
        all.extend(MOTIONS.iter().map(|(motion, _)| Command::CopyMove(*motion)));
        all.extend([
            Command::CopySelect,
            Command::CopySelectLine,
            Command::CopyYank,
            Command::CopySearch,
            Command::CopySearchBack,
            Command::CopyNext,
            Command::CopyPrevious,
        ]);
        all.extend(
            Mode::BOUND
                .iter()
                .filter(|(mode, _)| *mode != Mode::Command)
                .map(|(mode, _)| Command::Enter(*mode)),
        );
        all
    }
}

impl FromStr for Command {
    type Err = String;

    fn from_str(name: &str) -> Result<Self, Self::Err> {
        Command::every()
            .into_iter()
            .find(|command| command.name() == name)
            .ok_or_else(|| format!("{name:?} is not a command"))
    }
}

/// What the client does with one key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Send the key to the focused pane.
    ToPane,
    /// The key changed the mode; nothing else happens.
    Consumed,
    Run(Command),
}

/// One mode's part of the key sheet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SheetSection {
    pub mode: &'static str,
    /// The keys that open the mode, as `ctrl-g p`, when any do.
    pub opens: Option<String>,
    /// Keys and what they do.
    pub rows: Vec<(String, String)>,
}

/// The bindings, and the mode one client is in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Keymap {
    pub prefix: Chord,
    /// Per mode, the bindings in the order the hint bar shows them.
    bindings: Vec<(Mode, Vec<(Chord, Command)>)>,
    /// The programs that [`Command::Run`] runs, by index.
    runs: Vec<crate::runs::Run>,
    mode: Mode,
}

impl Default for Keymap {
    fn default() -> Self {
        use Command as C;
        use Key::{Char, Down, Left, Right, Up};
        let arrows = |make: fn(Side) -> Command| {
            let mut keys = Vec::new();
            for ((ch, arrow), side) in [('h', Left), ('j', Down), ('k', Up), ('l', Right)]
                .into_iter()
                .zip([Side::Left, Side::Down, Side::Up, Side::Right])
            {
                keys.push((Chord::plain(Char(ch)), make(side)));
                keys.push((Chord::plain(arrow), make(side)));
            }
            keys
        };
        let key = |ch: char, command: Command| (Chord::plain(Char(ch)), command);

        let mut command = vec![
            key('p', C::Enter(Mode::Pane)),
            key('t', C::Enter(Mode::Tab)),
            key('r', C::Enter(Mode::Resize)),
            key('m', C::Enter(Mode::Move)),
            key('f', C::Enter(Mode::Floating)),
            key('c', C::Enter(Mode::Copy)),
            key('n', C::SplitRight),
            key('x', C::ClosePane),
            key('z', C::ToggleZoom),
            key(':', C::Palette),
            key('?', C::Help),
            key('d', C::Detach),
            key('w', C::Enter(Mode::Workspace)),
            key('s', C::Switcher),
            key('b', C::ToggleSidebar),
            key('i', C::Inbox),
            key('v', C::Review),
            key('e', C::Checks),
            key('L', C::Landing),
            key('o', C::OpenFile),
            key('/', C::FindInFiles),
            key('F', C::Files),
        ];
        command.extend(arrows(C::Focus));
        command.extend((1..=9).map(|n| key(char::from(b'0' + n), C::GoToTab(n))));
        command.extend([key(';', C::LastPane), (Chord::plain(Key::Tab), C::LastTab)]);

        let mut pane = vec![
            key('r', C::SplitRight),
            key('d', C::SplitDown),
            key('s', C::NewStacked),
            key('f', C::ToggleFloating),
            key('z', C::ToggleZoom),
            key('x', C::ClosePane),
            key('a', C::RunAgain),
            key('e', C::Resume),
        ];
        pane.extend(arrows(C::Focus));

        let mut tab = vec![
            key('n', C::NewTab),
            key('r', C::RenameTab),
            key('x', C::CloseTab),
            key('h', C::PreviousTab),
            (Chord::plain(Left), C::PreviousTab),
            key('l', C::NextTab),
            (Chord::plain(Right), C::NextTab),
        ];
        tab.extend((1..=9).map(|n| key(char::from(b'0' + n), C::GoToTab(n))));
        tab.push((Chord::plain(Key::Tab), C::LastTab));
        tab.extend([key('H', C::MoveTabLeft), key('L', C::MoveTabRight)]);

        let mut floating = vec![key('n', C::NewFloating), key('f', C::ToggleFloating)];
        floating.extend(arrows(C::MoveFloating));

        // The actions come first, so a narrow hint bar keeps them.
        let mut copy = vec![
            key('v', C::CopySelect),
            key('V', C::CopySelectLine),
            key('y', C::CopyYank),
            (Chord::plain(Key::Enter), C::CopyYank),
            key('/', C::CopySearch),
            key('?', C::CopySearchBack),
            key('n', C::CopyNext),
            key('N', C::CopyPrevious),
        ];
        copy.extend(arrows(|side| {
            C::CopyMove(match side {
                Side::Left => CopyMotion::Left,
                Side::Right => CopyMotion::Right,
                Side::Up => CopyMotion::Up,
                Side::Down => CopyMotion::Down,
            })
        }));
        copy.extend([
            key('w', C::CopyMove(CopyMotion::WordForward)),
            key('b', C::CopyMove(CopyMotion::WordBack)),
            key('e', C::CopyMove(CopyMotion::WordEnd)),
            key('W', C::CopyMove(CopyMotion::BigWordForward)),
            key('B', C::CopyMove(CopyMotion::BigWordBack)),
            key('E', C::CopyMove(CopyMotion::BigWordEnd)),
            key('0', C::CopyMove(CopyMotion::LineStart)),
            key('$', C::CopyMove(CopyMotion::LineEnd)),
            key('g', C::CopyMove(CopyMotion::Top)),
            key('G', C::CopyMove(CopyMotion::Bottom)),
            (Chord::ctrl(Char('u')), C::CopyMove(CopyMotion::HalfPageUp)),
            (
                Chord::ctrl(Char('d')),
                C::CopyMove(CopyMotion::HalfPageDown),
            ),
            (Chord::ctrl(Char('b')), C::CopyMove(CopyMotion::PageUp)),
            (Chord::ctrl(Char('f')), C::CopyMove(CopyMotion::PageDown)),
            (Chord::plain(Key::PageUp), C::CopyMove(CopyMotion::PageUp)),
            (
                Chord::plain(Key::PageDown),
                C::CopyMove(CopyMotion::PageDown),
            ),
            key('[', C::CopyMove(CopyMotion::PreviousPrompt)),
            key(']', C::CopyMove(CopyMotion::NextPrompt)),
        ]);

        // The actions come first, so a narrow hint bar keeps them.
        let mut workspace = vec![
            (Chord::plain(Key::Enter), C::SidebarOpen),
            key('n', C::NewWorktree),
            key('t', C::NewTask),
            key('x', C::RemoveWorktree),
            key('u', C::SetupWorktree),
            key('o', C::OpenProject),
            key('s', C::Switcher),
            key('b', C::ToggleSidebar),
            key('j', C::SidebarDown),
            (Chord::plain(Down), C::SidebarDown),
            key('k', C::SidebarUp),
            (Chord::plain(Up), C::SidebarUp),
            key('l', C::NextWorkspace),
            (Chord::plain(Right), C::NextWorkspace),
            key('h', C::PreviousWorkspace),
            (Chord::plain(Left), C::PreviousWorkspace),
        ];
        workspace.push((Chord::plain(Key::Tab), C::LastWorkspace));
        workspace.extend((1..=9).map(|n| key(char::from(b'0' + n), C::GoToWorkspace(n))));

        Self {
            prefix: Chord::ctrl(Char('g')),
            bindings: vec![
                // Keys without the prefix: none until the user binds some.
                (Mode::Normal, Vec::new()),
                (Mode::Command, command),
                (Mode::Pane, pane),
                (Mode::Tab, tab),
                (Mode::Resize, arrows(C::Resize)),
                (Mode::Move, arrows(C::Swap)),
                (Mode::Floating, floating),
                (Mode::Copy, copy),
                (Mode::Workspace, workspace),
            ],
            runs: Vec::new(),
            mode: Mode::Normal,
        }
    }
}

impl Keymap {
    pub fn mode(&self) -> Mode {
        self.mode
    }

    /// Leaves any mode, for a client that lost its daemon or its focus.
    pub fn reset(&mut self) {
        self.mode = Mode::Normal;
    }

    /// Opens a mode without its keys, as the mouse wheel opens copy mode.
    pub fn open(&mut self, mode: Mode) {
        self.mode = mode;
    }

    /// The keys that run a command: its key without the prefix, the prefix
    /// and its key, or the prefix, a mode's key and the key in that mode.
    pub fn keys_for(&self, command: Command) -> Option<String> {
        // A key without the prefix is the shortest way.
        if let Some((chord, _)) = self
            .bindings(Mode::Normal)
            .iter()
            .find(|(_, bound)| *bound == command)
        {
            return Some(chord.to_string());
        }
        let prefix = self.prefix.to_string();
        let direct = self
            .bindings(Mode::Command)
            .iter()
            .find(|(_, bound)| *bound == command);
        if let Some((chord, _)) = direct {
            return Some(format!("{prefix} {chord}"));
        }
        for (mode_key, entry) in self.bindings(Mode::Command) {
            if let Command::Enter(mode) = entry
                && let Some((chord, _)) = self
                    .bindings(*mode)
                    .iter()
                    .find(|(_, bound)| *bound == command)
            {
                return Some(format!("{prefix} {mode_key} {chord}"));
            }
        }
        None
    }

    pub fn bindings(&self, mode: Mode) -> &[(Chord, Command)] {
        self.bindings
            .iter()
            .find(|(bound, _)| *bound == mode)
            .map_or(&[], |(_, keys)| keys.as_slice())
    }

    /// Binds `chord` in `mode`, replacing what it did there. `None` unbinds
    /// it.
    pub fn bind(&mut self, mode: Mode, chord: Chord, command: Option<Command>) {
        let Some((_, keys)) = self.bindings.iter_mut().find(|(bound, _)| *bound == mode) else {
            return;
        };
        let at = keys.iter().position(|(bound, _)| *bound == chord);
        match (at, command) {
            (Some(at), Some(command)) => keys[at].1 = command,
            (Some(at), None) => {
                keys.remove(at);
            }
            (None, Some(command)) => keys.push((chord, command)),
            (None, None) => {}
        }
    }

    /// The hint bar for the current mode: the key that leaves it, then one
    /// entry per command with its first key. The four directions of one
    /// command, the sidebar's rows, its workspaces and the nine tabs share an
    /// entry each.
    pub fn hints(&self) -> Vec<(String, String)> {
        let mut hints: Vec<(String, String)> = Vec::new();
        if self.mode != Mode::Normal {
            hints.push(("esc".to_owned(), "back".to_owned()));
        }
        for (chord, command) in self.bindings(self.mode) {
            let word = match command {
                Command::Run(index) => self
                    .run(*index)
                    .map_or_else(|| command.hint(), crate::runs::Run::hint),
                command => command.hint(),
            };
            if hints.iter().any(|(_, shown)| *shown == word) {
                continue;
            }
            let keys = match command {
                Command::Focus(_)
                | Command::Resize(_)
                | Command::Swap(_)
                | Command::MoveFloating(_)
                | Command::CopyMove(
                    CopyMotion::Left | CopyMotion::Right | CopyMotion::Up | CopyMotion::Down,
                ) => "hjkl".to_owned(),
                Command::SidebarUp | Command::SidebarDown => "jk".to_owned(),
                Command::NextWorkspace | Command::PreviousWorkspace => "hl".to_owned(),
                Command::GoToTab(_) | Command::GoToWorkspace(_) => "1-9".to_owned(),
                Command::MoveTabLeft | Command::MoveTabRight => "HL".to_owned(),
                _ => chord.to_string(),
            };
            hints.push((keys, word));
        }
        hints
    }

    /// Every bound key, one section per mode, for the key sheet: the keys
    /// without the prefix first, when there are any. The keys of one command
    /// share a row, and the nine tab or workspace digits share one.
    pub fn sheet(&self) -> Vec<SheetSection> {
        let prefix = self.prefix.to_string();
        let mut sections = Vec::new();
        if !self.bindings(Mode::Normal).is_empty() {
            sections.push(SheetSection {
                mode: Mode::Normal.name(),
                opens: Some("without the prefix".to_owned()),
                rows: self.rows(Mode::Normal),
            });
        }
        for (mode, name) in Mode::BOUND {
            let opens = if mode == Mode::Command {
                Some(prefix.clone())
            } else {
                self.bindings(Mode::Command)
                    .iter()
                    .find(|(_, command)| *command == Command::Enter(mode))
                    .map(|(chord, _)| format!("{prefix} {chord}"))
            };
            let mut rows = self.rows(mode);
            if mode == Mode::Command {
                rows.push((prefix.clone(), "send it to the pane".to_owned()));
            } else {
                rows.push(("esc".to_owned(), "leave the mode".to_owned()));
            }
            sections.push(SheetSection {
                mode: name,
                opens,
                rows,
            });
        }
        sections
    }

    /// The key sheet's rows for one mode's bindings.
    fn rows(&self, mode: Mode) -> Vec<(String, String)> {
        let bindings = self.bindings(mode);
        // The digit a command has when the nine of its kind share a row.
        let digit = |chord: &Chord, command: &Command| match command {
            Command::GoToTab(n) | Command::GoToWorkspace(n)
                if *chord == Chord::plain(Key::Char(char::from(b'0' + n))) =>
            {
                Some(matches!(command, Command::GoToTab(_)))
            }
            _ => None,
        };
        let all_nine = |tabs: bool| {
            bindings
                .iter()
                .filter(|(chord, command)| digit(chord, command) == Some(tabs))
                .count()
                == 9
        };
        let mut rows: Vec<(String, String)> = Vec::new();
        let mut commands: Vec<Command> = Vec::new();
        for (chord, command) in bindings {
            if let Some(tabs) = digit(chord, command)
                && all_nine(tabs)
            {
                let first = if tabs {
                    Command::GoToTab(1)
                } else {
                    Command::GoToWorkspace(1)
                };
                if !commands.contains(&first) {
                    commands.push(first);
                    let what = if tabs { "go to tab" } else { "go to workspace" };
                    rows.push(("1-9".to_owned(), what.to_owned()));
                }
                continue;
            }
            match commands.iter().position(|seen| seen == command) {
                Some(at) => {
                    rows[at].0.push(' ');
                    rows[at].0.push_str(&chord.to_string());
                }
                None => {
                    commands.push(*command);
                    rows.push((chord.to_string(), self.label(*command)));
                }
            }
        }
        rows
    }

    /// What the key sheet says a command does.
    fn label(&self, command: Command) -> String {
        match command {
            Command::Enter(mode) => format!("{} mode", mode.name()),
            Command::Run(index) => match self.run(index) {
                Some(run) => {
                    let place = match run.place {
                        crate::runs::RunPlace::Float => "",
                        crate::runs::RunPlace::Right => " on the right",
                        crate::runs::RunPlace::Down => " below",
                        crate::runs::RunPlace::Tab => " in a new tab",
                    };
                    format!("run {run}{place}")
                }
                None => "run".to_owned(),
            },
            command => command.name().replace('-', " "),
        }
    }

    /// Keeps a program for a key to run, and gives the command that runs
    /// it; bind that command to the key.
    pub fn add_run(&mut self, run: crate::runs::Run) -> Command {
        let index = match self.runs.iter().position(|kept| *kept == run) {
            Some(index) => index,
            None => {
                self.runs.push(run);
                self.runs.len() - 1
            }
        };
        Command::Run(u16::try_from(index).unwrap_or(u16::MAX))
    }

    /// The program [`Command::Run`] with this index runs.
    pub fn run(&self, index: u16) -> Option<&crate::runs::Run> {
        self.runs.get(usize::from(index))
    }

    /// Takes one key and says what to do with it.
    pub fn press(&mut self, chord: Chord) -> Outcome {
        let chord = chord.as_taken();
        match self.mode {
            Mode::Normal => {
                if chord == self.prefix {
                    self.mode = Mode::Command;
                    return Outcome::Consumed;
                }
                // A key bound without the prefix is twyx's; every other key
                // is the pane's.
                let command = self
                    .bindings(Mode::Normal)
                    .iter()
                    .find(|(bound, _)| *bound == chord)
                    .map(|(_, command)| *command);
                match command {
                    Some(Command::Enter(next)) => {
                        self.mode = next;
                        Outcome::Consumed
                    }
                    Some(command) => Outcome::Run(command),
                    None => Outcome::ToPane,
                }
            }
            Mode::Command if chord == self.prefix => {
                self.mode = Mode::Normal;
                Outcome::ToPane
            }
            mode => {
                if chord == Chord::plain(Key::Escape) || chord == self.prefix {
                    self.mode = if chord == self.prefix {
                        Mode::Command
                    } else {
                        Mode::Normal
                    };
                    return Outcome::Consumed;
                }
                let command = self
                    .bindings(mode)
                    .iter()
                    .find(|(bound, _)| *bound == chord)
                    .map(|(_, command)| *command);
                match command {
                    Some(Command::Enter(next)) => {
                        self.mode = next;
                        Outcome::Consumed
                    }
                    Some(command) => {
                        // Command mode lasts one key. The sticky modes stay
                        // for keys pressed again and again, and close after
                        // one that makes, closes or names something, so the
                        // next keys typed reach the new pane.
                        if mode == Mode::Command || command.ends_mode() {
                            self.mode = Mode::Normal;
                        }
                        Outcome::Run(command)
                    }
                    None => {
                        if mode == Mode::Command {
                            self.mode = Mode::Normal;
                        }
                        Outcome::Consumed
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(keymap: &mut Keymap, keys: &str) -> Vec<Outcome> {
        keys.split(' ')
            .map(|key| keymap.press(key.parse().expect("a key")))
            .collect()
    }

    #[test]
    fn chords_parse_and_print_the_same_way() {
        for text in [
            "ctrl-g",
            "alt-shift-left",
            "H",
            "|",
            "f5",
            "space",
            "esc",
            "-",
        ] {
            let chord: Chord = text.parse().expect("a chord");
            assert_eq!(chord.to_string(), text);
        }
        assert_eq!("ctrl--".parse::<Chord>(), Ok(Chord::ctrl(Key::Char('-'))));
        assert!("ctrl-".parse::<Chord>().is_err());
        assert!("hello".parse::<Chord>().is_err());
        assert!("f36".parse::<Chord>().is_err());
    }

    #[test]
    fn ctrl_bracket_leaves_every_mode_as_esc_does() {
        for mode in [Mode::Command, Mode::Pane, Mode::Copy, Mode::Workspace] {
            let mut keymap = Keymap::default();
            keymap.open(mode);
            assert_eq!(
                press(&mut keymap, "ctrl-["),
                [Outcome::Consumed],
                "{mode:?}"
            );
            assert_eq!(keymap.mode(), Mode::Normal, "{mode:?}");
        }
        // Outside the modes it is the pane's, as any key is.
        let mut keymap = Keymap::default();
        assert_eq!(press(&mut keymap, "ctrl-["), [Outcome::ToPane]);
        assert_eq!(
            "ctrl-alt-[".parse::<Chord>().map(Chord::as_taken),
            "alt-esc".parse()
        );
    }

    #[test]
    fn command_mode_takes_one_key_and_sticky_modes_stay() {
        let mut keymap = Keymap::default();
        assert_eq!(
            press(&mut keymap, "a ctrl-g n a"),
            [
                Outcome::ToPane,
                Outcome::Consumed,
                Outcome::Run(Command::SplitRight),
                Outcome::ToPane
            ]
        );
        assert_eq!(
            press(&mut keymap, "ctrl-g p h l esc a"),
            [
                Outcome::Consumed,
                Outcome::Consumed,
                Outcome::Run(Command::Focus(Side::Left)),
                Outcome::Run(Command::Focus(Side::Right)),
                Outcome::Consumed,
                Outcome::ToPane
            ]
        );
    }

    #[test]
    fn a_sticky_mode_closes_after_a_key_that_makes_or_closes_something() {
        // Typing right after a split or a new tab reaches the new pane;
        // `x` and `r` in the words typed run nothing.
        let mut keymap = Keymap::default();
        assert_eq!(
            press(&mut keymap, "ctrl-g p d l x"),
            [
                Outcome::Consumed,
                Outcome::Consumed,
                Outcome::Run(Command::SplitDown),
                Outcome::ToPane,
                Outcome::ToPane
            ]
        );
        assert_eq!(
            press(&mut keymap, "ctrl-g t n x r"),
            [
                Outcome::Consumed,
                Outcome::Consumed,
                Outcome::Run(Command::NewTab),
                Outcome::ToPane,
                Outcome::ToPane
            ]
        );
        for keys in [
            "ctrl-g p x",
            "ctrl-g p f",
            "ctrl-g p z",
            "ctrl-g t x",
            "ctrl-g t r",
            "ctrl-g t 2",
            "ctrl-g f n",
        ] {
            press(&mut keymap, keys);
            assert_eq!(keymap.mode(), Mode::Normal, "{keys}");
        }
        // Keys pressed again and again keep the mode.
        for (keys, mode) in [
            ("ctrl-g t l h l", Mode::Tab),
            ("ctrl-g p j k", Mode::Pane),
            ("ctrl-g r h h", Mode::Resize),
            ("ctrl-g f h", Mode::Floating),
        ] {
            press(&mut keymap, keys);
            assert_eq!(keymap.mode(), mode, "{keys}");
            press(&mut keymap, "esc");
        }
    }

    #[test]
    fn the_prefix_twice_reaches_the_pane_and_an_unbound_key_is_dropped() {
        let mut keymap = Keymap::default();
        assert_eq!(
            press(&mut keymap, "ctrl-g ctrl-g"),
            [Outcome::Consumed, Outcome::ToPane]
        );
        assert_eq!(keymap.mode(), Mode::Normal);
        assert_eq!(
            press(&mut keymap, "ctrl-g q a"),
            [Outcome::Consumed, Outcome::Consumed, Outcome::ToPane]
        );
    }

    #[test]
    fn the_prefix_in_a_sticky_mode_returns_to_command_mode() {
        let mut keymap = Keymap::default();
        press(&mut keymap, "ctrl-g r");
        assert_eq!(keymap.mode(), Mode::Resize);
        assert_eq!(
            press(&mut keymap, "ctrl-g t"),
            [Outcome::Consumed, Outcome::Consumed]
        );
        assert_eq!(keymap.mode(), Mode::Tab);
    }

    #[test]
    fn a_key_bound_without_the_prefix_runs_its_command_and_others_reach_the_pane() {
        let mut keymap = Keymap::default();
        let alt = |ch| Chord {
            alt: true,
            ..Chord::plain(Key::Char(ch))
        };
        keymap.bind(Mode::Normal, alt('h'), Some(Command::Focus(Side::Left)));
        keymap.bind(Mode::Normal, alt('p'), Some(Command::Enter(Mode::Pane)));
        assert_eq!(
            press(&mut keymap, "alt-h alt-h alt-x h ctrl-h"),
            [
                Outcome::Run(Command::Focus(Side::Left)),
                Outcome::Run(Command::Focus(Side::Left)),
                Outcome::ToPane,
                Outcome::ToPane,
                Outcome::ToPane
            ]
        );
        assert_eq!(keymap.mode(), Mode::Normal);
        // The prefix still opens command mode, and twice reaches the pane.
        assert_eq!(
            press(&mut keymap, "ctrl-g n"),
            [Outcome::Consumed, Outcome::Run(Command::SplitRight)]
        );
        assert_eq!(
            press(&mut keymap, "ctrl-g ctrl-g"),
            [Outcome::Consumed, Outcome::ToPane]
        );
        // A mode key without the prefix opens the mode.
        assert_eq!(
            press(&mut keymap, "alt-p l esc"),
            [
                Outcome::Consumed,
                Outcome::Run(Command::Focus(Side::Right)),
                Outcome::Consumed
            ]
        );
        assert_eq!(keymap.mode(), Mode::Normal);
        // In a mode, the key is that mode's, not the one without the prefix.
        press(&mut keymap, "ctrl-g r");
        assert_eq!(press(&mut keymap, "alt-h"), [Outcome::Consumed]);
        // None are bound by default.
        assert!(Keymap::default().bindings(Mode::Normal).is_empty());
        let mut keymap = Keymap::default();
        assert_eq!(press(&mut keymap, "alt-h"), [Outcome::ToPane]);
    }

    #[test]
    fn only_ctrl_alt_and_function_keys_fit_without_the_prefix() {
        for (key, fits) in [
            ("alt-h", true),
            ("ctrl-alt-x", true),
            ("ctrl-t", true),
            ("f5", true),
            ("shift-f5", true),
            ("h", false),
            ("H", false),
            ("enter", false),
            ("shift-left", false),
            ("space", false),
        ] {
            let chord: Chord = key.parse().expect("a key");
            assert_eq!(chord.fits_without_prefix(), fits, "{key}");
        }
    }

    #[test]
    fn last_pane_tab_and_workspace_and_the_workspace_digits_have_keys() {
        let mut keymap = Keymap::default();
        assert_eq!(
            press(&mut keymap, "ctrl-g ; ctrl-g tab"),
            [
                Outcome::Consumed,
                Outcome::Run(Command::LastPane),
                Outcome::Consumed,
                Outcome::Run(Command::LastTab)
            ]
        );
        assert_eq!(
            press(&mut keymap, "ctrl-g t tab"),
            [
                Outcome::Consumed,
                Outcome::Consumed,
                Outcome::Run(Command::LastTab)
            ]
        );
        assert_eq!(keymap.mode(), Mode::Normal);
        // Workspace mode's digits go to a workspace and close the mode, as
        // command mode's go to a tab.
        assert_eq!(
            press(&mut keymap, "ctrl-g w 3"),
            [
                Outcome::Consumed,
                Outcome::Consumed,
                Outcome::Run(Command::GoToWorkspace(3))
            ]
        );
        assert_eq!(keymap.mode(), Mode::Normal);
        assert_eq!(
            press(&mut keymap, "ctrl-g w tab"),
            [
                Outcome::Consumed,
                Outcome::Consumed,
                Outcome::Run(Command::LastWorkspace)
            ]
        );
        press(&mut keymap, "ctrl-g w");
        assert!(
            keymap
                .hints()
                .contains(&("1-9".to_owned(), "go to workspace".to_owned()))
        );
        let sheet = keymap.sheet();
        let workspace = sheet
            .iter()
            .find(|section| section.mode == "workspace")
            .expect("a workspace section");
        assert!(
            workspace
                .rows
                .contains(&("1-9".to_owned(), "go to workspace".to_owned()))
        );
        assert!(
            workspace
                .rows
                .contains(&("tab".to_owned(), "last workspace".to_owned()))
        );
    }

    #[test]
    fn a_program_bound_to_a_key_runs_by_its_index_and_shows_on_the_sheet() {
        use crate::runs::{Run, RunDir, RunPlace};
        let mut keymap = Keymap::default();
        let lazygit = Run {
            argv: vec!["lazygit".to_owned()],
            place: RunPlace::Float,
            dir: RunDir::Pane,
        };
        let htop = Run {
            argv: vec!["/usr/bin/htop".to_owned(), "-d".to_owned(), "10".to_owned()],
            place: RunPlace::Tab,
            dir: RunDir::Workspace,
        };
        let first = keymap.add_run(lazygit.clone());
        let second = keymap.add_run(htop.clone());
        // The same program twice is kept once.
        assert_eq!(keymap.add_run(lazygit.clone()), first);
        assert_eq!((first, second), (Command::Run(0), Command::Run(1)));
        assert_eq!(keymap.run(0), Some(&lazygit));
        assert_eq!(keymap.run(1), Some(&htop));
        keymap.bind(Mode::Command, Chord::plain(Key::Char('g')), Some(first));
        keymap.bind(Mode::Normal, "alt-t".parse().expect("a key"), Some(second));
        assert_eq!(
            press(&mut keymap, "ctrl-g g"),
            [Outcome::Consumed, Outcome::Run(first)]
        );
        assert_eq!(press(&mut keymap, "alt-t"), [Outcome::Run(second)]);
        assert_eq!(keymap.keys_for(second).as_deref(), Some("alt-t"));
        let sheet = keymap.sheet();
        assert_eq!(sheet[0].mode, "normal");
        assert_eq!(sheet[0].opens.as_deref(), Some("without the prefix"));
        assert_eq!(
            sheet[0].rows,
            [(
                "alt-t".to_owned(),
                "run /usr/bin/htop -d 10 in a new tab".to_owned()
            )]
        );
        assert!(
            sheet[1]
                .rows
                .contains(&("g".to_owned(), "run lazygit".to_owned()))
        );
        // A program in a sticky mode closes it, and the hint names it.
        keymap.bind(Mode::Pane, Chord::plain(Key::Char('t')), Some(second));
        press(&mut keymap, "ctrl-g p");
        assert!(
            keymap
                .hints()
                .contains(&("t".to_owned(), "htop".to_owned()))
        );
        assert_eq!(press(&mut keymap, "t"), [Outcome::Run(second)]);
        assert_eq!(keymap.mode(), Mode::Normal);
        // With no keys without the prefix, the sheet starts at command mode.
        assert_eq!(Keymap::default().sheet()[0].mode, "command");
    }

    #[test]
    fn every_command_name_reads_back() {
        for command in Command::every() {
            assert_eq!(command.name().parse::<Command>(), Ok(command));
        }
    }

    #[test]
    fn copy_mode_binds_the_vim_motions_searches_and_prompt_jumps() {
        let keymap = Keymap::default();
        let copy = keymap.bindings(Mode::Copy);
        let bound = |key: &str| {
            let chord: Chord = key.parse().expect("a key");
            copy.iter()
                .find(|(bound, _)| *bound == chord)
                .map(|(_, command)| *command)
        };
        for (key, command) in [
            ("?", Command::CopySearchBack),
            ("/", Command::CopySearch),
            ("e", Command::CopyMove(CopyMotion::WordEnd)),
            ("W", Command::CopyMove(CopyMotion::BigWordForward)),
            ("B", Command::CopyMove(CopyMotion::BigWordBack)),
            ("E", Command::CopyMove(CopyMotion::BigWordEnd)),
            ("ctrl-b", Command::CopyMove(CopyMotion::PageUp)),
            ("ctrl-f", Command::CopyMove(CopyMotion::PageDown)),
            ("[", Command::CopyMove(CopyMotion::PreviousPrompt)),
            ("]", Command::CopyMove(CopyMotion::NextPrompt)),
            // The keys copy mode had keep what they did.
            ("w", Command::CopyMove(CopyMotion::WordForward)),
            ("b", Command::CopyMove(CopyMotion::WordBack)),
            ("pageup", Command::CopyMove(CopyMotion::PageUp)),
            ("V", Command::CopySelectLine),
        ] {
            assert_eq!(bound(key), Some(command), "{key}");
        }
        // No key is bound twice, and none takes the prefix or esc.
        for (at, (chord, _)) in copy.iter().enumerate() {
            assert!(
                !copy[at + 1..].iter().any(|(other, _)| other == chord),
                "{chord} twice"
            );
            assert_ne!(*chord, keymap.prefix);
            assert_ne!(*chord, Chord::plain(Key::Escape));
        }
        // The motions a holder reads since minor 8 say so.
        assert_eq!(CopyMotion::NextPrompt.holder_minor(), 8);
        assert_eq!(CopyMotion::WordForward.holder_minor(), 1);
    }

    #[test]
    fn hints_start_with_the_way_out_and_leave_no_command_out() {
        for (mode, name) in Mode::BOUND {
            let keymap = Keymap {
                mode,
                ..Keymap::default()
            };
            let hints = keymap.hints();
            assert_eq!(hints[0], ("esc".to_owned(), "back".to_owned()), "{name}");
            // Two commands with one word would show as one key.
            let mut words: Vec<(String, Vec<Command>)> = Vec::new();
            for (_, command) in keymap.bindings(mode) {
                match words.iter_mut().find(|(word, _)| *word == command.hint()) {
                    Some((_, commands)) => commands.push(*command),
                    None => words.push((command.hint(), vec![*command])),
                }
            }
            assert_eq!(hints.len(), words.len() + 1, "{name}");
            for (word, commands) in words {
                let shared = [
                    "focus",
                    "resize",
                    "move",
                    "move tab",
                    "go to tab",
                    "go to workspace",
                    "workspace",
                ];
                assert!(
                    commands.windows(2).all(|pair| pair[0] == pair[1])
                        || shared.contains(&word.as_str()),
                    "{name}: {word} names {commands:?}"
                );
            }
        }
    }

    #[test]
    fn the_sheet_shows_the_users_bindings_with_one_row_per_command() {
        let mut keymap = Keymap::default();
        keymap.bind(
            Mode::Pane,
            Chord::plain(Key::Char('v')),
            Some(Command::SplitRight),
        );
        keymap.bind(Mode::Command, Chord::plain(Key::Char('p')), None);
        let sheet = keymap.sheet();
        let command = &sheet[0];
        assert_eq!(command.opens.as_deref(), Some("ctrl-g"));
        assert!(
            command
                .rows
                .contains(&("h left".to_owned(), "focus left".to_owned()))
        );
        assert!(
            command
                .rows
                .contains(&("1-9".to_owned(), "go to tab".to_owned()))
        );
        assert!(command.rows.contains(&("?".to_owned(), "help".to_owned())));
        assert_eq!(
            command.rows.last(),
            Some(&("ctrl-g".to_owned(), "send it to the pane".to_owned()))
        );
        let pane = &sheet[1];
        assert_eq!(pane.opens, None, "no command mode key opens it now");
        assert_eq!(pane.rows[0], ("r v".to_owned(), "split right".to_owned()));
        assert_eq!(sheet[2].opens.as_deref(), Some("ctrl-g t"));
    }

    /// The binding tables of the key reference, from the defaults.
    fn tables(keymap: &Keymap) -> String {
        let mut out = String::new();
        for (mode, name) in Mode::BOUND {
            out.push_str(&format!("### {name}\n\n| Key | Command |\n|---|---|\n"));
            for (chord, command) in keymap.bindings(mode) {
                let key = match chord.to_string().as_str() {
                    "|" => "\\|".to_owned(),
                    key => key.to_owned(),
                };
                out.push_str(&format!("| `{key}` | `{}` |\n", command.name()));
            }
            out.push('\n');
        }
        out
    }

    #[test]
    fn the_key_docs_list_every_default_binding() {
        let docs = include_str!("../../../site/src/content/docs/reference/keys.md");
        let tables = tables(&Keymap::default());
        assert!(
            docs.contains(&tables),
            "site/src/content/docs/reference/keys.md is out of date; its tables should read:\n\n{tables}"
        );
    }
}
