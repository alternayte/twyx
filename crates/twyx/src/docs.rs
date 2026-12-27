//! Keeps the docs site true to the code: the CLI reference is written from
//! clap, and each command and each TOML sample in the pages must read.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use clap::{ArgAction, CommandFactory, Parser};
use twyx_core::agent::AgentKinds;
use twyx_core::{config, recipe, setup};

use crate::cli::Cli;

fn pages_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../site/src/content/docs")
}

/// Every page, as its path under the docs and its text.
fn pages() -> Vec<(String, String)> {
    let root = pages_dir();
    let mut found = Vec::new();
    let mut open = vec![root.clone()];
    while let Some(dir) = open.pop() {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                open.push(path);
            } else {
                let name = path.strip_prefix(&root).unwrap().display().to_string();
                found.push((name, std::fs::read_to_string(&path).unwrap()));
            }
        }
    }
    found.sort();
    found
}

/// The fenced code blocks of one language, without the indent of a list.
fn blocks(text: &str, language: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut lines = text.lines();
    while let Some(line) = lines.next() {
        let indent = line.len() - line.trim_start().len();
        let Some(tag) = line.trim_start().strip_prefix("```") else {
            continue;
        };
        let body: Vec<&str> = lines
            .by_ref()
            .take_while(|line| line.trim() != "```")
            .map(|line| line.get(indent..).unwrap_or(""))
            .collect();
        if tag == language {
            found.push(body.join("\n") + "\n");
        }
    }
    found
}

/// Text for a table cell, on one line.
fn cell(text: &str) -> String {
    text.replace('|', "\\|").replace('\n', " ")
}

/// Help text with each `--option` as code, so that the page does not turn
/// its two dashes into one long dash.
fn options_as_code(text: &str) -> String {
    let mut code = false;
    text.split(' ')
        .map(|word| {
            let quoted = code || word.starts_with('`');
            if word.matches('`').count() % 2 == 1 {
                code = !code;
            }
            let end = word
                .rfind(|ch: char| ch.is_ascii_alphanumeric())
                .map_or(0, |at| at + 1);
            if quoted || !word.starts_with("--") || end == 0 {
                return word.to_owned();
            }
            format!("`{}`{}", &word[..end], &word[end..])
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn describe(command: &clap::Command, path: &str, out: &mut String) {
    let level = if path.matches(' ').count() < 2 {
        "##"
    } else {
        "###"
    };
    out.push_str(&format!("{level} {path}\n\n"));
    let about = command.get_about().map(ToString::to_string);
    out.push_str(&format!(
        "{}.\n\n",
        options_as_code(&about.unwrap_or_default())
    ));
    let commands: Vec<&clap::Command> = command
        .get_subcommands()
        .filter(|sub| !sub.is_hide_set() && sub.get_name() != "help")
        .collect();
    if commands.is_empty() {
        let usage = command.clone().render_usage().to_string();
        let usage = usage.trim_start_matches("Usage: ");
        out.push_str(&format!("```sh\n{usage}\n```\n\n"));
    }
    let arguments: Vec<&clap::Arg> = command
        .get_arguments()
        .filter(|arg| !arg.is_hide_set() && arg.get_id() != "help" && arg.get_id() != "version")
        .collect();
    if arguments.len() == 1 && arguments[0].get_id() == "json" {
        out.push_str("`--json` prints the result as JSON.\n\n");
    } else if !arguments.is_empty() {
        out.push_str("| Argument | Meaning |\n|---|---|\n");
        for arg in arguments {
            let value = arg
                .get_value_names()
                .map(|names| format!("<{}>", names.join(" ")))
                .unwrap_or_default();
            let takes_value = matches!(arg.get_action(), ArgAction::Set | ArgAction::Append);
            let mut name = match (arg.get_short(), arg.get_long()) {
                (Some(short), Some(long)) => format!("-{short}, --{long}"),
                (None, Some(long)) => format!("--{long}"),
                _ => value.clone(),
            };
            if takes_value && !arg.is_positional() {
                name = format!("{name} {value}");
            }
            let mut meaning = match arg.get_help().map(ToString::to_string) {
                Some(help) => format!("{}.", options_as_code(&help)),
                None if arg.get_id() == "json" => "Print the result as JSON.".to_owned(),
                None => String::new(),
            };
            let values: Vec<String> = arg
                .get_possible_values()
                .iter()
                .filter(|_| takes_value)
                .map(|value| format!("`{}`", value.get_name()))
                .collect();
            if !values.is_empty() {
                meaning.push_str(&format!(" One of {}.", values.join(", ")));
            }
            let default = arg.get_default_values();
            if takes_value && !default.is_empty() && !default[0].is_empty() {
                meaning.push_str(&format!(" Default: `{}`.", default[0].to_string_lossy()));
            }
            out.push_str(&format!(
                "| `{}` | {} |\n",
                cell(&name),
                cell(meaning.trim())
            ));
        }
        out.push('\n');
    }
    for sub in commands {
        describe(sub, &format!("{path} {}", sub.get_name()), out);
    }
}

/// The page of the CLI reference, from the same definitions as `--help`.
fn cli_reference() -> String {
    let mut out = String::from(
        "---\ntitle: \"Command line\"\ndescription: \"Each twyx command with its arguments and \
         options, from the program itself.\"\nsidebar:\n  order: 1\nfilter: \"worktree, --json, wait\"\n---\n\n\
         This page comes from the definitions behind `twyx --help`. A test compares the two.\n\n\
         - `twyx` with no command attaches this terminal. In a Git repository it shows its \
         workspace, elsewhere the one you used last.\n\
         - Each command that needs the daemon starts it when none runs.\n\
         - `-h` and `--help` work on each command.\n\
         - A command exits with `0` when it worked, with `1` when it failed, and with `2` for a \
         wrong option. The reason is on the standard error output.\n\
         - `--json` prints the result of the API method behind the command. [The JSON API]\
         (/automate/api/#methods) lists the fields of each one.\n\
         - `twyx --version` prints the version.\n\
         - `twyx --nested` attaches even in a twyx pane.\n\n",
    );
    let mut command = Cli::command();
    command.build();
    for sub in command.get_subcommands() {
        if !sub.is_hide_set() && sub.get_name() != "help" {
            describe(sub, &format!("twyx {}", sub.get_name()), &mut out);
        }
    }
    out.truncate(out.trim_end().len());
    out.push('\n');
    out
}

/// `TWYX_WRITE_DOCS=1 cargo test -p twyx docs` writes the page again.
#[test]
fn the_cli_reference_is_what_clap_says() {
    let file = pages_dir().join("reference/cli.md");
    let page = cli_reference();
    if std::env::var_os("TWYX_WRITE_DOCS").is_some() {
        std::fs::write(&file, &page).unwrap();
    }
    assert!(
        std::fs::read_to_string(&file).unwrap_or_default() == page,
        "the CLI reference is out of date; run `just docs-cli`"
    );
}

/// The words of a shell line, with quotes taken off. Enough for the samples
/// in the docs, which use no expansion inside a word that clap reads.
fn words(line: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut started = false;
    let mut quote = None;
    for ch in line.chars() {
        match quote {
            Some(open) if ch == open => quote = None,
            Some(_) => word.push(ch),
            None if ch == '\'' || ch == '"' => {
                quote = Some(ch);
                started = true;
            }
            None if ch.is_whitespace() => {
                if started {
                    words.push(std::mem::take(&mut word));
                }
                started = false;
            }
            None if ch == '#' && !started => break,
            None if matches!(ch, '|' | ';' | '&' | ')') => break,
            None => {
                word.push(ch);
                started = true;
            }
        }
    }
    if started {
        words.push(word);
    }
    words
}

#[test]
fn every_command_in_the_docs_reads() {
    let mut checked = BTreeSet::new();
    for (page, text) in pages() {
        // Its usage lines have placeholders.
        if page == "reference/cli.md" {
            continue;
        }
        for block in blocks(&text, "sh") {
            for line in block.replace("\\\n", " ").lines() {
                let line = line.trim();
                let line = line.split("$(").last().unwrap_or(line);
                let Some(line) = line
                    .strip_prefix("twyx ")
                    .or_else(|| line.split_once("&& twyx ").map(|(_, rest)| rest))
                else {
                    continue;
                };
                let line = line.replace(['<', '>'], "").replace("\"$pane\"", "12");
                let words = words(&line);
                let read = Cli::try_parse_from(
                    std::iter::once("twyx".to_owned()).chain(words.iter().cloned()),
                );
                if let Err(error) = read {
                    assert!(
                        matches!(
                            error.kind(),
                            clap::error::ErrorKind::DisplayVersion
                                | clap::error::ErrorKind::DisplayHelp
                        ),
                        "{page}: twyx {line}\n{error}"
                    );
                }
                checked.insert(line);
            }
        }
    }
    assert!(checked.len() > 50, "only {} commands found", checked.len());
}

#[test]
fn every_toml_sample_in_the_docs_reads() {
    let scratch = std::env::temp_dir().join(format!("twyx-docs-{}", std::process::id()));
    let agents = scratch.join("agents");
    std::fs::create_dir_all(&agents).unwrap();
    let mut checked = 0;
    for (page, text) in pages() {
        for sample in blocks(&text, "toml") {
            let file = PathBuf::from(&page);
            let read = if sample.contains("processes =") {
                std::fs::write(agents.join("sample.toml"), &sample).unwrap();
                AgentKinds::load(&agents).map(|_| ())
            } else if sample.contains("[panes.") {
                recipe::parse(&file, &sample).map(|_| ())
            } else if sample.starts_with("shared =") || sample.starts_with("setup =") {
                setup::parse(&file, &sample).map(|_| ())
            } else {
                config::parse(&file, &sample).map(|config| {
                    assert_eq!(config.warnings, [], "{page}:\n{sample}");
                })
            };
            if let Err(error) = read {
                panic!("{page}: {error}\n{sample}");
            }
            checked += 1;
        }
    }
    std::fs::remove_dir_all(&scratch).unwrap();
    assert!(checked > 30, "only {checked} samples found");
}

/// The names in backquotes that serde lists in "unknown field `zz`,
/// expected one of `a`, `b`".
fn expected_fields(sample: &str) -> Vec<String> {
    let error = config::parse(Path::new("config.toml"), sample).unwrap_err();
    let (_, expected) = error.reason.split_once(", expected ").unwrap();
    expected
        .split('`')
        .skip(1)
        .step_by(2)
        .map(str::to_owned)
        .collect()
}

#[test]
fn the_config_page_has_every_key_and_its_default() {
    let page = std::fs::read_to_string(pages_dir().join("reference/config.md")).unwrap();
    let tables = expected_fields("zz = 1");
    assert!(tables.len() > 10, "{tables:?}");
    for table in tables {
        let header = match table.as_str() {
            "check" | "machine" => format!("[[{table}]]"),
            _ => format!("[{table}]"),
        };
        let section = page
            .split("\n## ")
            .find(|section| section.starts_with(&format!("`{header}`\n")))
            .unwrap_or_else(|| panic!("no section for {header}"));
        let rows: Vec<Vec<&str>> = section
            .lines()
            .skip_while(|line| !line.starts_with("| Key | Type | Default |"))
            .skip(2)
            .take_while(|line| line.starts_with('|'))
            .map(|line| line.split('|').map(str::trim).collect())
            .collect();
        let mut documented: Vec<String> = rows
            .iter()
            .map(|row| row[1].trim_matches('`').to_owned())
            .collect();
        let mut known = expected_fields(&format!("{header}\nzz = 1"));
        documented.sort();
        known.sort();
        assert_eq!(documented, known, "{header}");
        for row in rows {
            let (key, default) = (row[1].trim_matches('`'), row[3]);
            let Some(value) = default
                .strip_prefix('`')
                .and_then(|value| value.strip_suffix('`'))
                .filter(|_| !header.starts_with("[["))
            else {
                continue;
            };
            let set = config::parse(
                Path::new("config.toml"),
                &format!("{header}\n{key} = {value}"),
            )
            .unwrap();
            let mut unset = config::Config::default();
            if key == "location" {
                unset.worktree_location = Some(config::WORKTREE_LOCATION.to_owned());
            }
            assert_eq!(set, unset, "the default of {header} {key}");
        }
    }
}
