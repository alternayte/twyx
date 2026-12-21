//! Opening a URL from a pane with this machine's own opener: `open` on
//! macOS, `xdg-open` elsewhere. Over SSH the browser the user sees is on
//! another machine, so the client puts the URL on the clipboard instead,
//! and so it does with a URL whose scheme twyx does not open.

use std::ffi::OsString;
use std::process::{Command, Stdio};

use crate::clipboard::over_ssh;

/// What the client does with a URL.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UrlAction {
    /// Hands it to this program.
    Open(&'static str),
    /// Copies it, and says why it did not open it.
    Copy(&'static str),
}

/// The program that opens URLs on this machine.
pub fn program(macos: bool) -> &'static str {
    if macos { "open" } else { "xdg-open" }
}

/// What the client does with `url`, from its environment: only `http`,
/// `https` and `file` URLs open, and only on the machine the user sits at.
pub fn url_action(url: &str, var: impl Fn(&str) -> Option<OsString>, macos: bool) -> UrlAction {
    if !twyx_core::text::link_allowed(url) {
        UrlAction::Copy("twyx opens only http, https and file links")
    } else if over_ssh(var) {
        UrlAction::Copy("this client runs over SSH")
    } else {
        UrlAction::Open(program(macos))
    }
}

/// Starts `program` on `url`, and waits for it on a thread of its own.
/// Returns whether it started.
pub fn spawn(program: &str, url: &str) -> bool {
    match Command::new(program)
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(mut child) => {
            std::thread::spawn(move || child.wait());
            true
        }
        Err(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(set: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Option<OsString> {
        move |name| {
            set.iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| OsString::from(value))
        }
    }

    #[test]
    fn a_local_client_opens_web_and_file_urls_with_the_platforms_opener() {
        assert_eq!(
            url_action("https://example.com", env(&[]), true),
            UrlAction::Open("open")
        );
        assert_eq!(
            url_action("file:///tmp/a.html", env(&[("DISPLAY", ":0")]), false),
            UrlAction::Open("xdg-open")
        );
    }

    #[test]
    fn over_ssh_or_for_another_scheme_the_url_is_copied() {
        for over_ssh in [
            env(&[("SSH_CONNECTION", "1 2 3 4")]),
            env(&[("SSH_TTY", "/dev/pts/1")]),
        ] {
            assert_eq!(
                url_action("https://example.com", over_ssh, false),
                UrlAction::Copy("this client runs over SSH")
            );
        }
        assert_eq!(
            url_action("ssh://git@example.com/repo", env(&[]), false),
            UrlAction::Copy("twyx opens only http, https and file links")
        );
    }
}
