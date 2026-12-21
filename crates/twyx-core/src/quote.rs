//! Paths written as words of a shell command line.

use std::os::unix::ffi::OsStrExt;
use std::path::Path;

/// `paths` as the user would type them after a command: each one quoted for
/// a shell where it needs it, with a space after each, so the next word can
/// follow.
pub fn words<P: AsRef<Path>>(paths: impl IntoIterator<Item = P>) -> String {
    let mut line = String::new();
    for path in paths {
        line.push_str(&word(path.as_ref()));
        line.push(' ');
    }
    line
}

/// One path as one shell word. Plain characters stay bare, and any others
/// put the path in single quotes. A name with a control character or bytes
/// that are not UTF-8 takes `$'…'`, which bash, zsh and ksh read: a line
/// break as such would end the command line in the middle of the name, and
/// a paste carries neither control characters nor bytes outside UTF-8.
fn word(path: &Path) -> String {
    let bytes = path.as_os_str().as_bytes();
    match std::str::from_utf8(bytes) {
        Ok(text) if text.chars().any(char::is_control) => escaped(bytes),
        Ok(text) if !text.is_empty() && text.bytes().all(plain) => text.to_owned(),
        Ok(text) => format!("'{}'", text.replace('\'', r"'\''")),
        Err(_) => escaped(bytes),
    }
}

/// Whether no shell gives the character a meaning, wherever in a path it is.
fn plain(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || b"/._-+:,@%".contains(&byte)
}

/// `$'…'`, with every byte outside printable ASCII as three octal digits.
fn escaped(bytes: &[u8]) -> String {
    let mut word = String::from("$'");
    for &byte in bytes {
        match byte {
            b'\n' => word.push_str(r"\n"),
            b'\t' => word.push_str(r"\t"),
            b'\'' | b'\\' => {
                word.push('\\');
                word.push(char::from(byte));
            }
            b' '..=b'~' => word.push(char::from(byte)),
            _ => word.push_str(&format!("\\{byte:03o}")),
        }
    }
    word.push('\'');
    word
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;
    use std::process::Command;

    use super::*;

    #[test]
    fn a_plain_path_stays_bare_and_each_ends_in_a_space() {
        assert_eq!(words(["/tmp/a.png"]), "/tmp/a.png ");
        assert_eq!(
            words(["/tmp/a_b-c+1.txt", "/tmp/my file", "/x"]),
            "/tmp/a_b-c+1.txt '/tmp/my file' /x "
        );
        assert_eq!(words(Vec::<&str>::new()), "");
    }

    #[test]
    fn a_path_the_shell_would_read_is_quoted() {
        assert_eq!(words(["/tmp/it's"]), r"'/tmp/it'\''s' ");
        assert_eq!(words([r#"/tmp/"a" $b `c`"#]), r#"'/tmp/"a" $b `c`' "#);
        assert_eq!(words(["/tmp/~a*"]), "'/tmp/~a*' ");
        assert_eq!(words(["/tmp/é"]), "'/tmp/é' ");
    }

    #[test]
    fn a_name_with_a_line_break_or_other_bytes_stays_on_one_line() {
        assert_eq!(words(["/tmp/a\nrm -rf b"]), r"$'/tmp/a\nrm -rf b' ");
        assert_eq!(words(["/tmp/a\x1b'\\é\t"]), r"$'/tmp/a\033\'\\\303\251\t' ");
        assert_eq!(
            words([Path::new(OsStr::from_bytes(b"/tmp/\xff1"))]),
            r"$'/tmp/\3771' "
        );
    }

    #[test]
    fn a_shell_reads_the_paths_back() {
        // Where there is no bash, the cases above say enough.
        let paths: [&[u8]; 6] = [
            b"/a b",
            b"/it's",
            b"/x\ny'\\",
            b"/$HOME`id`!*",
            b"/\xff\x017",
            "/é\u{85}".as_bytes(),
        ];
        let line = words(paths.map(|path| Path::new(OsStr::from_bytes(path))));
        let script = format!("printf '%s\\0' {line}");
        let Ok(output) = Command::new("bash").args(["-c", &script]).output() else {
            return;
        };
        let read: Vec<&[u8]> = output
            .stdout
            .split(|byte| *byte == 0)
            .filter(|path| !path.is_empty())
            .collect();
        assert_eq!(read, paths);
    }
}
