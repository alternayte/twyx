//! `config.toml`: read, checked, and turned into the models it changes.
//!
//! An error names the file, the line and the reason.

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use toml::Spanned;

use crate::inbox::Reason;
use crate::keys::{Chord, Command, Keymap, Mode};
use crate::landing::Method;
use crate::theme::{Rgb, Theme, Variant};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub keymap: Keymap,
    pub theme: ThemeConfig,
    /// `[history] enabled`: whether panes keep a history on disk.
    pub history: bool,
    /// `[worktrees] location`: where a new worktree goes, with `{parent}`,
    /// `{repo}` and `{branch}`.
    pub worktree_location: Option<String>,
    /// `[worktrees] branch-prefix`: what a new task's branch starts with.
    pub branch_prefix: Option<String>,
    /// `[agents] default`: the agent kind an agent pane starts.
    pub default_agent: Option<String>,
    /// `[notifications]`: what each kind of inbox item does.
    pub notifications: Notifications,
    /// `[[check]]`: the user's checks, for every worktree.
    pub checks: Vec<crate::check::Check>,
    /// `[[machine]]`: the other computers the clients show.
    pub machines: Vec<crate::machine::Machine>,
    /// `[landing] method`: the commits a landing makes.
    pub landing: Method,
    /// `[clipboard] osc52`: which panes may set the clipboard.
    pub osc52: Osc52,
    /// `[clipboard] native`: whether a client on this machine also copies
    /// with the system's own tool, for a terminal without OSC 52.
    pub native_clipboard: bool,
    /// `[mouse] scroll-lines`: the lines one notch of the wheel scrolls.
    pub scroll_lines: u16,
    /// `[bell] audible`: whether a pane's bell rings the outer terminal's.
    pub bell_audible: bool,
    /// `[agents] resume-after-restart`: whether agent panes whose process
    /// is gone after a reboot resume their sessions by themselves.
    pub resume_agents: bool,
    /// `[terminal] scrollback-lines`: the lines of history a new pane
    /// keeps above its screen.
    pub scrollback_lines: u32,
    /// `[terminal] shell`: the program a new shell pane runs; `None` is
    /// `$SHELL`.
    pub shell: Option<String>,
    /// The bindings in `[keys]` that were skipped, each with its line and
    /// why. The rest of the file applies.
    pub warnings: Vec<ConfigError>,
}

/// Where a new worktree goes without `[worktrees] location`.
pub const WORKTREE_LOCATION: &str = "{parent}/{repo}.worktrees/{branch}";

/// The lines one notch of the wheel scrolls by default, as in most
/// terminals.
pub const SCROLL_LINES: u16 = 3;

/// The most `[terminal] scrollback-lines` takes: from 120 MiB for one pane,
/// at usual widths, to 200 MiB.
pub const MAX_SCROLLBACK_LINES: u32 = 100_000;

/// Which panes may set the clipboard with OSC 52. No pane reads it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Osc52 {
    /// Any pane.
    Allow,
    /// Only a pane that has the focus in an interactive client.
    #[default]
    Focused,
    /// No pane.
    Deny,
}

/// What an inbox item of one kind does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Notice {
    /// No inbox item at all.
    Off,
    Inbox,
    /// An inbox item and a notification.
    Notify,
    /// An inbox item and a notification with a sound.
    Sound,
}

/// `[notifications]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notifications {
    pub needs_approval: Notice,
    pub turn_finished: Notice,
    pub failed: Notice,
    pub check_ended: Notice,
    /// Never `Off`: a loop that stops needs its inbox item.
    pub looped: Notice,
    pub landing: Notice,
    pub review: Notice,
    /// A sound file the desktop client plays in place of its own.
    pub sound: Option<String>,
    /// A shell command the daemon runs for a notification while nobody is
    /// at a client.
    pub command: Option<String>,
    /// How long after the last input a client counts as left.
    pub away_after: std::time::Duration,
}

impl Default for Notifications {
    fn default() -> Self {
        Self {
            needs_approval: Notice::Sound,
            turn_finished: Notice::Notify,
            failed: Notice::Notify,
            check_ended: Notice::Notify,
            looped: Notice::Notify,
            landing: Notice::Notify,
            review: Notice::Notify,
            sound: None,
            command: None,
            away_after: crate::tuning::AWAY_AFTER,
        }
    }
}

impl Notifications {
    pub fn for_reason(&self, reason: Reason) -> Notice {
        match reason {
            Reason::NeedsApproval => self.needs_approval,
            Reason::TurnFinished => self.turn_finished,
            Reason::Failed => self.failed,
            Reason::CheckEnded => self.check_ended,
            Reason::Loop => self.looped,
            Reason::Landing => self.landing,
            Reason::Review => self.review,
        }
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            keymap: Keymap::default(),
            theme: ThemeConfig::default(),
            history: true,
            worktree_location: None,
            branch_prefix: None,
            default_agent: None,
            notifications: Notifications::default(),
            checks: Vec::new(),
            machines: Vec::new(),
            landing: Method::default(),
            osc52: Osc52::default(),
            native_clipboard: true,
            scroll_lines: SCROLL_LINES,
            bell_audible: true,
            resume_agents: false,
            scrollback_lines: crate::tuning::PANE_SCROLLBACK_LINES,
            shell: None,
            warnings: Vec::new(),
        }
    }
}

impl Config {
    /// The status bar's word on the skipped bindings: the first, and how
    /// many more there are.
    pub fn notice(&self) -> Option<String> {
        let first = self.warnings.first()?.brief();
        Some(match self.warnings.len() - 1 {
            0 => first,
            more => format!("{first} (and {more} more)"),
        })
    }
}

/// `[theme]`: the reference sheet's colours apply on any paper.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ThemeConfig {
    /// Light or dark; `None` reads it from the terminal's paper.
    pub variant: Option<Variant>,
    /// Replaces the accent.
    pub accent: Option<Rgb>,
}

impl ThemeConfig {
    /// The tokens for a terminal's paper and ink.
    pub fn resolve(&self, paper: Option<Rgb>, ink: Option<Rgb>) -> Theme {
        let theme = match self.variant {
            Some(variant) => Theme::forced(variant, paper, ink),
            None => Theme::on(paper, ink, Variant::Dark),
        };
        match self.accent {
            Some(accent) => theme.with_accent(accent),
            None => theme,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigError {
    pub file: PathBuf,
    /// One-based; zero when the file could not be read at all.
    pub line: usize,
    pub reason: String,
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}: {}", self.file.display(), self.line, self.reason)
    }
}

impl ConfigError {
    /// The error with the file's name alone, for a status bar.
    pub fn brief(&self) -> String {
        let name = self.file.file_name().map_or_else(
            || self.file.display().to_string(),
            |name| name.to_string_lossy().into_owned(),
        );
        format!("{name}:{}: {}", self.line, self.reason)
    }
}

impl std::error::Error for ConfigError {}

type Bindings = BTreeMap<Spanned<String>, Spanned<toml::Value>>;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    keys: Option<RawKeys>,
    theme: Option<RawTheme>,
    history: Option<RawHistory>,
    worktrees: Option<RawWorktrees>,
    agents: Option<RawAgents>,
    notifications: Option<RawNotifications>,
    #[serde(default)]
    check: Vec<crate::check::RawCheck>,
    #[serde(default)]
    machine: Vec<crate::machine::RawMachine>,
    landing: Option<RawLanding>,
    clipboard: Option<RawClipboard>,
    mouse: Option<RawMouse>,
    bell: Option<RawBell>,
    terminal: Option<RawTerminal>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawLanding {
    method: Option<Spanned<String>>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawBell {
    audible: Option<bool>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
struct RawTerminal {
    scrollback_lines: Option<Spanned<i64>>,
    shell: Option<Spanned<String>>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
struct RawMouse {
    scroll_lines: Option<Spanned<i64>>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawClipboard {
    osc52: Option<Spanned<String>>,
    native: Option<bool>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
struct RawNotifications {
    needs_approval: Option<Spanned<String>>,
    turn_finished: Option<Spanned<String>>,
    failed: Option<Spanned<String>>,
    check_ended: Option<Spanned<String>>,
    #[serde(rename = "loop")]
    looped: Option<Spanned<String>>,
    landing: Option<Spanned<String>>,
    review: Option<Spanned<String>>,
    sound: Option<String>,
    command: Option<String>,
    /// In minutes.
    away_after: Option<u32>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
struct RawAgents {
    default: Option<Spanned<String>>,
    resume_after_restart: Option<bool>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
struct RawWorktrees {
    location: Option<Spanned<String>>,
    branch_prefix: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawHistory {
    enabled: Option<bool>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawTheme {
    variant: Option<Spanned<String>>,
    accent: Option<Spanned<String>>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawKeys {
    prefix: Option<Spanned<toml::Value>>,
    /// Keys without the prefix, in normal mode.
    normal: Option<Bindings>,
    command: Option<Bindings>,
    pane: Option<Bindings>,
    tab: Option<Bindings>,
    resize: Option<Bindings>,
    #[serde(rename = "move")]
    move_: Option<Bindings>,
    floating: Option<Bindings>,
    workspace: Option<Bindings>,
    copy: Option<Bindings>,
}

/// Reads the config file. A missing file is the defaults.
pub fn load(file: &Path) -> Result<Config, ConfigError> {
    match std::fs::read_to_string(file) {
        Ok(text) => parse(file, &text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Config::default()),
        Err(error) => Err(ConfigError {
            file: file.to_path_buf(),
            line: 0,
            reason: error.to_string(),
        }),
    }
}

pub fn parse(file: &Path, text: &str) -> Result<Config, ConfigError> {
    let fail = |at: Option<std::ops::Range<usize>>, reason: String| ConfigError {
        file: file.to_path_buf(),
        line: at.map_or(1, |at| {
            text[..at.start.min(text.len())].matches('\n').count() + 1
        }),
        reason,
    };
    let raw: Raw = toml::from_str(text).map_err(|error| {
        fail(
            error.span(),
            error.message().trim_end_matches('\n').to_owned(),
        )
    })?;
    let mut theme = ThemeConfig::default();
    if let Some(raw_theme) = raw.theme {
        if let Some(variant) = raw_theme.variant {
            theme.variant = match variant.get_ref().as_str() {
                "auto" => None,
                "light" => Some(Variant::Light),
                "dark" => Some(Variant::Dark),
                other => {
                    return Err(fail(
                        Some(variant.span()),
                        format!("variant {other:?} is not auto, light or dark"),
                    ));
                }
            };
        }
        if let Some(accent) = raw_theme.accent {
            theme.accent = Some(
                accent
                    .get_ref()
                    .parse()
                    .map_err(|reason| fail(Some(accent.span()), reason))?,
            );
        }
    }
    let history = raw
        .history
        .and_then(|history| history.enabled)
        .unwrap_or(true);
    let branch_prefix = raw
        .worktrees
        .as_ref()
        .and_then(|worktrees| worktrees.branch_prefix.clone());
    let worktree_location = match raw.worktrees.and_then(|worktrees| worktrees.location) {
        Some(location) => {
            let text = location.get_ref();
            if !text.contains("{branch}") {
                return Err(fail(
                    Some(location.span()),
                    "the worktree location needs {branch}, or every worktree gets one directory"
                        .to_owned(),
                ));
            }
            if !text.starts_with('/') && !text.starts_with("~/") && !text.starts_with("{parent}") {
                return Err(fail(
                    Some(location.span()),
                    "the worktree location must start with /, ~/ or {parent}".to_owned(),
                ));
            }
            Some(text.clone())
        }
        None => None,
    };
    let known = crate::agent::names_in(&file.with_file_name("agents"));
    let resume_agents = raw
        .agents
        .as_ref()
        .and_then(|agents| agents.resume_after_restart)
        .unwrap_or(false);
    let default_agent = match raw.agents.and_then(|agents| agents.default) {
        Some(kind) if !known.contains(kind.get_ref()) => {
            return Err(fail(
                Some(kind.span()),
                format!(
                    "{:?} is not an agent kind; the kinds are {}",
                    kind.get_ref(),
                    known.join(", ")
                ),
            ));
        }
        Some(kind) => Some(kind.into_inner()),
        None => None,
    };
    let mut notifications = Notifications::default();
    if let Some(raw_notifications) = raw.notifications {
        let notice = |value: Option<Spanned<String>>, default: Notice| match value {
            None => Ok(default),
            Some(value) => match value.get_ref().as_str() {
                "off" => Ok(Notice::Off),
                "inbox" => Ok(Notice::Inbox),
                "notify" => Ok(Notice::Notify),
                "sound" => Ok(Notice::Sound),
                other => Err(fail(
                    Some(value.span()),
                    format!("{other:?} is not off, inbox, notify or sound"),
                )),
            },
        };
        notifications = Notifications {
            needs_approval: notice(
                raw_notifications.needs_approval,
                notifications.needs_approval,
            )?,
            turn_finished: notice(raw_notifications.turn_finished, notifications.turn_finished)?,
            failed: notice(raw_notifications.failed, notifications.failed)?,
            check_ended: notice(raw_notifications.check_ended, notifications.check_ended)?,
            looped: match raw_notifications.looped {
                Some(value) if value.get_ref() == "off" => {
                    return Err(fail(
                        Some(value.span()),
                        "loop cannot be off: a loop that stops needs its inbox item".to_owned(),
                    ));
                }
                value => notice(value, notifications.looped)?,
            },
            landing: notice(raw_notifications.landing, notifications.landing)?,
            review: notice(raw_notifications.review, notifications.review)?,
            sound: raw_notifications.sound,
            command: raw_notifications
                .command
                .filter(|command| !command.trim().is_empty()),
            away_after: raw_notifications
                .away_after
                .map_or(notifications.away_after, |minutes| {
                    std::time::Duration::from_secs(u64::from(minutes) * 60)
                }),
        };
    }
    let checks = crate::check::read(raw.check, fail)?;
    let machines = crate::machine::read(raw.machine, fail)?;
    let landing = match raw.landing.and_then(|landing| landing.method) {
        None => Method::default(),
        Some(method) => Method::from_name(method.get_ref()).ok_or_else(|| {
            fail(
                Some(method.span()),
                format!(
                    "method {:?} is not squash, merge or rebase",
                    method.get_ref()
                ),
            )
        })?,
    };
    let native_clipboard = raw
        .clipboard
        .as_ref()
        .and_then(|clipboard| clipboard.native)
        .unwrap_or(true);
    let osc52 = match raw.clipboard.and_then(|clipboard| clipboard.osc52) {
        None => Osc52::default(),
        Some(value) => match value.get_ref().as_str() {
            "allow" => Osc52::Allow,
            "focused" => Osc52::Focused,
            "deny" => Osc52::Deny,
            other => {
                return Err(fail(
                    Some(value.span()),
                    format!("{other:?} is not allow, focused or deny"),
                ));
            }
        },
    };
    let scroll_lines = match raw.mouse.and_then(|mouse| mouse.scroll_lines) {
        None => SCROLL_LINES,
        Some(lines) => match u16::try_from(*lines.get_ref()) {
            Ok(value @ 1..=100) => value,
            _ => {
                return Err(fail(
                    Some(lines.span()),
                    format!("scroll-lines {} is not from 1 to 100", lines.get_ref()),
                ));
            }
        },
    };
    let bell_audible = raw.bell.and_then(|bell| bell.audible).unwrap_or(true);
    let (scrollback_lines, shell) = terminal(raw.terminal, &fail)?;
    let (keymap, warnings) = match raw.keys {
        Some(keys) => read_keys(keys, &fail),
        None => (Keymap::default(), Vec::new()),
    };
    Ok(Config {
        keymap,
        theme,
        history,
        worktree_location,
        branch_prefix,
        default_agent,
        notifications,
        checks,
        machines,
        landing,
        osc52,
        native_clipboard,
        scroll_lines,
        bell_audible,
        resume_agents,
        scrollback_lines,
        shell,
        warnings,
    })
}

/// `[terminal]`: the scrollback of new panes and the shell they run.
fn terminal(
    raw: Option<RawTerminal>,
    fail: &impl Fn(Option<std::ops::Range<usize>>, String) -> ConfigError,
) -> Result<(u32, Option<String>), ConfigError> {
    let Some(raw) = raw else {
        return Ok((crate::tuning::PANE_SCROLLBACK_LINES, None));
    };
    let scrollback = match raw.scrollback_lines {
        None => crate::tuning::PANE_SCROLLBACK_LINES,
        Some(lines) => match u32::try_from(*lines.get_ref()) {
            Ok(value) if value <= MAX_SCROLLBACK_LINES => value,
            _ => {
                return Err(fail(
                    Some(lines.span()),
                    format!(
                        "scrollback-lines {} is not from 0 to {MAX_SCROLLBACK_LINES}",
                        lines.get_ref()
                    ),
                ));
            }
        },
    };
    let shell = match raw.shell {
        None => None,
        Some(shell) if shell.get_ref().trim().is_empty() => {
            return Err(fail(
                Some(shell.span()),
                "shell is empty; leave it out for $SHELL".to_owned(),
            ));
        }
        Some(shell) if shell.get_ref().chars().any(char::is_whitespace) => {
            return Err(fail(
                Some(shell.span()),
                format!(
                    "shell {:?} is not one program: write its path, without arguments",
                    shell.get_ref()
                ),
            ));
        }
        Some(shell) => Some(shell.into_inner()),
    };
    Ok((scrollback, shell))
}

/// `[keys]` over the default keymap. A binding that cannot apply, for a
/// wrong key or command or a key twyx keeps, is skipped with a warning, and
/// the key keeps its default.
fn read_keys(
    keys: RawKeys,
    fail: &impl Fn(Option<std::ops::Range<usize>>, String) -> ConfigError,
) -> (Keymap, Vec<ConfigError>) {
    let mut keymap = Keymap::default();
    let mut warnings = Vec::new();
    let text = |value: &toml::Value| match value {
        toml::Value::String(text) => format!("{text:?}"),
        other => other.to_string(),
    };
    if let Some(prefix) = keys.prefix {
        let parsed = match prefix.get_ref() {
            toml::Value::String(name) => name.parse::<Chord>(),
            other => Err(format!("{other} is not a key")),
        };
        match parsed {
            Ok(chord) => keymap.prefix = chord.as_taken(),
            Err(reason) => warnings.push(fail(
                Some(prefix.span()),
                format!(
                    "[keys] prefix = {} skipped: {reason}; the prefix stays {}",
                    text(prefix.get_ref()),
                    keymap.prefix
                ),
            )),
        }
    }
    let modes = [
        (Mode::Normal, keys.normal),
        (Mode::Command, keys.command),
        (Mode::Pane, keys.pane),
        (Mode::Tab, keys.tab),
        (Mode::Resize, keys.resize),
        (Mode::Move, keys.move_),
        (Mode::Floating, keys.floating),
        (Mode::Copy, keys.copy),
        (Mode::Workspace, keys.workspace),
    ];
    for (mode, bindings) in modes {
        for (key, command) in bindings.unwrap_or_default() {
            // A table key carries no span of its own; its value is on its line.
            let line = Some(command.span());
            let skip = |reason: String| {
                fail(
                    line.clone(),
                    format!(
                        "[keys.{}] {:?} = {} skipped: {reason}",
                        mode.name(),
                        key.get_ref(),
                        text(command.get_ref())
                    ),
                )
            };
            match binding(&mut keymap, mode, key.get_ref(), command.get_ref()) {
                Ok((chord, command)) => keymap.bind(mode, chord, command),
                Err(reason) => warnings.push(skip(reason)),
            }
        }
    }
    // A table's keys come sorted by name; the warnings go in file order.
    warnings.sort_by_key(|warning| warning.line);
    (keymap, warnings)
}

/// One binding of `[keys.<mode>]`, checked: the chord and the command, or
/// `None` for `none`. A program to run is kept in the keymap.
fn binding(
    keymap: &mut Keymap,
    mode: Mode,
    key: &str,
    command: &toml::Value,
) -> Result<(Chord, Option<Command>), String> {
    let chord = key.parse::<Chord>()?.as_taken();
    if chord == keymap.prefix || chord == Chord::plain(crate::keys::Key::Escape) {
        return Err(format!(
            "{chord} is taken: the prefix and esc leave every mode"
        ));
    }
    // Without the prefix, a key twyx takes is never typed text.
    if mode == Mode::Normal && !chord.fits_without_prefix() {
        return Err(format!(
            "{chord} would take typing from the pane; a key without the prefix \
             needs ctrl or alt, or is f1 to f35"
        ));
    }
    let name = match command {
        toml::Value::String(name) => name,
        toml::Value::Table(_) if mode == Mode::Copy => {
            return Err("copy mode runs no program; its commands start with copy-".to_owned());
        }
        toml::Value::Table(table) => {
            let run = crate::runs::Run::from_toml(table)?;
            return Ok((chord, Some(keymap.add_run(run))));
        }
        other => return Err(format!("{other} is not a command")),
    };
    if name == "none" {
        return Ok((chord, None));
    }
    let command = name.parse::<Command>()?;
    // Copy mode moves the copy cursor in the pane's holder: its commands
    // work there alone, and only they do.
    match (mode == Mode::Copy, command.is_copy()) {
        (true, false) => Err(format!(
            "{name:?} is not a copy mode command; they start with copy-"
        )),
        (false, true) => Err(format!("{name:?} works only in [keys.copy]")),
        _ => Ok((chord, Some(command))),
    }
}

/// Notices when `config.toml` changes, by its modification time, at most
/// once per reload interval.
#[derive(Debug)]
pub struct Watch {
    file: PathBuf,
    modified: Option<std::time::SystemTime>,
    checked: std::time::Instant,
}

impl Watch {
    pub fn new(file: &Path) -> Self {
        Self {
            file: file.to_path_buf(),
            modified: modified(file),
            checked: std::time::Instant::now(),
        }
    }

    /// The config again, if the file changed since the last look.
    pub fn poll(&mut self) -> Option<Result<Config, ConfigError>> {
        if self.checked.elapsed() < crate::tuning::CONFIG_POLL {
            return None;
        }
        self.checked = std::time::Instant::now();
        let now = modified(&self.file);
        if now == self.modified {
            return None;
        }
        self.modified = now;
        Some(load(&self.file))
    }
}

fn modified(file: &Path) -> Option<std::time::SystemTime> {
    std::fs::metadata(file)
        .and_then(|meta| meta.modified())
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys::{Key, Outcome};

    fn read(text: &str) -> Result<Config, ConfigError> {
        parse(Path::new("config.toml"), text)
    }

    fn press_all(keymap: &mut Keymap, keys: &[&str]) -> Vec<Outcome> {
        keys.iter()
            .map(|key| keymap.press(key.parse().expect("a key")))
            .collect()
    }

    #[test]
    fn bindings_replace_and_unbind_defaults_in_their_mode() {
        let mut keymap =
            read("[keys]\nprefix = \"ctrl-a\"\n\n[keys.pane]\nv = \"split-right\"\nr = \"none\"\n")
                .expect("a config")
                .keymap;
        assert_eq!(keymap.prefix, Chord::ctrl(Key::Char('a')));
        keymap.press(Chord::ctrl(Key::Char('a')));
        keymap.press(Chord::plain(Key::Char('p')));
        assert_eq!(
            keymap.press(Chord::plain(Key::Char('v'))),
            Outcome::Run(Command::SplitRight)
        );
        // A split closes pane mode; open it again.
        keymap.press(Chord::ctrl(Key::Char('a')));
        keymap.press(Chord::plain(Key::Char('p')));
        assert_eq!(
            keymap.press(Chord::plain(Key::Char('r'))),
            Outcome::Consumed
        );
    }

    #[test]
    fn errors_name_the_line_and_the_reason() {
        let error = read("[themes]\nname = \"x\"\n").expect_err("an unknown section");
        assert_eq!(error.line, 1);
        assert!(error.reason.contains("themes"), "{}", error.reason);
        let error = read("[theme]\n\naccent = \"blue\"\n").expect_err("a named colour");
        assert_eq!(error.line, 3);
        let error = read("[theme]\nvariant = \"sepia\"\n").expect_err("an unknown variant");
        assert_eq!(error.line, 2);
        let error = read("[worktrees]\nlocation = \"/wt/{repo}\"\n")
            .expect_err("no branch in the location");
        assert_eq!(error.line, 2);
        let error = read("[worktrees]\nlocation = \"wt/{branch}\"\n").expect_err("a relative path");
        assert_eq!(error.line, 2);
        let error = read("[agents]\ndefault = \"gpt\"\n").expect_err("an unknown agent");
        assert_eq!(error.line, 2);
        let error = read("[notifications]\n\nfailed = \"loud\"\n").expect_err("an unknown notice");
        assert_eq!(error.line, 3);
    }

    #[test]
    fn a_bad_binding_is_skipped_and_the_rest_of_the_file_applies() {
        let config = read(concat!(
            "[keys]\n",
            "\n",
            "[keys.tab]\n",
            "n = \"new-tab\"\n",
            "q = \"quit-everything\"\n",
            "x = \"rename-tab\"\n",
            "\n",
            "[keys.pane]\n",
            "\"hyper-x\" = \"close-pane\"\n",
            "esc = \"close-pane\"\n",
            "\"ctrl-[\" = \"close-pane\"\n",
            "\"ctrl-g\" = \"close-pane\"\n",
            "v = 3\n",
            "r = \"none\"\n",
            "\n",
            "[theme]\n",
            "variant = \"light\"\n",
        ))
        .expect("a config with warnings");
        let lines: Vec<usize> = config.warnings.iter().map(|warning| warning.line).collect();
        assert_eq!(lines, [5, 9, 10, 11, 12, 13]);
        assert_eq!(
            config.warnings[0].to_string(),
            "config.toml:5: [keys.tab] \"q\" = \"quit-everything\" skipped: \
             \"quit-everything\" is not a command"
        );
        assert!(
            config.warnings[1]
                .reason
                .contains("\"hyper-x\" is not a key"),
            "{}",
            config.warnings[1]
        );
        assert!(config.warnings[2].reason.contains("is taken"));
        assert!(config.warnings[4].reason.contains("is taken"));
        assert!(config.warnings[5].reason.contains("3 is not a command"));
        assert_eq!(
            config.notice().as_deref(),
            Some(
                "config.toml:5: [keys.tab] \"q\" = \"quit-everything\" skipped: \
                 \"quit-everything\" is not a command (and 5 more)"
            )
        );
        // The good bindings and the other sections apply.
        assert_eq!(config.theme.variant, Some(Variant::Light));
        let mut keymap = config.keymap;
        let tab = keymap.bindings(Mode::Tab);
        assert!(tab.contains(&(Chord::plain(Key::Char('x')), Command::RenameTab)));
        assert!(
            !tab.iter()
                .any(|(chord, _)| *chord == Chord::plain(Key::Char('q')))
        );
        let pane = keymap.bindings(Mode::Pane);
        assert!(
            !pane
                .iter()
                .any(|(chord, _)| *chord == Chord::plain(Key::Char('r')))
        );
        assert!(
            !pane
                .iter()
                .any(|(chord, _)| *chord == Chord::plain(Key::Char('v')))
        );
        // The prefix and esc still work as they did.
        assert_eq!(
            press_all(&mut keymap, &["ctrl-g", "p", "esc"]),
            [Outcome::Consumed, Outcome::Consumed, Outcome::Consumed]
        );
        assert_eq!(keymap.mode(), Mode::Normal);
    }

    #[test]
    fn a_bad_prefix_keeps_the_default_prefix() {
        let config = read("[keys]\nprefix = \"hyper-x\"\n\n[keys.pane]\nv = \"split-right\"\n")
            .expect("a config with a warning");
        assert_eq!(config.warnings.len(), 1);
        assert_eq!(config.warnings[0].line, 2);
        assert!(
            config.warnings[0]
                .reason
                .contains("the prefix stays ctrl-g"),
            "{}",
            config.warnings[0]
        );
        assert_eq!(config.keymap.prefix, Chord::ctrl(Key::Char('g')));
        assert!(
            config
                .keymap
                .bindings(Mode::Pane)
                .contains(&(Chord::plain(Key::Char('v')), Command::SplitRight))
        );
    }

    #[test]
    fn copy_mode_keys_bind_and_unbind_from_the_file() {
        let config = read(concat!(
            "[keys.copy]\n",
            "Y = \"copy-yank\"\n",
            "e = \"copy-word-forward\"\n",
            "N = \"none\"\n",
            "x = \"close-pane\"\n",
            "\n",
            "[keys.pane]\n",
            "y = \"copy-yank\"\n",
        ))
        .expect("a config");
        let copy = config.keymap.bindings(Mode::Copy);
        assert!(copy.contains(&(Chord::plain(Key::Char('Y')), Command::CopyYank)));
        assert!(copy.contains(&(
            Chord::plain(Key::Char('e')),
            Command::CopyMove(crate::keys::CopyMotion::WordForward)
        )));
        assert!(
            !copy
                .iter()
                .any(|(chord, _)| *chord == Chord::plain(Key::Char('N')))
        );
        // The other copy keys keep their defaults.
        assert!(copy.contains(&(Chord::plain(Key::Char('y')), Command::CopyYank)));
        // Copy mode takes only its own commands, and they work nowhere else.
        let lines: Vec<usize> = config.warnings.iter().map(|warning| warning.line).collect();
        assert_eq!(lines, [5, 8]);
        assert!(
            config.warnings[0]
                .reason
                .contains("not a copy mode command")
        );
        assert!(config.warnings[1].reason.contains("only in [keys.copy]"));
        assert!(
            !copy
                .iter()
                .any(|(chord, _)| *chord == Chord::plain(Key::Char('x')))
        );
        assert!(
            !config
                .keymap
                .bindings(Mode::Pane)
                .iter()
                .any(|(chord, _)| *chord == Chord::plain(Key::Char('y')))
        );
    }

    #[test]
    fn every_copy_command_the_key_sheet_names_reads_back() {
        for (chord, command) in Keymap::default().bindings(Mode::Copy) {
            let config = read(&format!(
                "[keys.copy]\n\"{chord}\" = \"{}\"\n",
                command.name()
            ))
            .expect("a config");
            assert_eq!(config.warnings, [], "{chord} {}", command.name());
            assert_eq!(config.keymap, Keymap::default());
        }
    }

    #[test]
    fn an_unknown_mode_table_is_still_an_error() {
        let error = read("[keys.insert]\nh = \"focus-left\"\n").expect_err("no such mode");
        assert!(error.reason.contains("insert"), "{}", error.reason);
    }

    #[test]
    fn keys_without_the_prefix_bind_in_keys_normal_and_never_take_typing() {
        let config = read(concat!(
            "[keys.normal]\n",
            "\"alt-h\" = \"focus-left\"\n",
            "\"alt-p\" = \"mode-pane\"\n",
            "\"f6\" = \"next-tab\"\n",
            "h = \"focus-left\"\n",
            "\"ctrl-g\" = \"palette\"\n",
            "esc = \"palette\"\n",
            "\"ctrl-[\" = \"palette\"\n",
            "\"shift-left\" = \"previous-tab\"\n",
            "\"alt-y\" = \"copy-yank\"\n",
        ))
        .expect("a config with warnings");
        let lines: Vec<usize> = config.warnings.iter().map(|warning| warning.line).collect();
        assert_eq!(lines, [5, 6, 7, 8, 9, 10]);
        assert!(
            config.warnings[0]
                .reason
                .contains("would take typing from the pane"),
            "{}",
            config.warnings[0]
        );
        assert!(config.warnings[1].reason.contains("is taken"));
        assert!(config.warnings[2].reason.contains("is taken"));
        assert!(config.warnings[3].reason.contains("is taken"));
        assert!(config.warnings[4].reason.contains("would take typing"));
        assert!(config.warnings[5].reason.contains("only in [keys.copy]"));
        let mut keymap = config.keymap;
        assert_eq!(keymap.bindings(Mode::Normal).len(), 3);
        assert_eq!(
            press_all(&mut keymap, &["alt-h", "h", "f6", "alt-p"]),
            [
                Outcome::Run(Command::Focus(crate::layout::Side::Left)),
                Outcome::ToPane,
                Outcome::Run(Command::NextTab),
                Outcome::Consumed
            ]
        );
        assert_eq!(keymap.mode(), Mode::Pane);
        // The prefix stays the prefix.
        keymap.reset();
        assert_eq!(
            press_all(&mut keymap, &["ctrl-g", "z"]),
            [Outcome::Consumed, Outcome::Run(Command::ToggleZoom)]
        );
    }

    #[test]
    fn a_key_runs_a_program_from_a_line_or_an_argv() {
        use crate::runs::{RunDir, RunPlace};
        let config = read(concat!(
            "[keys.command]\n",
            "g = { run = \"lazygit --path 'my repo'\" }\n",
            "\n",
            "[keys.normal]\n",
            "\"alt-t\" = { run = [\"htop\", \"-d\", \"10\"], place = \"tab\", cwd = \"workspace\" }\n",
            "\n",
            "[keys.pane]\n",
            "t = { run = \"tig\", place = \"down\" }\n",
        ))
        .expect("a config");
        assert_eq!(config.warnings, []);
        let mut keymap = config.keymap;
        let Outcome::Run(Command::Run(index)) = press_all(&mut keymap, &["ctrl-g", "g"])[1] else {
            panic!("ctrl-g g runs nothing");
        };
        let lazygit = keymap.run(index).expect("lazygit");
        assert_eq!(lazygit.argv, ["lazygit", "--path", "my repo"]);
        assert_eq!(
            (lazygit.place, lazygit.dir),
            (RunPlace::Float, RunDir::Pane)
        );
        let Outcome::Run(Command::Run(index)) = press_all(&mut keymap, &["alt-t"])[0] else {
            panic!("alt-t runs nothing");
        };
        let htop = keymap.run(index).expect("htop");
        assert_eq!(htop.argv, ["htop", "-d", "10"]);
        assert_eq!((htop.place, htop.dir), (RunPlace::Tab, RunDir::Workspace));
        let Outcome::Run(Command::Run(index)) = press_all(&mut keymap, &["ctrl-g", "p", "t"])[2]
        else {
            panic!("pane mode t runs nothing");
        };
        assert_eq!(keymap.run(index).map(|run| run.place), Some(RunPlace::Down));
    }

    #[test]
    fn a_bad_program_binding_is_skipped_and_the_key_keeps_its_default() {
        let config = read(concat!(
            "[keys.command]\n",
            "n = { run = \"\" }\n",
            "x = { run = \"top\", place = \"left\" }\n",
            "z = { run = \"echo 'open\" }\n",
            "g = { program = \"tig\" }\n",
            "\n",
            "[keys.copy]\n",
            "t = { run = \"tig\" }\n",
            "\n",
            "[keys.tab]\n",
            "g = { run = [\"tig\"] }\n",
        ))
        .expect("a config with warnings");
        let lines: Vec<usize> = config.warnings.iter().map(|warning| warning.line).collect();
        assert_eq!(lines, [2, 3, 4, 5, 8]);
        for (warning, reason) in config.warnings.iter().zip([
            "names no program",
            "place \"left\" is not float, right, down or tab",
            "is not closed",
            "\"program\" is not run, place or cwd",
            "copy mode runs no program",
        ]) {
            assert!(warning.reason.contains(reason), "{warning}");
        }
        assert!(
            config.warnings[0]
                .reason
                .starts_with("[keys.command] \"n\" = { run = \"\" } skipped"),
            "{}",
            config.warnings[0]
        );
        // The keys keep their defaults; the good binding applies.
        let command = config.keymap.bindings(Mode::Command);
        assert!(command.contains(&(Chord::plain(Key::Char('n')), Command::SplitRight)));
        assert!(command.contains(&(Chord::plain(Key::Char('x')), Command::ClosePane)));
        assert!(command.contains(&(Chord::plain(Key::Char('z')), Command::ToggleZoom)));
        assert!(
            config
                .keymap
                .bindings(Mode::Tab)
                .contains(&(Chord::plain(Key::Char('g')), Command::Run(0)))
        );
        assert_eq!(
            config.keymap.run(0).map(|run| run.argv.clone()),
            Some(vec!["tig".to_owned()])
        );
    }

    #[test]
    fn the_keys_without_the_prefix_in_the_docs_read_with_no_warning() {
        let docs = include_str!("../../../site/src/content/docs/reference/keys.md");
        let start = docs
            .find("```toml\n[keys.normal]\n")
            .expect("a [keys.normal] example in the key reference");
        let block = &docs[start + "```toml\n".len()..];
        let block = &block[..block.find("```").expect("the block's end")];
        let config = read(block).expect("the example reads");
        assert_eq!(config.warnings, []);
        assert!(config.keymap.bindings(Mode::Normal).len() >= 8);
    }

    #[test]
    fn the_theme_forces_a_variant_and_replaces_the_accent() {
        let theme = read("[theme]\nvariant = \"light\"\naccent = \"#cc3311\"\n")
            .expect("a config")
            .theme
            .resolve(Some(Rgb::hex(0x000000)), None);
        assert_eq!(theme.variant, Variant::Light);
        assert_eq!(theme.accent, Rgb::hex(0xCC3311));
    }

    #[test]
    fn the_native_clipboard_is_on_unless_the_config_turns_it_off() {
        assert!(read("").expect("a config").native_clipboard);
        assert!(
            !read("[clipboard]\nnative = false\n")
                .expect("a config")
                .native_clipboard
        );
        assert!(read("[clipboard]\nnative = \"no\"\n").is_err());
    }

    #[test]
    fn a_panes_bell_rings_unless_the_config_turns_it_off() {
        assert!(read("").expect("a config").bell_audible);
        assert!(
            !read("[bell]\naudible = false\n")
                .expect("a config")
                .bell_audible
        );
        assert!(read("[bell]\nloud = true\n").is_err());
    }

    #[test]
    fn the_wheel_scrolls_three_lines_a_notch_unless_the_config_says_otherwise() {
        assert_eq!(read("").expect("a config").scroll_lines, 3);
        let config = read("[mouse]\nscroll-lines = 5\n").expect("a config");
        assert_eq!(config.scroll_lines, 5);
        for wrong in ["0", "-2", "101"] {
            let error = read(&format!("[mouse]\n\nscroll-lines = {wrong}\n"))
                .expect_err("lines out of range");
            assert_eq!(error.line, 3);
        }
    }

    #[test]
    fn agents_resume_after_a_restart_only_when_the_config_says_so() {
        assert!(!read("").expect("a config").resume_agents);
        assert!(
            !read("[agents]\nresume-after-restart = false\n")
                .expect("a config")
                .resume_agents
        );
        assert!(
            read("[agents]\nresume-after-restart = true\n")
                .expect("a config")
                .resume_agents
        );
        assert!(read("[agents]\nresume-after-restart = \"yes\"\n").is_err());
    }

    #[test]
    fn new_panes_keep_ten_thousand_lines_unless_the_config_says_otherwise() {
        assert_eq!(read("").expect("a config").scrollback_lines, 10_000);
        let config = read("[terminal]\nscrollback-lines = 50000\n").expect("a config");
        assert_eq!(config.scrollback_lines, 50_000);
        assert_eq!(
            read("[terminal]\nscrollback-lines = 0\n")
                .expect("a config")
                .scrollback_lines,
            0
        );
        for wrong in ["-1", "100001", "\"many\""] {
            let error = read(&format!("[terminal]\n\nscrollback-lines = {wrong}\n"))
                .expect_err("lines out of range");
            assert_eq!(error.line, 3, "{wrong}");
        }
    }

    #[test]
    fn a_configured_shell_is_one_program() {
        assert_eq!(read("").expect("a config").shell, None);
        assert_eq!(
            read("[terminal]\nshell = \"/usr/bin/fish\"\n")
                .expect("a config")
                .shell
                .as_deref(),
            Some("/usr/bin/fish")
        );
        assert_eq!(
            read("[terminal]\nshell = \"zsh\"\n")
                .expect("a config")
                .shell
                .as_deref(),
            Some("zsh")
        );
        for wrong in ["\"\"", "\"  \"", "\"fish -l\""] {
            let error =
                read(&format!("[terminal]\nshell = {wrong}\n")).expect_err("not one program");
            assert_eq!(error.line, 2, "{wrong}");
        }
        assert!(read("[terminal]\nshel = \"fish\"\n").is_err());
    }

    #[test]
    fn a_missing_file_is_the_defaults() {
        assert_eq!(
            load(Path::new("/nonexistent/twyx/config.toml")),
            Ok(Config::default())
        );
    }
}
