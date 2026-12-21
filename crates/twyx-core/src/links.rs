//! Plain URLs and file paths in a pane's text, for a modifier-click to
//! open: a URL in a browser, a path in the editor at its line.
//!
//! [`find`] reads one line of text, a soft-wrapped line whole, and the
//! character the pointer is on. It takes the run of characters around it
//! up to a blank, a quote, a backtick, `<`, `>`, `|`, a brace or box
//! drawing, then finds in that run a URL that holds the character, else a
//! path. Punctuation that ends a sentence or wraps the text, such as
//! `.,;:!?` and brackets that do not pair up, stays out; brackets that pair
//! up inside a URL or a path stay in.

/// What a click found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// A URL as written; one that starts with `www.` gets `https://`.
    Url(String),
    /// A path as written, relative, `./`, `../`, absolute or `~/`, and the
    /// line and column written after it.
    Path {
        path: String,
        line: Option<u32>,
        col: Option<u32>,
    },
}

impl Target {
    /// Whether twyx opens the URL itself: `http`, `https` and `file`
    /// only, as for links programs print (Invariant 14). Others, such as
    /// `ssh://`, are copied instead.
    pub fn opens(&self) -> bool {
        match self {
            Target::Url(url) => crate::text::link_allowed(url),
            Target::Path { .. } => false,
        }
    }
}

/// The URL schemes a plain URL starts with, besides `www.`.
const SCHEMES: &[&str] = &["https://", "http://", "file://", "ssh://", "git://"];

/// Punctuation that ends a sentence rather than a URL or a path.
const TRAILING: &str = ".,;:!?'\"*";

/// Characters that a URL or a path never runs across.
fn breaks(ch: char) -> bool {
    ch.is_whitespace()
        || ch.is_control()
        || matches!(ch, '"' | '\'' | '`' | '<' | '>' | '|' | '{' | '}')
        // Box drawing and block elements, as on a frame or a table.
        || ('\u{2500}'..='\u{259f}').contains(&ch)
}

/// The URL or path that holds the character at `at`, counted in chars, of
/// `text`.
pub fn find(text: &str, at: usize) -> Option<Target> {
    let chars: Vec<char> = text.chars().collect();
    if at >= chars.len() || breaks(chars[at]) {
        return None;
    }
    let mut start = at;
    while start > 0 && !breaks(chars[start - 1]) {
        start -= 1;
    }
    let mut end = at + 1;
    while end < chars.len() && !breaks(chars[end]) {
        end += 1;
    }
    url(&chars, start, end, at).or_else(|| path(&chars, start, end, at))
}

/// Whether `chars` at `at` start with `prefix`, letters in any case.
fn starts_with(chars: &[char], at: usize, prefix: &str) -> bool {
    let mut count = 0;
    for (want, have) in prefix.chars().zip(&chars[at..]) {
        if !want.eq_ignore_ascii_case(have) {
            return false;
        }
        count += 1;
    }
    count == prefix.chars().count()
}

/// The URL in `chars[start..end]` that holds `at`.
fn url(chars: &[char], start: usize, end: usize, at: usize) -> Option<Target> {
    for from in start..=at {
        // A URL starts the run or follows a mark, not inside a word.
        if from > start && chars[from - 1].is_alphanumeric() {
            continue;
        }
        let Some(prefix) = SCHEMES
            .iter()
            .chain(&["www."])
            .find(|prefix| starts_with(chars, from, prefix))
        else {
            continue;
        };
        let body = from + prefix.chars().count();
        let to = trim_end(chars, from, end);
        if to <= body || at >= to {
            continue;
        }
        let url: String = chars[from..to].iter().collect();
        return Some(Target::Url(if *prefix == "www." {
            format!("https://{url}")
        } else {
            url
        }));
    }
    None
}

/// The pair of a bracket.
fn pair(close: char) -> Option<char> {
    match close {
        ')' => Some('('),
        ']' => Some('['),
        '}' => Some('{'),
        _ => None,
    }
}

/// `end` moved back past the punctuation that ends a sentence and the
/// closing brackets with no opening one in `chars[start..end]`.
fn trim_end(chars: &[char], start: usize, mut end: usize) -> usize {
    while end > start {
        let last = chars[end - 1];
        let unpaired = pair(last).is_some_and(|open| {
            let opens = chars[start..end].iter().filter(|ch| **ch == open).count();
            let closes = chars[start..end].iter().filter(|ch| **ch == last).count();
            closes > opens
        });
        if TRAILING.contains(last) || unpaired {
            end -= 1;
        } else {
            break;
        }
    }
    end
}

/// Where the bracket at `open` closes in `chars[open..end]`.
fn closes_at(chars: &[char], open: usize, end: usize) -> Option<usize> {
    let opener = chars[open];
    let mut depth = 0usize;
    for (index, ch) in chars.iter().enumerate().take(end).skip(open) {
        if *ch == opener {
            depth += 1;
        } else if pair(*ch) == Some(opener) {
            depth -= 1;
            if depth == 0 {
                return Some(index);
            }
        }
    }
    None
}

/// The path in `chars[start..end]` that holds `at`.
fn path(chars: &[char], start: usize, end: usize, at: usize) -> Option<Target> {
    let run: String = chars[start..end].iter().collect();
    if run.contains("://") {
        return None;
    }
    // `key=path`, as in `--file=src/main.rs`: the path after the sign.
    let mut start = chars[start..at]
        .iter()
        .rposition(|ch| *ch == '=')
        .map_or(start, |sign| start + sign + 1);
    let mut end = end;
    // Brackets around the path, and punctuation after it.
    loop {
        end = trim_end(chars, start, end);
        if end > start
            && matches!(chars[start], '(' | '[')
            && closes_at(chars, start, end).is_none_or(|close| close + 1 == end)
        {
            if closes_at(chars, start, end).is_some() {
                end -= 1;
            }
            start += 1;
            continue;
        }
        break;
    }
    if !(start..end).contains(&at) {
        return None;
    }
    let written: String = chars[start..end].iter().collect();
    let (path, mut line, col) = split_position(&written);
    // `File "x.py", line 42`, as Python says, or `at x.pl line 42`, as
    // Perl does.
    if line.is_none() {
        line = line_after(&chars[end..]);
    }
    let looks_like_a_path = path.contains('/')
        || path.starts_with('~')
        || line.is_some()
        || path.trim_start_matches('.').contains('.');
    if path.is_empty() || !path.chars().any(char::is_alphabetic) || !looks_like_a_path {
        return None;
    }
    Some(Target::Path {
        path: path.to_owned(),
        line,
        col,
    })
}

/// A path and the position after it: `path:line`, `path:line:col`, and
/// what follows a colon after them, as in grep's `path:line:text`; or
/// `path(line)` and `path(line,col)`, as compilers on Windows write.
fn split_position(written: &str) -> (&str, Option<u32>, Option<u32>) {
    let number = |text: &str| -> Option<u32> {
        (!text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit()))
            .then(|| text.parse().ok())
            .flatten()
    };
    if let Some(inner) = written.strip_suffix(')')
        && let Some(open) = inner.rfind('(')
    {
        let (path, numbers) = (&inner[..open], &inner[open + 1..]);
        let (line, col) = numbers.split_once(',').unwrap_or((numbers, ""));
        if let Some(line) = number(line)
            && (col.is_empty() || number(col).is_some())
            && !path.is_empty()
        {
            return (path, Some(line), number(col));
        }
    }
    let mut from = 0;
    while let Some(colon) = written[from..].find(':').map(|colon| from + colon) {
        let rest = &written[colon + 1..];
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        if digits > 0 && colon > 0 {
            let after = &rest[digits..];
            if after.is_empty() || after.starts_with(':') {
                let line = number(&rest[..digits]);
                let col = after
                    .strip_prefix(':')
                    .map(|after| {
                        let digits = after.bytes().take_while(u8::is_ascii_digit).count();
                        &after[..digits]
                    })
                    .and_then(number);
                return (&written[..colon], line, col);
            }
        }
        from = colon + 1;
    }
    (written, None, None)
}

/// The line in `", line 42` or ` line 42` at the start of `rest`.
fn line_after(rest: &[char]) -> Option<u32> {
    let rest: String = rest.iter().take(32).collect();
    let rest = rest.trim_start_matches(['"', '\'']);
    let rest = rest.strip_prefix(',').unwrap_or(rest);
    let digits = rest.strip_prefix(" line ")?;
    let count = digits.bytes().take_while(u8::is_ascii_digit).count();
    digits[..count].parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a click on the first character of `needle` in `text` finds.
    fn on(text: &str, needle: &str) -> Option<Target> {
        let byte = text.find(needle).expect("the needle is in the text");
        find(text, text[..byte].chars().count())
    }

    fn url(url: &str) -> Option<Target> {
        Some(Target::Url(url.to_owned()))
    }

    fn path(path: &str, line: Option<u32>, col: Option<u32>) -> Option<Target> {
        Some(Target::Path {
            path: path.to_owned(),
            line,
            col,
        })
    }

    #[test]
    fn a_url_ends_before_the_punctuation_that_ends_the_sentence() {
        for text in [
            "see https://example.com/a/b.",
            "see https://example.com/a/b, then",
            "see https://example.com/a/b; then",
            "is it https://example.com/a/b?",
            "\"https://example.com/a/b\"",
            "'https://example.com/a/b'",
            "<https://example.com/a/b>",
            "(https://example.com/a/b)",
            "(see https://example.com/a/b).",
            "[https://example.com/a/b]",
            "**https://example.com/a/b**",
        ] {
            assert_eq!(
                on(text, "example"),
                url("https://example.com/a/b"),
                "{text}"
            );
        }
    }

    #[test]
    fn a_url_keeps_brackets_that_pair_up_and_its_query() {
        assert_eq!(
            on("(https://en.wikipedia.org/wiki/Rust_(language))", "wiki"),
            url("https://en.wikipedia.org/wiki/Rust_(language)")
        );
        assert_eq!(
            on("[docs](https://example.com/a?b=c&d=e#top)", "example"),
            url("https://example.com/a?b=c&d=e#top")
        );
        assert_eq!(on("http://[::1]:8080/x", "::1"), url("http://[::1]:8080/x"));
        // The click anywhere on it, the scheme too.
        let text = "go to https://example.com/x now";
        for at in 6..26 {
            assert_eq!(find(text, at), url("https://example.com/x"), "{at}");
        }
        assert_eq!(find(text, 5), None);
        assert_eq!(find(text, 27), None, "the next word is no URL");
    }

    #[test]
    fn schemes_and_www() {
        assert_eq!(on("file:///tmp/a.txt", "tmp"), url("file:///tmp/a.txt"));
        assert_eq!(
            on("ssh://git@host:22/repo.git", "host"),
            url("ssh://git@host:22/repo.git")
        );
        assert_eq!(on("git://host/r.git", "host"), url("git://host/r.git"));
        assert_eq!(
            on("HTTPS://EXAMPLE.COM", "EXAMPLE"),
            url("HTTPS://EXAMPLE.COM")
        );
        assert_eq!(
            on("visit www.example.com/a.", "www"),
            url("https://www.example.com/a")
        );
        assert_eq!(on("a scheme alone: https://", "https"), None);
        // `www.` inside a word starts no URL.
        assert!(!matches!(on("awww.example", "www"), Some(Target::Url(_))));
        assert!(find("https://example.com", 0).is_some_and(|target| target.opens()));
        assert!(find("file:///tmp/a", 0).is_some_and(|target| target.opens()));
        assert!(find("ssh://host", 0).is_some_and(|target| !target.opens()));
    }

    #[test]
    fn a_url_in_a_long_wrapped_line_is_found_from_any_of_its_rows() {
        // The holder joins a soft-wrapped line, so the text is one line
        // however many rows it took.
        let address = format!("https://example.com/{}", "0".repeat(300));
        let text = format!("$ curl -s {address} | jq .");
        for at in [10, 50, 200, 329] {
            assert_eq!(find(&text, at), url(&address), "{at}");
        }
        assert_eq!(find(&text, 330), None);
    }

    #[test]
    fn paths_with_lines_and_columns() {
        assert_eq!(on("src/x.rs:42", "src"), path("src/x.rs", Some(42), None));
        assert_eq!(
            on("  --> src/x.rs:42:7", "x.rs"),
            path("src/x.rs", Some(42), Some(7))
        );
        assert_eq!(
            on("src/x.rs:42:7: error: nope", "src"),
            path("src/x.rs", Some(42), Some(7))
        );
        // grep -n: the line's text follows another colon.
        assert_eq!(
            on("src/x.rs:3:fn main() {", "src"),
            path("src/x.rs", Some(3), None)
        );
        assert_eq!(
            on("at main.rs:12.", "main"),
            path("main.rs", Some(12), None)
        );
        assert_eq!(
            on("x.cs(42,7): error CS1002", "x.cs"),
            path("x.cs", Some(42), Some(7))
        );
        assert_eq!(on("x.c(42)", "x.c"), path("x.c", Some(42), None));
        // A click on the line number takes the path too.
        assert_eq!(on("src/x.rs:42", "42"), path("src/x.rs", Some(42), None));
    }

    #[test]
    fn relative_absolute_and_home_paths() {
        assert_eq!(on("./a/b", "a"), path("./a/b", None, None));
        assert_eq!(on("../c", "c"), path("../c", None, None));
        assert_eq!(on("/x/y", "x"), path("/x/y", None, None));
        assert_eq!(
            on("~/notes/todo.md", "notes"),
            path("~/notes/todo.md", None, None)
        );
        assert_eq!(on("Cargo.toml", "Cargo"), path("Cargo.toml", None, None));
        assert_eq!(on("dir/", "dir"), path("dir/", None, None));
        assert_eq!(
            on("--manifest-path=crates/a/Cargo.toml", "crates"),
            path("crates/a/Cargo.toml", None, None)
        );
        assert_eq!(
            on("café/menü.txt", "menü"),
            path("café/menü.txt", None, None)
        );
    }

    #[test]
    fn punctuation_and_brackets_around_a_path_stay_out() {
        for text in [
            "error at (src/x.rs:42), see",
            "error at [src/x.rs:42].",
            "'src/x.rs:42'",
            "\"src/x.rs:42\"",
            "`src/x.rs:42`",
            "in src/x.rs:42:",
            "in src/x.rs:42;",
            "│src/x.rs:42│",
        ] {
            assert_eq!(on(text, "src"), path("src/x.rs", Some(42), None), "{text}");
        }
        // Brackets that pair up inside a path are its own.
        assert_eq!(
            on("app/(shop)/page.tsx:3", "page"),
            path("app/(shop)/page.tsx", Some(3), None)
        );
        assert_eq!(
            on("(app/(shop)/page.tsx)", "page"),
            path("app/(shop)/page.tsx", None, None)
        );
        assert_eq!(
            on("(group)/page.tsx", "page"),
            path("(group)/page.tsx", None, None)
        );
    }

    #[test]
    fn python_and_perl_say_the_line_after_the_path() {
        assert_eq!(
            on("  File \"app/main.py\", line 42, in run", "app"),
            path("app/main.py", Some(42), None)
        );
        assert_eq!(
            on("died at script.pl line 7.", "script"),
            path("script.pl", Some(7), None)
        );
    }

    #[test]
    fn words_blanks_and_numbers_are_neither() {
        assert_eq!(on("hello world", "world"), None);
        assert_eq!(on("version 1.2.3", "1.2"), None);
        assert_eq!(on("a / b", "/"), None);
        assert_eq!(find("src/x.rs", 99), None);
        assert_eq!(find("", 0), None);
        assert_eq!(on("one  two", " "), None);
    }
}
