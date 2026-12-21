//! The user's clipboard. The TUI always writes OSC 52 to the outer
//! terminal, which is what reaches the clipboard over SSH. Many terminals
//! ignore it, such as Terminal.app and those on VTE, so a client that runs
//! on the machine whose display it is on also hands the text to the
//! platform's own tool: `pbcopy` on macOS, `wl-copy` under Wayland, else
//! `xclip` or `xsel` under X11. The tool runs on its own thread, so a slow
//! one never holds up the screen, and a missing one is skipped.

use std::ffi::OsString;
use std::io::Write;
use std::process::{Command, Stdio};

use base64::Engine;

/// The OSC 52 sequence that puts `text` on the outer terminal's clipboard.
pub fn osc52(text: &str) -> String {
    let encoded = base64::engine::general_purpose::STANDARD.encode(text.as_bytes());
    format!("\x1b]52;c;{encoded}\x1b\\")
}

/// Whether the client runs over SSH, so the display, the clipboard and
/// the browser the user sees are another machine's.
pub fn over_ssh(var: impl Fn(&str) -> Option<OsString>) -> bool {
    let set = |name: &str| var(name).is_some_and(|value| !value.is_empty());
    set("SSH_CONNECTION") || set("SSH_TTY")
}

/// The tools that copy on this machine, in the order to try them, from
/// the client's environment; none over SSH, where the display is another
/// machine's.
pub fn tools(
    var: impl Fn(&str) -> Option<OsString>,
    macos: bool,
) -> Vec<(&'static str, &'static [&'static str])> {
    let set = |name: &str| var(name).is_some_and(|value| !value.is_empty());
    if over_ssh(&var) {
        return Vec::new();
    }
    if macos {
        return vec![("pbcopy", &[])];
    }
    let mut tools: Vec<(&'static str, &'static [&'static str])> = Vec::new();
    if set("WAYLAND_DISPLAY") {
        tools.push(("wl-copy", &[]));
    }
    if set("DISPLAY") {
        tools.push(("xclip", &["-selection", "clipboard"]));
        tools.push(("xsel", &["--clipboard", "--input"]));
    }
    tools
}

/// Hands `text` to the first of this machine's tools that starts, on a
/// thread of its own.
pub fn copy_natively(text: &str) {
    let tools = tools(|name| std::env::var_os(name), cfg!(target_os = "macos"));
    if tools.is_empty() {
        return;
    }
    let text = text.to_owned();
    let _ = std::thread::Builder::new()
        .name("clipboard".to_owned())
        .spawn(move || {
            for (program, args) in tools {
                let Ok(mut child) = Command::new(program)
                    .args(args)
                    .stdin(Stdio::piped())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                else {
                    continue;
                };
                if let Some(mut stdin) = child.stdin.take() {
                    let _ = stdin.write_all(text.as_bytes());
                }
                // wl-copy and xclip stay behind to serve the selection; the
                // one started here ends once that one has forked.
                let _ = child.wait();
                return;
            }
        });
}

/// What the status bar says once a selection is copied.
pub fn copied_note(text: &str) -> String {
    match text.chars().count() {
        1 => "copied 1 character".to_owned(),
        count => format!("copied {count} characters"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(set: &[(&str, &str)]) -> impl Fn(&str) -> Option<OsString> {
        let set: Vec<(String, String)> = set
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect();
        move |name| {
            set.iter()
                .find(|(key, _)| key == name)
                .map(|(_, value)| OsString::from(value))
        }
    }

    fn names(tools: &[(&str, &[&str])]) -> Vec<String> {
        tools
            .iter()
            .map(|(program, args)| {
                std::iter::once(*program)
                    .chain(args.iter().copied())
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .collect()
    }

    #[test]
    fn a_local_client_copies_with_the_platforms_tool() {
        assert_eq!(names(&tools(env(&[]), true)), ["pbcopy"]);
        assert_eq!(
            names(&tools(env(&[("WAYLAND_DISPLAY", "wayland-0")]), false)),
            ["wl-copy"]
        );
        assert_eq!(
            names(&tools(env(&[("DISPLAY", ":0")]), false)),
            ["xclip -selection clipboard", "xsel --clipboard --input"]
        );
        assert_eq!(
            names(&tools(
                env(&[("WAYLAND_DISPLAY", "wayland-0"), ("DISPLAY", ":0")]),
                false
            )),
            [
                "wl-copy",
                "xclip -selection clipboard",
                "xsel --clipboard --input"
            ]
        );
    }

    #[test]
    fn no_tool_over_ssh_or_without_a_display() {
        assert!(tools(env(&[]), false).is_empty());
        assert!(tools(env(&[("DISPLAY", "")]), false).is_empty());
        assert!(
            tools(
                env(&[("SSH_CONNECTION", "1 2 3 4"), ("DISPLAY", ":0")]),
                false
            )
            .is_empty()
        );
        assert!(tools(env(&[("SSH_TTY", "/dev/pts/3")]), true).is_empty());
    }

    #[test]
    fn the_note_counts_characters_not_bytes() {
        assert_eq!(copied_note("é"), "copied 1 character");
        assert_eq!(copied_note("日本語"), "copied 3 characters");
    }

    #[test]
    fn osc52_carries_the_text_in_base64() {
        assert_eq!(osc52("hi"), "\x1b]52;c;aGk=\x1b\\");
    }
}
