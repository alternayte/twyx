//! Integrations: the hooks or plugin twyx installs into an agent's own
//! config, so the agent reports its state and session through `twyx notify`,
//! and the twyx skills in the agent's skill directory.
//!
//! Each change is planned first, as the file's text before and after, so the
//! user sees the exact change before twyx writes it. A marker with the
//! integration version identifies twyx's part, for `status` and `remove`.

use std::path::{Path, PathBuf};
use std::str::FromStr;

use anyhow::{Context, Result, bail};
use serde_json::{Map, Value, json};

use crate::agent::AgentKinds;

/// The version of what twyx writes. A newer one replaces an older one on
/// install.
pub const VERSION: u32 = 2;

const MARK: &str = "twyx integration ";

/// Claude Code's hook events and what each reports. `twyx notify` reads the
/// hook's event from its stdin and takes a post-tool `working` as
/// `tool-finished`, which only an approval turns into working; the hooks of
/// integration version 2 say `working` and work as they are.
const CLAUDE_EVENTS: &[(&str, &str)] = &[
    ("SessionStart", "session"),
    ("UserPromptSubmit", "working"),
    ("PermissionRequest", "awaiting-approval"),
    ("PostToolUse", "working"),
    ("PostToolUseFailure", "working"),
    ("Stop", "turn-finished"),
    ("StopFailure", "error"),
];

const PI: &str = include_str!("../integrations/pi.ts");
const OPENCODE: &str = include_str!("../integrations/opencode.ts");

/// The skill that teaches an agent to drive twyx.
pub const SKILL: &str = include_str!("../../../docs/skill.md");
/// The skill that teaches an agent to set a repository up for twyx.
pub const SETUP_SKILL: &str = include_str!("../../../docs/skill-setup.md");

/// The skills an install writes, by directory name.
const SKILLS: [(&str, &str); 2] = [("twyx", SKILL), ("twyx-setup", SETUP_SKILL)];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Integration {
    /// Hooks in Claude Code's `settings.json`.
    ClaudeCode,
    /// An extension file in Pi's `extensions/`.
    Pi,
    /// A plugin file in OpenCode's `plugins/`.
    OpenCode,
    /// The `notify` program in Codex's `config.toml`, chained to the one
    /// the user had.
    Codex,
    /// A `stop` hook in Cursor's `hooks.json`.
    Cursor,
}

impl FromStr for Integration {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        match text {
            "claude-code" => Ok(Self::ClaudeCode),
            "pi" => Ok(Self::Pi),
            "opencode" => Ok(Self::OpenCode),
            "codex" => Ok(Self::Codex),
            "cursor" => Ok(Self::Cursor),
            other => Err(format!(
                "integration {other:?} is not claude-code, pi, opencode, codex or cursor"
            )),
        }
    }
}

/// Where each agent keeps its config.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Locations {
    pub claude: PathBuf,
    pub pi: PathBuf,
    pub opencode: PathBuf,
    pub codex: PathBuf,
    pub cursor: PathBuf,
}

impl Locations {
    /// The agents' own defaults and the variables that move them.
    pub fn from_env() -> Result<Self> {
        let home = PathBuf::from(std::env::var_os("HOME").context("HOME is not set")?);
        let var = |name: &str| std::env::var_os(name).filter(|value| !value.is_empty());
        let mut at = Self::under(&home);
        if let Some(dir) = var("CLAUDE_CONFIG_DIR") {
            at.claude = dir.into();
        }
        if let Some(dir) = var("PI_CODING_AGENT_DIR") {
            at.pi = dir.into();
        }
        if let Some(dir) = var("XDG_CONFIG_HOME") {
            at.opencode = PathBuf::from(dir).join("opencode");
        }
        if let Some(dir) = var("CODEX_HOME") {
            at.codex = dir.into();
        }
        Ok(at)
    }

    /// The defaults under one home directory.
    pub fn under(home: &Path) -> Self {
        Self {
            claude: home.join(".claude"),
            pi: home.join(".pi/agent"),
            opencode: home.join(".config/opencode"),
            codex: home.join(".codex"),
            cursor: home.join(".cursor"),
        }
    }
}

/// One file's text before and after a change; `None` is no file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub path: PathBuf,
    pub before: Option<String>,
    pub after: Option<String>,
    /// What the change does, in a few words.
    pub summary: String,
}

impl Change {
    /// Writes the change: a new file through a rename, so a reader never
    /// sees half of it, with the old file's permissions. Deleting a skill
    /// also deletes its directory once it is empty.
    pub fn apply(&self) -> Result<()> {
        let Some(after) = &self.after else {
            std::fs::remove_file(&self.path)
                .with_context(|| format!("delete {}", self.path.display()))?;
            if self.path.file_name().is_some_and(|name| name == "SKILL.md")
                && let Some(parent) = self.path.parent()
            {
                let _ = std::fs::remove_dir(parent);
            }
            return Ok(());
        };
        let parent = self.path.parent().context("a file has a directory")?;
        std::fs::create_dir_all(parent).with_context(|| format!("create {}", parent.display()))?;
        let name = self
            .path
            .file_name()
            .context("a file has a name")?
            .to_string_lossy();
        let temporary = parent.join(format!(".{name}.twyx-{}", std::process::id()));
        std::fs::write(&temporary, after)
            .with_context(|| format!("write {}", temporary.display()))?;
        if let Ok(metadata) = std::fs::metadata(&self.path) {
            std::fs::set_permissions(&temporary, metadata.permissions())
                .with_context(|| format!("set the mode of {}", temporary.display()))?;
        }
        std::fs::rename(&temporary, &self.path)
            .with_context(|| format!("write {}", self.path.display()))
    }
}

impl Integration {
    pub fn name(self) -> &'static str {
        match self {
            Self::ClaudeCode => "claude-code",
            Self::Pi => "pi",
            Self::OpenCode => "opencode",
            Self::Codex => "codex",
            Self::Cursor => "cursor",
        }
    }

    /// The file the integration changes.
    pub fn file(self, at: &Locations) -> PathBuf {
        match self {
            Self::ClaudeCode => at.claude.join("settings.json"),
            Self::Pi => at.pi.join("extensions/twyx.ts"),
            Self::OpenCode => at.opencode.join("plugins/twyx.ts"),
            Self::Codex => at.codex.join("config.toml"),
            Self::Cursor => at.cursor.join("hooks.json"),
        }
    }

    /// The directory the agent reads skills from, one directory per skill.
    pub fn skills(self, at: &Locations) -> PathBuf {
        match self {
            Self::ClaudeCode => at.claude.join("skills"),
            Self::Pi => at.pi.join("skills"),
            Self::OpenCode => at.opencode.join("skills"),
            Self::Codex => at.codex.join("skills"),
            Self::Cursor => at.cursor.join("skills"),
        }
    }

    /// The installed version, if twyx's part is there.
    pub fn status(self, at: &Locations) -> Result<Option<u32>> {
        let path = self.file(at);
        let Some(text) = read(&path)? else {
            return Ok(None);
        };
        Ok(match self {
            Self::ClaudeCode => {
                let mut versions = Vec::new();
                commands(&settings(&path, &text)?, &mut |command| {
                    versions.extend(version(command));
                });
                versions.into_iter().min()
            }
            Self::Cursor => {
                let mut versions = Vec::new();
                cursor_commands(&settings(&path, &text)?, &mut |command| {
                    versions.extend(version(command));
                });
                versions.into_iter().min()
            }
            Self::Codex => codex_notify(&path, &text)?
                .and_then(|notify| notify.get(2).and_then(|script| version(script))),
            Self::Pi | Self::OpenCode => text.lines().next().and_then(version),
        })
    }

    /// The changes that install this version for the agent kind `agent`:
    /// none when it is installed already.
    pub fn install(self, at: &Locations, agent: &str) -> Result<Vec<Change>> {
        let mut changes: Vec<Change> = self.install_file(at, agent)?.into_iter().collect();
        for (name, text) in SKILLS {
            let path = self.skills(at).join(name).join("SKILL.md");
            let before = read(&path)?;
            if let Some(text) = &before
                && skill_version(text).is_none()
            {
                bail!(
                    "{} exists and twyx did not write it; move it away first",
                    path.display()
                );
            }
            let after = format!("{}\n<!-- {MARK}{VERSION} -->\n", text.trim_end());
            if before.as_deref() != Some(after.as_str()) {
                changes.push(Change {
                    summary: format!(
                        "{} the {name} skill",
                        if before.is_some() { "updates" } else { "adds" }
                    ),
                    path,
                    before,
                    after: Some(after),
                });
            }
        }
        Ok(changes)
    }

    fn install_file(self, at: &Locations, agent: &str) -> Result<Option<Change>> {
        let path = self.file(at);
        let before = read(&path)?;
        let after = match self {
            Self::ClaudeCode => {
                let mut value = match &before {
                    Some(text) => settings(&path, text)?,
                    None => Value::Object(Map::new()),
                };
                strip(&mut value);
                let Some(object) = value.as_object_mut() else {
                    bail!("{} does not hold a JSON object", path.display());
                };
                let hooks = object
                    .entry("hooks")
                    .or_insert_with(|| Value::Object(Map::new()));
                let Some(hooks) = hooks.as_object_mut() else {
                    bail!("\"hooks\" in {} is not an object", path.display());
                };
                for (event, report) in CLAUDE_EVENTS {
                    let groups = hooks
                        .entry(*event)
                        .or_insert_with(|| Value::Array(Vec::new()));
                    let Some(groups) = groups.as_array_mut() else {
                        bail!("{event} in {} is not a list", path.display());
                    };
                    groups.push(json!({
                        "hooks": [{ "type": "command", "command": claude_command(report, agent) }]
                    }));
                }
                pretty(&value)?
            }
            Self::Cursor => {
                let mut value = match &before {
                    Some(text) => settings(&path, text)?,
                    None => json!({ "version": 1 }),
                };
                strip_cursor(&mut value);
                let Some(object) = value.as_object_mut() else {
                    bail!("{} does not hold a JSON object", path.display());
                };
                let hooks = object
                    .entry("hooks")
                    .or_insert_with(|| Value::Object(Map::new()));
                let Some(hooks) = hooks.as_object_mut() else {
                    bail!("\"hooks\" in {} is not an object", path.display());
                };
                let stop = hooks
                    .entry("stop")
                    .or_insert_with(|| Value::Array(Vec::new()));
                let Some(stop) = stop.as_array_mut() else {
                    bail!("stop in {} is not a list", path.display());
                };
                stop.push(json!({ "command": cursor_command(agent) }));
                pretty(&value)?
            }
            Self::Codex => {
                let mut document = codex_document(&path, before.as_deref().unwrap_or(""))?;
                let own = codex_own(&path, &document)?;
                let mut notify = toml_edit::Array::new();
                for arg in ["sh", "-c", &codex_script(agent), "twyx-notify"] {
                    notify.push(arg);
                }
                for arg in own {
                    notify.push(arg);
                }
                document["notify"] = toml_edit::value(notify);
                document.to_string()
            }
            Self::Pi | Self::OpenCode => {
                if let Some(text) = &before
                    && text.lines().next().and_then(version).is_none()
                {
                    bail!(
                        "{} exists and twyx did not write it; move it away first",
                        path.display()
                    );
                }
                let template = if self == Self::Pi { PI } else { OPENCODE };
                template
                    .replace("{agent}", agent)
                    .replace("{version}", &VERSION.to_string())
            }
        };
        if before.as_deref() == Some(after.as_str()) {
            return Ok(None);
        }
        let updates = before.is_some() && self.status(at)?.is_some();
        let summary = match (self, updates) {
            (Self::ClaudeCode, true) => "updates the hooks that run twyx notify",
            (Self::ClaudeCode, false) => "adds hooks that run twyx notify",
            (Self::Pi, true) => "updates the Pi extension that runs twyx notify",
            (Self::Pi, false) => "adds a Pi extension that runs twyx notify",
            (Self::OpenCode, true) => "updates the OpenCode plugin that runs twyx notify",
            (Self::OpenCode, false) => "adds an OpenCode plugin that runs twyx notify",
            (Self::Codex, true) => "updates the notify program that runs twyx notify",
            (Self::Codex, false) => {
                "sets notify to run twyx notify, then the notify program you had"
            }
            (Self::Cursor, true) => "updates the stop hook that runs twyx notify",
            (Self::Cursor, false) => "adds a stop hook that runs twyx notify",
        };
        Ok(Some(Change {
            path,
            before,
            after: Some(after),
            summary: summary.to_owned(),
        }))
    }

    /// The changes that remove twyx's part and its skills: none when they
    /// are not there.
    pub fn remove(self, at: &Locations) -> Result<Vec<Change>> {
        let mut changes: Vec<Change> = self.remove_file(at)?.into_iter().collect();
        for (name, _) in SKILLS {
            let path = self.skills(at).join(name).join("SKILL.md");
            if let Some(text) = read(&path)?
                && skill_version(&text).is_some()
            {
                changes.push(Change {
                    path,
                    before: Some(text),
                    after: None,
                    summary: format!("deletes the {name} skill"),
                });
            }
        }
        Ok(changes)
    }

    fn remove_file(self, at: &Locations) -> Result<Option<Change>> {
        if self.status(at)?.is_none() {
            return Ok(None);
        }
        let path = self.file(at);
        let before = read(&path)?;
        let (after, summary) = match self {
            Self::ClaudeCode => {
                let mut value = settings(&path, before.as_deref().unwrap_or("{}"))?;
                strip(&mut value);
                (
                    Some(pretty(&value)?),
                    "removes the hooks that run twyx notify",
                )
            }
            Self::Cursor => {
                let mut value = settings(&path, before.as_deref().unwrap_or("{}"))?;
                strip_cursor(&mut value);
                // A file that held only twyx's hook goes with it.
                if value == json!({ "version": 1 }) {
                    (None, "deletes the hooks file that held only twyx's hook")
                } else {
                    (
                        Some(pretty(&value)?),
                        "removes the stop hook that runs twyx notify",
                    )
                }
            }
            Self::Codex => {
                let mut document = codex_document(&path, before.as_deref().unwrap_or(""))?;
                let own = codex_own(&path, &document)?;
                if own.is_empty() {
                    document.remove("notify");
                } else {
                    let mut notify = toml_edit::Array::new();
                    for arg in own {
                        notify.push(arg);
                    }
                    document["notify"] = toml_edit::value(notify);
                }
                (
                    Some(document.to_string()),
                    "puts back the notify program you had",
                )
            }
            Self::Pi => (None, "deletes the Pi extension"),
            Self::OpenCode => (None, "deletes the OpenCode plugin"),
        };
        Ok(Some(Change {
            path,
            before,
            after,
            summary: summary.to_owned(),
        }))
    }
}

/// Whether the agent kind `kind` reports a trusted turn end: it reports its
/// state itself, or its integration is installed, at any version.
pub fn reports_turns(kinds: &AgentKinds, kind: &str, at: &Locations) -> bool {
    kinds.get(kind).is_some_and(|kind| kind.reports_state) || installed(kinds, kind, at)
}

/// Whether the integration of the agent kind `kind` is installed, at any
/// version.
pub fn installed(kinds: &AgentKinds, kind: &str, at: &Locations) -> bool {
    kinds
        .get(kind)
        .and_then(|kind| kind.integration)
        .is_some_and(|integration| integration.status(at).ok().flatten().is_some())
}

/// The agent kinds with an integration whose first command is on `PATH`,
/// and the changes that install each, for the ones not installed at this
/// version.
pub fn offers(
    kinds: &AgentKinds,
    at: &Locations,
) -> Vec<(String, Integration, Result<Vec<Change>>)> {
    kinds
        .all()
        .filter_map(|kind| {
            let integration = kind.integration?;
            on_path(kind.command.first()?).then_some(())?;
            let changes = integration.install(at, &kind.name);
            if changes.as_ref().is_ok_and(Vec::is_empty) {
                return None;
            }
            Some((kind.name.clone(), integration, changes))
        })
        .collect()
}

/// Whether `program` names an executable file in a directory on `PATH`.
pub fn on_path(program: &str) -> bool {
    use std::os::unix::fs::PermissionsExt;
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path).any(|dir| {
        std::fs::metadata(dir.join(program))
            .is_ok_and(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
    })
}

fn read(path: &Path) -> Result<Option<String>> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("read {}", path.display())),
    }
}

fn settings(path: &Path, text: &str) -> Result<Value> {
    serde_json::from_str(text).with_context(|| format!("read {} as JSON", path.display()))
}

fn pretty(value: &Value) -> Result<String> {
    let mut text = serde_json::to_string_pretty(value).context("write JSON")?;
    text.push('\n');
    Ok(text)
}

/// The hook command. It does nothing outside a twyx pane or without twyx on
/// `PATH`, and it always exits 0: Claude Code reads exit 2 as "block".
fn claude_command(report: &str, agent: &str) -> String {
    format!(
        "[ -n \"$TWYX_PANE_ID\" ] && command -v twyx >/dev/null && \
         twyx notify {report} --agent {agent} --session-from-stdin session_id; \
         exit 0 # {MARK}{VERSION}"
    )
}

/// Cursor's stop hook: the turn ended. It does nothing outside a twyx pane.
fn cursor_command(agent: &str) -> String {
    format!(
        "[ -n \"$TWYX_PANE_ID\" ] && command -v twyx >/dev/null && \
         twyx notify turn-finished --agent {agent} --session-from-stdin conversation_id; \
         exit 0 # {MARK}{VERSION}"
    )
}

/// The script Codex's `notify` runs with `sh -c`. Codex adds the event's
/// JSON as the last argument; the arguments before it are the notify
/// program the user had, which runs after twyx with the same JSON.
fn codex_script(agent: &str) -> String {
    format!(
        "for last; do :; done; \
         [ -n \"$TWYX_PANE_ID\" ] && command -v twyx >/dev/null && \
         printf '%s' \"$last\" | twyx notify turn-finished --agent {agent} --session-from-stdin thread-id; \
         [ \"$#\" -gt 1 ] && \"$@\"; exit 0 # {MARK}{VERSION}"
    )
}

fn codex_document(path: &Path, text: &str) -> Result<toml_edit::DocumentMut> {
    text.parse()
        .with_context(|| format!("read {} as TOML", path.display()))
}

/// The `notify` argv in Codex's config, if it has one.
fn codex_notify(path: &Path, text: &str) -> Result<Option<Vec<String>>> {
    let document = codex_document(path, text)?;
    let Some(notify) = document.get("notify") else {
        return Ok(None);
    };
    let Some(array) = notify.as_array() else {
        bail!("notify in {} is not a list", path.display());
    };
    Ok(Some(
        array
            .iter()
            .map(|arg| arg.as_str().unwrap_or_default().to_owned())
            .collect(),
    ))
}

/// The notify program the user had: the argv after twyx's wrapper, or the
/// whole argv when twyx's is not there.
fn codex_own(path: &Path, document: &toml_edit::DocumentMut) -> Result<Vec<String>> {
    let notify = codex_notify(path, &document.to_string())?.unwrap_or_default();
    let ours = notify
        .get(2)
        .is_some_and(|script| version(script).is_some());
    Ok(if ours {
        notify.into_iter().skip(4).collect()
    } else {
        notify
    })
}

/// The version of a skill file twyx wrote: its last line carries the mark,
/// and the skill's own text may name `twyx integration` commands.
fn skill_version(text: &str) -> Option<u32> {
    text.trim_end().lines().last().and_then(version)
}

/// The version in a line that carries twyx's mark.
fn version(line: &str) -> Option<u32> {
    let (_, after) = line.split_once(MARK)?;
    after
        .split(|ch: char| !ch.is_ascii_digit())
        .next()?
        .parse()
        .ok()
}

/// Calls `found` with each hook command in Claude Code settings.
fn commands(value: &Value, found: &mut impl FnMut(&str)) {
    let Some(hooks) = value.get("hooks").and_then(Value::as_object) else {
        return;
    };
    for groups in hooks.values().filter_map(Value::as_array) {
        for group in groups {
            for hook in group
                .get("hooks")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                if let Some(command) = hook.get("command").and_then(Value::as_str) {
                    found(command);
                }
            }
        }
    }
}

/// Calls `found` with each hook command in Cursor's hooks file.
fn cursor_commands(value: &Value, found: &mut impl FnMut(&str)) {
    let Some(hooks) = value.get("hooks").and_then(Value::as_object) else {
        return;
    };
    for hook in hooks.values().filter_map(Value::as_array).flatten() {
        if let Some(command) = hook.get("command").and_then(Value::as_str) {
            found(command);
        }
    }
}

/// Removes twyx's hooks from Cursor's hooks file, and each event list and
/// `hooks` table that only they filled.
fn strip_cursor(value: &mut Value) {
    let Some(object) = value.as_object_mut() else {
        return;
    };
    let Some(hooks) = object.get_mut("hooks").and_then(Value::as_object_mut) else {
        return;
    };
    let mut emptied = false;
    hooks.retain(|_, list| {
        let Some(list) = list.as_array_mut() else {
            return true;
        };
        let before = list.len();
        list.retain(|hook| {
            !hook
                .get("command")
                .and_then(Value::as_str)
                .is_some_and(|command| version(command).is_some())
        });
        let keep = !(list.is_empty() && before > 0);
        emptied |= !keep;
        keep
    });
    if emptied && hooks.is_empty() {
        object.remove("hooks");
    }
}

/// Removes twyx's hooks from Claude Code settings, and each group, event
/// and `hooks` table that only they filled.
fn strip(value: &mut Value) {
    let ours = |hook: &Value| {
        hook.get("command")
            .and_then(Value::as_str)
            .is_some_and(|command| version(command).is_some())
    };
    let Some(object) = value.as_object_mut() else {
        return;
    };
    let Some(hooks) = object.get_mut("hooks").and_then(Value::as_object_mut) else {
        return;
    };
    let mut emptied = false;
    hooks.retain(|_, groups| {
        let Some(list) = groups.as_array_mut() else {
            return true;
        };
        let before = list.len();
        list.retain_mut(|group| {
            let Some(inner) = group.get_mut("hooks").and_then(Value::as_array_mut) else {
                return true;
            };
            let count = inner.len();
            inner.retain(|hook| !ours(hook));
            !(inner.is_empty() && count > 0)
        });
        let keep = !(list.is_empty() && before > 0);
        emptied |= !keep;
        keep
    });
    if emptied && hooks.is_empty() {
        object.remove("hooks");
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn home() -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "twyx-integration-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn claude_code_hooks_go_in_beside_the_users_own_and_come_out_exactly() {
        let home = home();
        let at = Locations::under(&home);
        let own = "{\n  \"model\": \"opus\",\n  \"hooks\": {\n    \"Stop\": [\n      {\n        \"hooks\": [\n          {\n            \"type\": \"command\",\n            \"command\": \"say done\"\n          }\n        ]\n      }\n    ]\n  }\n}\n";
        std::fs::create_dir_all(&at.claude).unwrap();
        std::fs::write(at.claude.join("settings.json"), own).unwrap();
        assert_eq!(Integration::ClaudeCode.status(&at).unwrap(), None);

        let changes = Integration::ClaudeCode.install(&at, "claude").unwrap();
        for change in &changes {
            change.apply().unwrap();
        }
        let change = &changes[0];
        assert_eq!(Integration::ClaudeCode.status(&at).unwrap(), Some(VERSION));
        assert!(at.claude.join("skills/twyx-setup/SKILL.md").exists());
        let installed: Value = serde_json::from_str(change.after.as_ref().unwrap()).unwrap();
        assert_eq!(installed["model"], "opus");
        assert_eq!(
            installed["hooks"]["Stop"][0]["hooks"][0]["command"],
            "say done"
        );
        let ours = installed["hooks"]["Stop"][1]["hooks"][0]["command"]
            .as_str()
            .unwrap();
        assert!(
            ours.contains("twyx notify turn-finished --agent claude"),
            "{ours}"
        );
        assert!(
            installed["hooks"]["PermissionRequest"][0]["hooks"][0]["command"]
                .as_str()
                .unwrap()
                .contains("awaiting-approval")
        );
        assert_eq!(
            Integration::ClaudeCode.install(&at, "claude").unwrap(),
            Vec::new(),
            "a second install changes nothing"
        );

        for change in Integration::ClaudeCode.remove(&at).unwrap() {
            change.apply().unwrap();
        }
        assert_eq!(
            std::fs::read_to_string(at.claude.join("settings.json")).unwrap(),
            own
        );
        assert!(!at.claude.join("skills/twyx").exists());
        assert_eq!(Integration::ClaudeCode.remove(&at).unwrap(), Vec::new());
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn an_older_version_is_replaced_and_a_file_twyx_did_not_write_is_left_alone() {
        let home = home();
        let at = Locations::under(&home);
        let old = claude_command("working", "claude")
            .replace(&format!("{MARK}{VERSION}"), &format!("{MARK}0"));
        let settings =
            json!({ "hooks": { "Stop": [{ "hooks": [{ "type": "command", "command": old }] }] } });
        std::fs::create_dir_all(&at.claude).unwrap();
        std::fs::write(at.claude.join("settings.json"), pretty(&settings).unwrap()).unwrap();
        assert_eq!(Integration::ClaudeCode.status(&at).unwrap(), Some(0));
        let changes = Integration::ClaudeCode.install(&at, "claude").unwrap();
        assert!(
            !changes[0]
                .after
                .as_ref()
                .unwrap()
                .contains(&format!("{MARK}0"))
        );

        let plugin = Integration::OpenCode.file(&at);
        std::fs::create_dir_all(plugin.parent().unwrap()).unwrap();
        std::fs::write(&plugin, "export const Mine = async () => ({})\n").unwrap();
        assert_eq!(Integration::OpenCode.status(&at).unwrap(), None);
        assert!(Integration::OpenCode.install(&at, "opencode").is_err());
        assert_eq!(Integration::OpenCode.remove(&at).unwrap(), Vec::new());
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn a_plugin_file_is_written_for_its_kind_and_deleted_on_remove() {
        let home = home();
        let at = Locations::under(&home);
        let changes = Integration::Pi.install(&at, "pi").unwrap();
        let change = &changes[0];
        assert_eq!(change.before, None);
        let text = change.after.as_ref().unwrap();
        assert!(text.contains("\"--agent\", \"pi\""), "{text}");
        assert!(!text.contains("{agent}") && !text.contains("{version}"));
        for change in &changes {
            change.apply().unwrap();
        }
        assert_eq!(Integration::Pi.status(&at).unwrap(), Some(VERSION));
        let removal = Integration::Pi.remove(&at).unwrap();
        assert_eq!(removal[0].after, None);
        for change in removal {
            change.apply().unwrap();
        }
        assert!(!Integration::Pi.file(&at).exists());
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn codex_notify_chains_to_the_users_program_and_comes_out_exactly() {
        let home = home();
        let at = Locations::under(&home);
        let own = "model = \"o3\"\nnotify = [\"say\", \"done\"]\n\n[tui]\nnotifications = true\n";
        std::fs::create_dir_all(&at.codex).unwrap();
        std::fs::write(at.codex.join("config.toml"), own).unwrap();
        for change in Integration::Codex.install(&at, "codex").unwrap() {
            change.apply().unwrap();
        }
        assert_eq!(Integration::Codex.status(&at).unwrap(), Some(VERSION));
        let text = std::fs::read_to_string(at.codex.join("config.toml")).unwrap();
        let notify = codex_notify(&at.codex.join("config.toml"), &text)
            .unwrap()
            .unwrap();
        assert_eq!(notify[..2], ["sh", "-c"]);
        assert_eq!(notify[3..], ["twyx-notify", "say", "done"]);
        assert!(text.contains("[tui]"), "{text}");
        assert_eq!(
            Integration::Codex.install(&at, "codex").unwrap(),
            Vec::new()
        );

        for change in Integration::Codex.remove(&at).unwrap() {
            change.apply().unwrap();
        }
        assert_eq!(
            std::fs::read_to_string(at.codex.join("config.toml")).unwrap(),
            own
        );
        std::fs::remove_dir_all(&home).unwrap();
    }
}
