//! How the daemon and the holders start.
//!
//! On Linux with a systemd user manager, the daemon runs as a transient
//! user unit and each holder in a transient scope of its own, so stopping
//! the daemon's unit or ending an SSH session does not end a pane. Elsewhere
//! both start as plain processes in their own sessions.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

/// The environment the daemon keeps under systemd, where a unit starts
/// with almost none. Panes inherit the daemon's environment, so this is
/// also what a pane starts with: the user's locale, editor, display, SSH
/// agent and proxies, and nothing of the login session that started it.
const KEPT: &[&str] = &[
    "PATH",
    "HOME",
    "USER",
    "LOGNAME",
    "SHELL",
    "LANG",
    "LANGUAGE",
    "TZ",
    "TMPDIR",
    "XDG_RUNTIME_DIR",
    "XDG_STATE_HOME",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "XDG_CACHE_HOME",
    "XDG_CONFIG_DIRS",
    "XDG_DATA_DIRS",
    "XDG_CURRENT_DESKTOP",
    "XDG_SESSION_TYPE",
    // The SSH agent, so that `git push` in a pane can sign in.
    "SSH_AUTH_SOCK",
    // The desktop, for clipboard tools, browsers and notifications.
    "DISPLAY",
    "WAYLAND_DISPLAY",
    "XAUTHORITY",
    "DBUS_SESSION_BUS_ADDRESS",
    "BROWSER",
    "EDITOR",
    "VISUAL",
    "PAGER",
    "TERMINFO_DIRS",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
    "http_proxy",
    "https_proxy",
    "no_proxy",
    "all_proxy",
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "NO_PROXY",
    "ALL_PROXY",
    "TWYX_BINARY",
];

/// Whether the daemon keeps the variable `name` set to `value` under
/// systemd: the ones in [`KEPT`] and every locale category, `LC_ALL` and
/// `LC_CTYPE` among them. The values go on systemd-run's command line,
/// which any user can read with ps, so a proxy with a password in its URL
/// stays out.
fn kept(name: &OsStr, value: &OsStr) -> bool {
    let Some(name) = name.to_str() else {
        return false;
    };
    if name.to_ascii_lowercase().ends_with("_proxy") && value.as_encoded_bytes().contains(&b'@') {
        return false;
    }
    (KEPT.contains(&name) || name.starts_with("LC_")) && !outer_identity(name)
}

/// Variables by which a terminal, a multiplexer or an agent CLI tells the
/// programs it runs where they run. A pane runs in twyx, not in the terminal
/// or the agent session that started the daemon, so a pane does not inherit
/// them: a program that read them would use the wrong terminal's features.
/// twyx sets `TERM_PROGRAM` and `TERM_PROGRAM_VERSION` itself.
const OUTER_IDENTITY: &[&str] = &[
    // Terminal.app, iTerm2, Ghostty, WezTerm, VS Code and others.
    "TERM_PROGRAM",
    "TERM_PROGRAM_VERSION",
    "TERM_SESSION_ID",
    // The outer terminal's colours; a pane has twyx's.
    "COLORFGBG",
    // iTerm2.
    "ITERM_SESSION_ID",
    "ITERM_PROFILE",
    "LC_TERMINAL",
    "LC_TERMINAL_VERSION",
    // kitty.
    "KITTY_WINDOW_ID",
    "KITTY_PID",
    "KITTY_PUBLIC_KEY",
    "KITTY_LISTEN_ON",
    "KITTY_INSTALLATION_DIR",
    // GNOME Terminal, Tilix and other VTE terminals.
    "VTE_VERSION",
    "GNOME_TERMINAL_SCREEN",
    "GNOME_TERMINAL_SERVICE",
    "TILIX_ID",
    "TERMINATOR_UUID",
    // Windows Terminal, under WSL.
    "WT_SESSION",
    "WT_PROFILE_ID",
    // JetBrains IDEs.
    "TERMINAL_EMULATOR",
    "XTERM_VERSION",
    // Multiplexers: a program in a pane is not inside tmux, screen or
    // Zellij, whatever started the daemon.
    "TMUX",
    "TMUX_PANE",
    "STY",
    "ZELLIJ",
    "ZELLIJ_SESSION_NAME",
    "ZELLIJ_PANE_ID",
    // Agent CLIs mark their own child processes; a pane is not one, and
    // Claude Code refuses to start where it sees CLAUDECODE.
    "CLAUDECODE",
    "CLAUDE_CODE_ENTRYPOINT",
    "CLAUDE_CODE_SESSION_ID",
    "CLAUDE_CODE_CHILD_SESSION",
    "CODEX_THREAD_ID",
    // The ports of another worktree, when a daemon starts from a pane.
    "TWYX_PORT",
];

/// Prefixes of variables that terminals set for the programs they run, all
/// of them about that terminal.
const OUTER_IDENTITY_PREFIXES: &[&str] = &["GHOSTTY_", "WEZTERM_", "ALACRITTY_", "KONSOLE_"];

/// Whether the variable `name` names the terminal, multiplexer or agent
/// session that started the daemon, which a pane does not inherit.
pub fn outer_identity(name: &str) -> bool {
    OUTER_IDENTITY.contains(&name)
        || OUTER_IDENTITY_PREFIXES
            .iter()
            .any(|prefix| name.starts_with(prefix))
}

/// The command that starts the daemon from `binary`.
pub fn daemon(binary: &Path) -> Command {
    match systemd_run() {
        Some(systemd_run) => {
            let mut command = Command::new(systemd_run);
            command.args(["--user", "--collect", "--quiet", "--unit=twyx-daemon"]);
            for (name, value) in std::env::vars_os().filter(|(name, value)| kept(name, value)) {
                let mut setting = std::ffi::OsString::from("--setenv=");
                setting.push(name);
                setting.push("=");
                setting.push(value);
                command.arg(setting);
            }
            command.arg("--").arg(binary).args(["daemon", "run"]);
            command
        }
        None => {
            let mut command = Command::new(binary);
            command.args(["daemon", "run"]);
            command
        }
    }
}

/// Whether the daemon's systemd unit is still loaded. A new daemon cannot
/// start under the unit's name until systemd has let go of the last one;
/// `--collect` makes that happen as soon as it exits. Without systemd
/// there is no unit.
pub fn daemon_unit_loaded() -> bool {
    if systemd_run().is_none() {
        return false;
    }
    let Some(systemctl) = find(OsStr::new("systemctl")) else {
        return false;
    };
    Command::new(systemctl)
        .args([
            "--user",
            "show",
            "--property=LoadState",
            "--value",
            "twyx-daemon.service",
        ])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .is_ok_and(|output| String::from_utf8_lossy(&output.stdout).trim() == "loaded")
}

/// The command that starts a holder for `pane` from `binary`; the caller
/// adds the holder's arguments.
pub fn holder(binary: &Path, pane: &str) -> Command {
    match systemd_run() {
        Some(systemd_run) => {
            let mut command = Command::new(systemd_run);
            // A scope keeps the holder as this process tree's child but out
            // of the daemon's unit.
            let unit = format!("--unit=twyx-pane-{pane}-{}", stamp());
            command.args(["--user", "--scope", "--collect", "--quiet"]);
            command.arg(unit).arg("--").arg(binary).arg("holder");
            command
        }
        None => {
            let mut command = Command::new(binary);
            command.arg("holder");
            command
        }
    }
}

/// `systemd-run`, when a systemd user manager runs for this user.
fn systemd_run() -> Option<PathBuf> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")?;
    if !Path::new(&runtime).join("systemd/private").exists() {
        return None;
    }
    find(OsStr::new("systemd-run"))
}

fn find(program: &OsStr) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|dir| dir.join(program))
        .find(|path| path.is_file())
}

fn stamp() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_nanos())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_daemon_keeps_the_agent_the_display_and_the_locale() {
        let keeps = |name: &str| kept(OsStr::new(name), OsStr::new("x"));
        for name in [
            "SSH_AUTH_SOCK",
            "DISPLAY",
            "WAYLAND_DISPLAY",
            "EDITOR",
            "TZ",
            "LC_CTYPE",
            "LC_ALL",
            "PATH",
        ] {
            assert!(keeps(name), "{name} is dropped");
        }
        for name in [
            "SSH_TTY",
            "XDG_SESSION_ID",
            "KITTY_WINDOW_ID",
            "LC_TERMINAL",
        ] {
            assert!(!keeps(name), "{name} is kept");
        }
        assert!(kept(
            OsStr::new("https_proxy"),
            OsStr::new("http://proxy:3128")
        ));
        assert!(!kept(
            OsStr::new("HTTPS_PROXY"),
            OsStr::new("http://me:secret@proxy:3128")
        ));
    }

    #[test]
    fn a_pane_does_not_inherit_the_outer_terminal() {
        for name in [
            "TERM_PROGRAM",
            "ITERM_SESSION_ID",
            "KITTY_WINDOW_ID",
            "GHOSTTY_RESOURCES_DIR",
            "WEZTERM_PANE",
            "TMUX",
            "CLAUDECODE",
            "TWYX_PORT",
        ] {
            assert!(outer_identity(name), "{name} reaches the pane");
        }
        for name in [
            "SSH_AUTH_SOCK",
            "DISPLAY",
            "LANG",
            "TERM",
            "COLORTERM",
            "HOME",
        ] {
            assert!(!outer_identity(name), "{name} is taken from the pane");
        }
    }
}
