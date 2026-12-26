//! Text from repositories and panes, made safe to print to a terminal and cut
//! to the room there is.

use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// The terminal cells `text` takes.
pub fn width(text: &str) -> usize {
    text.width()
}

/// `text` in at most `room` cells: a name that does not fit ends with `…`.
pub fn cut(text: &str, room: usize) -> String {
    if width(text) <= room {
        return text.to_owned();
    }
    let kept = keep(text.chars(), room);
    match room {
        0 => String::new(),
        _ => format!("{}…", kept.iter().collect::<String>()),
    }
}

/// `path` in at most `room` cells: a path that does not fit starts with `…`,
/// so its last part stays.
pub fn cut_path(path: &str, room: usize) -> String {
    if width(path) <= room {
        return path.to_owned();
    }
    let kept = keep(path.chars().rev(), room);
    match room {
        0 => String::new(),
        _ => format!("…{}", kept.iter().rev().collect::<String>()),
    }
}

/// The first characters that fit in `room` beside a `…`.
fn keep(chars: impl Iterator<Item = char>, room: usize) -> Vec<char> {
    let mut used = 1;
    chars
        .take_while(|ch| {
            used += ch.width().unwrap_or(0);
            used <= room
        })
        .collect()
}

/// `text` with every control character written as an escape, such as
/// `\u{1b}`, so a file name or a commit subject cannot move the cursor,
/// erase a line or set the clipboard of the terminal that prints it.
pub fn visible(text: &str) -> String {
    text.chars()
        .map(|ch| {
            if ch.is_control() {
                ch.escape_unicode().to_string()
            } else {
                ch.to_string()
            }
        })
        .collect()
}

/// `text` as `visible` writes it, but with its line breaks and tabs kept:
/// for whole blocks of output.
pub fn printable(text: &str) -> String {
    text.split('\n')
        .map(|line| line.split('\t').map(visible).collect::<Vec<_>>().join("\t"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Whether a character shows nothing itself but can change how the text
/// around it reads, or carry text that nobody sees.
pub fn unseen(ch: char) -> bool {
    matches!(ch,
        '\u{061c}' | '\u{200b}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}'
        | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{e0000}'..='\u{e007f}'
        | '\u{e0100}'..='\u{e01ef}')
}

/// `text` as `printable` writes it, with the characters nobody sees as
/// escapes too: for text of strangers that the user reads before an agent
/// gets it.
pub fn honest(text: &str) -> String {
    printable(text)
        .chars()
        .map(|ch| {
            if unseen(ch) {
                ch.escape_unicode().to_string()
            } else {
                ch.to_string()
            }
        })
        .collect()
}

/// `text` in rows of at most `room` cells, broken at blanks where there are
/// any. Only blanks at a row's end are left out.
pub fn wrap(text: &str, room: usize) -> Vec<String> {
    let mut rows = Vec::new();
    for line in text.lines() {
        let mut row = String::new();
        let mut used = 0;
        for word in line.split_inclusive(' ') {
            if used > 0 && used + width(word.trim_end()) > room {
                rows.push(std::mem::take(&mut row));
                used = 0;
            }
            for ch in word.chars() {
                let ch = if ch == '\t' { ' ' } else { ch };
                let cells = width(ch.encode_utf8(&mut [0; 4]));
                // A blank past the last cell shows nothing.
                if used + cells > room && ch == ' ' {
                    continue;
                }
                if used + cells > room {
                    rows.push(std::mem::take(&mut row));
                    used = 0;
                }
                row.push(ch);
                used += cells;
            }
        }
        rows.push(row);
    }
    rows
}

/// Whether `text` holds a control character other than a line break or a
/// tab. A repository command with one could show the user one thing and
/// run another, so twyx refuses it.
pub fn hides(text: &str) -> bool {
    text.chars()
        .any(|ch| ch.is_control() && !matches!(ch, '\n' | '\t'))
}

/// Whether a link from pane output may reach a client (Invariant 14): only
/// `http`, `https` and `file` targets.
pub fn link_allowed(uri: &str) -> bool {
    let scheme = uri
        .split_once(':')
        .map(|(scheme, _)| scheme.to_ascii_lowercase());
    matches!(scheme.as_deref(), Some("http" | "https" | "file"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cut_name_keeps_its_start_and_a_cut_path_its_end() {
        assert_eq!(cut("session", 7), "session");
        assert_eq!(cut("session", 5), "sess…");
        assert_eq!(cut("日本語", 5), "日本…");
        assert_eq!(cut("日本語", 4), "日…");
        assert_eq!(cut_path("src/daemon/names.rs", 9), "…names.rs");
        assert_eq!(cut_path("src/names.rs", 0), "");
    }

    #[test]
    fn control_characters_print_as_escapes() {
        assert_eq!(visible("a\x1b[2K\rb\u{9b}"), "a\\u{1b}[2K\\u{d}b\\u{9b}");
        assert_eq!(visible("plain ünïcode"), "plain ünïcode");
        assert!(link_allowed("HTTPS://example.com") && link_allowed("file:///tmp/a"));
        assert!(!link_allowed("vscode://open") && !link_allowed("x-apple.systempreferences:a"));
        assert!(!link_allowed("no scheme"));
        assert_eq!(printable("a\tb\nc\x07"), "a\tb\nc\\u{7}");
    }
}
