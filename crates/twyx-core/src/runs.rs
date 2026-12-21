//! Programs a key runs in a new pane: `"g" = { run = "lazygit", place =
//! "float" }` in a `[keys.<mode>]` table.
//!
//! A string command is split into words as a shell splits them, with its
//! quotes and backslashes, but no shell runs it: no variables, `~`, globs,
//! pipes or `;`. An array is the argv as it is.

use std::fmt;

/// Where the new pane goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunPlace {
    /// A floating pane over the tab.
    Float,
    /// A split to the right of the focused pane.
    Right,
    /// A split below the focused pane.
    Down,
    /// A new tab.
    Tab,
}

impl RunPlace {
    const NAMES: [(RunPlace, &'static str); 4] = [
        (RunPlace::Float, "float"),
        (RunPlace::Right, "right"),
        (RunPlace::Down, "down"),
        (RunPlace::Tab, "tab"),
    ];
}

/// Where the new pane starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunDir {
    /// The directory the focused pane is in now.
    Pane,
    /// The workspace's directory.
    Workspace,
}

/// A program a key runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Run {
    pub argv: Vec<String>,
    pub place: RunPlace,
    pub dir: RunDir,
}

impl Run {
    /// The word the hint bar shows: the program's name.
    pub fn hint(&self) -> String {
        let program = self.argv.first().map_or("", String::as_str);
        program.rsplit('/').next().unwrap_or(program).to_owned()
    }

    /// Reads a binding's table: `run`, and `place` and `cwd` if given.
    pub fn from_toml(table: &toml::Table) -> Result<Self, String> {
        if let Some(key) = table
            .keys()
            .find(|key| !matches!(key.as_str(), "run" | "place" | "cwd"))
        {
            return Err(format!("{key:?} is not run, place or cwd"));
        }
        let argv = match table.get("run") {
            None => return Err("a table binding needs run".to_owned()),
            Some(toml::Value::String(line)) => split(line)?,
            Some(toml::Value::Array(words)) => words
                .iter()
                .map(|word| match word {
                    toml::Value::String(word) => Ok(word.clone()),
                    other => Err(format!("run holds {other}, which is not a string")),
                })
                .collect::<Result<_, _>>()?,
            Some(other) => return Err(format!("run = {other} is not a string or an array")),
        };
        if argv.first().is_none_or(String::is_empty) {
            return Err("run names no program".to_owned());
        }
        if argv.iter().any(|word| word.contains('\0')) {
            return Err("run holds a NUL".to_owned());
        }
        let text = |name: &str| match table.get(name) {
            None => Ok(None),
            Some(toml::Value::String(text)) => Ok(Some(text.as_str())),
            Some(other) => Err(format!("{name} = {other} is not a string")),
        };
        let place = match text("place")? {
            None => RunPlace::Float,
            Some(name) => RunPlace::NAMES
                .iter()
                .find(|(_, named)| *named == name)
                .map(|(place, _)| *place)
                .ok_or_else(|| format!("place {name:?} is not float, right, down or tab"))?,
        };
        let dir = match text("cwd")? {
            None | Some("pane") => RunDir::Pane,
            Some("workspace") => RunDir::Workspace,
            Some(other) => return Err(format!("cwd {other:?} is not pane or workspace")),
        };
        Ok(Self { argv, place, dir })
    }
}

impl fmt::Display for Run {
    /// The command as the key sheet shows it.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (at, word) in self.argv.iter().enumerate() {
            if at > 0 {
                f.write_str(" ")?;
            }
            let plain = !word.is_empty()
                && word
                    .chars()
                    .all(|ch| ch.is_alphanumeric() || "-_./=:,+@%".contains(ch));
            if plain {
                f.write_str(word)?;
            } else {
                write!(f, "'{}'", word.replace('\'', r"'\''"))?;
            }
        }
        Ok(())
    }
}

/// Splits a command line into words as a POSIX shell does, without
/// expanding anything: blanks separate words, `'…'` keeps everything
/// literally, `"…"` keeps everything but `\"`, `\\`, `\$` and `` \` ``, and
/// a backslash outside quotes keeps the next character.
pub fn split(line: &str) -> Result<Vec<String>, String> {
    let mut words = Vec::new();
    let mut word: Option<String> = None;
    let mut chars = line.chars();
    while let Some(ch) = chars.next() {
        match ch {
            ' ' | '\t' | '\n' => words.extend(word.take()),
            '\'' => {
                let word = word.get_or_insert_with(String::new);
                loop {
                    match chars.next() {
                        Some('\'') => break,
                        Some(ch) => word.push(ch),
                        None => return Err("a ' is not closed".to_owned()),
                    }
                }
            }
            '"' => {
                let word = word.get_or_insert_with(String::new);
                loop {
                    match chars.next() {
                        Some('"') => break,
                        Some('\\') => match chars.next() {
                            Some(ch @ ('"' | '\\' | '$' | '`')) => word.push(ch),
                            Some(ch) => {
                                word.push('\\');
                                word.push(ch);
                            }
                            None => return Err("a \" is not closed".to_owned()),
                        },
                        Some(ch) => word.push(ch),
                        None => return Err("a \" is not closed".to_owned()),
                    }
                }
            }
            '\\' => match chars.next() {
                Some(ch) => word.get_or_insert_with(String::new).push(ch),
                None => return Err("the command ends in a \\".to_owned()),
            },
            ch => word.get_or_insert_with(String::new).push(ch),
        }
    }
    words.extend(word);
    Ok(words)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(text: &str) -> toml::Table {
        text.parse().expect("a table")
    }

    #[test]
    fn a_line_splits_into_words_as_a_shell_splits_it() {
        assert_eq!(
            split(r#"git log --format='%h %s' "a b" c\ d "x\"y" '' e"#),
            Ok(vec![
                "git".to_owned(),
                "log".to_owned(),
                "--format=%h %s".to_owned(),
                "a b".to_owned(),
                "c d".to_owned(),
                "x\"y".to_owned(),
                String::new(),
                "e".to_owned(),
            ])
        );
        // Nothing expands: no shell runs it.
        assert_eq!(
            split("echo $HOME ~ *"),
            Ok(vec![
                "echo".to_owned(),
                "$HOME".to_owned(),
                "~".to_owned(),
                "*".to_owned()
            ])
        );
        assert_eq!(split("  "), Ok(Vec::new()));
        assert!(split("echo 'open").is_err());
        assert!(split("echo \"open").is_err());
        assert!(split("echo \\").is_err());
    }

    #[test]
    fn a_binding_table_reads_its_program_place_and_directory() {
        let run = Run::from_toml(&table("run = \"lazygit\"")).expect("a run");
        assert_eq!(
            run,
            Run {
                argv: vec!["lazygit".to_owned()],
                place: RunPlace::Float,
                dir: RunDir::Pane,
            }
        );
        let run = Run::from_toml(&table(
            "run = [\"htop\", \"-d\", \"10\"]\nplace = \"tab\"\ncwd = \"workspace\"",
        ))
        .expect("a run");
        assert_eq!(run.argv, ["htop", "-d", "10"]);
        assert_eq!(run.place, RunPlace::Tab);
        assert_eq!(run.dir, RunDir::Workspace);
        assert_eq!(run.hint(), "htop");
        assert_eq!(run.to_string(), "htop -d 10");
        assert_eq!(
            Run::from_toml(&table("run = [\"sh\", \"-c\", \"make test\"]"))
                .expect("a run")
                .to_string(),
            "sh -c 'make test'"
        );
        for (text, reason) in [
            ("place = \"float\"", "needs run"),
            ("run = \"\"", "names no program"),
            ("run = []", "names no program"),
            ("run = 3", "not a string or an array"),
            ("run = [\"a\", 1]", "not a string"),
            ("run = \"x\"\nplace = \"left\"", "is not float"),
            ("run = \"x\"\ncwd = \"home\"", "is not pane or workspace"),
            ("run = \"x\"\nclose = true", "is not run, place or cwd"),
            ("run = \"echo 'x\"", "not closed"),
        ] {
            let error = Run::from_toml(&table(text)).expect_err(text);
            assert!(error.contains(reason), "{text}: {error}");
        }
    }
}
