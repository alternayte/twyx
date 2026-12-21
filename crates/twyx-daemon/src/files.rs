//! A workspace's files for the clients: the list, the lines that hold a
//! query, and "Open in Neovim".
//!
//! A worktree's files come from Git. A plain directory's come from a walk
//! that keeps to its ignore files. The default workspace, at `$HOME`, lists
//! none.

use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use twyx_core::layout::Axis;
use twyx_core::pane::PaneId;
use twyx_core::tuning;
use twyx_protocol::client::{FileList, FoundText, Hit, Launch, PaneState, Place};

use crate::daemon::Daemon;
use crate::git;
use crate::worktrees::Done;

const NO_PROJECT: &str = "open a project to list its files";

impl Daemon {
    /// The workspace's directory, and whether it is a Git worktree.
    pub(crate) fn file_root(&self, workspace: u64) -> Option<(PathBuf, bool)> {
        let entry = self.workspaces.get(&workspace)?;
        let worktree = entry
            .worktree
            .and_then(|worktree| self.worktrees.get(&worktree));
        Some(match worktree {
            Some(worktree) => (PathBuf::from(&worktree.path), true),
            None => (PathBuf::from(&entry.directory), false),
        })
    }

    pub(crate) fn files(&mut self, client: u64, workspace: u64) {
        let Some((root, git)) = self.file_root(workspace) else {
            self.refuse(client, format!("no workspace {workspace}"));
            return;
        };
        let home = workspace == self.default_workspace;
        self.job(move || {
            let listed = if home {
                Err(anyhow::anyhow!(NO_PROJECT))
            } else if git {
                git::files::list(&root, tuning::FILES_MAX)
            } else {
                Ok(walk(&root, tuning::FILES_MAX))
            };
            let (paths, truncated, error) = match listed {
                Ok((paths, truncated)) => (paths, truncated, None),
                Err(error) => (Vec::new(), false, Some(format!("{error:#}"))),
            };
            Done::Files {
                client,
                list: FileList {
                    workspace,
                    root: root.to_string_lossy().into_owned(),
                    paths,
                    truncated,
                    error,
                },
            }
        });
    }

    pub(crate) fn find_in_files(&mut self, client: u64, workspace: u64, query: String) {
        let Some((root, git)) = self.file_root(workspace) else {
            self.refuse(client, format!("no workspace {workspace}"));
            return;
        };
        let home = workspace == self.default_workspace;
        self.job(move || {
            let found = if home {
                Err(anyhow::anyhow!(NO_PROJECT))
            } else if query.is_empty() {
                Ok((Vec::new(), false))
            } else if git {
                git::files::grep(&root, &query, tuning::FOUND_MAX, tuning::FOUND_LINE_CHARS)
            } else {
                Ok(find(&root, &query))
            };
            let (hits, truncated, error) = match found {
                Ok((hits, truncated)) => (hits, truncated, None),
                Err(error) => (Vec::new(), false, Some(format!("{error:#}"))),
            };
            Done::Found {
                client,
                found: FoundText {
                    workspace,
                    query,
                    root: root.to_string_lossy().into_owned(),
                    hits,
                    truncated,
                    error,
                },
            }
        });
    }

    /// Opens `path` at `line` in the Neovim of a pane in the client's
    /// workspace and shows that pane; with no Neovim there, starts one in
    /// a new pane beside the focused one.
    pub(crate) fn open_in_editor(&mut self, client: u64, path: String, line: Option<u32>) {
        let workspace = self.client_workspace(client);
        let path = match self.file_root(workspace) {
            Some((root, _)) => root.join(&path),
            None => PathBuf::from(&path),
        };
        if !path.is_file() {
            self.refuse(client, format!("{} is not a file", path.display()));
            return;
        }
        self.edit(client, workspace, path, line);
    }

    /// Opens a file whose path a pane printed, as a modifier-click on it
    /// asks: relative to the directory the pane is in now, else to its
    /// workspace's directory.
    pub(crate) fn open_path_from(
        &mut self,
        client: u64,
        pane: PaneId,
        path: &str,
        line: Option<u32>,
    ) {
        let Some(workspace) = self.panes.get(&pane).map(|entry| entry.workspace) else {
            self.refuse(client, format!("pane {} is gone", pane.raw()));
            return;
        };
        let mut bases = vec![PathBuf::from(self.current_directory(pane))];
        if let Some((root, _)) = self.file_root(workspace)
            && !bases.contains(&root)
        {
            bases.push(root);
        }
        let home = std::env::var_os("HOME").map(PathBuf::from);
        match resolve(path, &bases, home.as_deref()) {
            Some(found) => self.edit(client, workspace, found, line),
            None => self.refuse(client, no_file(path, &bases)),
        }
    }

    /// Opens a file in a Neovim of a workspace, or in a new one.
    fn edit(&mut self, client: u64, workspace: u64, path: PathBuf, line: Option<u32>) {
        let (editors, starting) = self.editors(workspace);
        // The focused pane first, then the rest in pane order.
        let focused = self
            .client_focus(client)
            .and_then(|(tab, leaf)| self.tab(tab)?.layout.leaf(leaf)?.terminal());
        let chosen = editors
            .iter()
            .find(|(pane, _)| Some(*pane) == focused)
            .or_else(|| editors.iter().min_by_key(|(pane, _)| pane.raw()));
        if let Some((pane, address)) = chosen {
            let (pane, address) = (*pane, address.clone());
            match remote_edit(&address, &path, line) {
                Ok(()) => self.show_pane(client, pane),
                Err(error) => self.refuse(client, error),
            }
            return;
        }
        // A Neovim that has not started its server yet takes the file once
        // it has, rather than a second Neovim starting beside it.
        let waiting = starting
            .iter()
            .find(|pane| Some(**pane) == focused)
            .or_else(|| starting.iter().min_by_key(|pane| pane.raw()));
        if let Some(pane) = waiting {
            self.pending_edits.insert(
                *pane,
                PendingEdit {
                    client,
                    path,
                    line,
                    until: Instant::now() + EDITOR_START,
                },
            );
            return;
        }
        let mut argv = vec!["nvim".to_owned()];
        if let Some(line) = line {
            argv.push(format!("+{line}"));
        }
        argv.push(path.to_string_lossy().into_owned());
        let cwd = path
            .parent()
            .map(|dir| dir.to_string_lossy().into_owned())
            .unwrap_or_default();
        self.new_pane(
            client,
            Launch::Command(argv),
            cwd,
            Place::Split(Axis::Row),
            true,
        );
    }

    /// The workspace's Neovims whose server answers, with its address, and
    /// the panes whose Neovim is still starting: a pane started as Neovim
    /// whose holder does not name it in the foreground yet, or a Neovim
    /// whose server is not listening yet.
    fn editors(&self, workspace: u64) -> (Vec<(PaneId, String)>, Vec<PaneId>) {
        let mut ready = Vec::new();
        let mut starting = Vec::new();
        for (pane, entry) in &self.panes {
            if entry.workspace != workspace || entry.state != PaneState::Running {
                continue;
            }
            let argv = match &entry.launch {
                Launch::Command(argv) => argv.as_slice(),
                Launch::Shell | Launch::Unknown => &[],
            };
            match entry.agent.foreground() {
                Some((pid, "nvim")) => match server(pid, argv) {
                    Some(address) => ready.push((*pane, address)),
                    None => starting.push(*pane),
                },
                // A pane started as Neovim is still starting while its
                // foreground is something else: the holder can see the
                // process before it runs Neovim.
                _ if argv.first().is_some_and(|program| is_nvim(program)) => {
                    starting.push(*pane);
                }
                _ => {}
            }
        }
        (ready, starting)
    }

    /// Opens the files that waited for a starting Neovim whose server now
    /// answers; gives up on one that took too long.
    pub(crate) fn retry_edits(&mut self) {
        if self.pending_edits.is_empty() {
            return;
        }
        let pending = std::mem::take(&mut self.pending_edits);
        for (pane, edit) in pending {
            let Some(entry) = self.panes.get(&pane) else {
                continue;
            };
            let (ready, starting) = self.editors(entry.workspace);
            if let Some((_, address)) = ready.iter().find(|(ready, _)| *ready == pane) {
                match remote_edit(address, &edit.path, edit.line) {
                    Ok(()) => self.show_pane(edit.client, pane),
                    Err(error) => self.refuse(edit.client, error),
                }
            } else if starting.contains(&pane) && Instant::now() < edit.until {
                self.pending_edits.insert(pane, edit);
            } else {
                self.refuse(
                    edit.client,
                    format!(
                        "the Neovim in pane {} did not start its server: {} is not open",
                        pane.raw(),
                        edit.path.display()
                    ),
                );
            }
        }
    }
}

/// A file to open in a Neovim that is still starting.
#[derive(Debug)]
pub(crate) struct PendingEdit {
    /// The client that asked, which sees the pane once the file is open.
    client: u64,
    path: PathBuf,
    line: Option<u32>,
    /// When the wait ends.
    until: Instant,
}

/// The file a path a pane printed names: `~/` in the home directory, an
/// absolute path as it is, and a relative one in the first of `bases` that
/// has it. A path from a Git diff, as `a/src/main.rs` or `b/src/main.rs`,
/// is tried without its `a/` or `b/` too.
fn resolve(path: &str, bases: &[PathBuf], home: Option<&Path>) -> Option<PathBuf> {
    let candidates: Vec<PathBuf> = if path == "~" || path.starts_with("~/") {
        let rest = path.trim_start_matches('~').trim_start_matches('/');
        home.map(|home| home.join(rest)).into_iter().collect()
    } else if Path::new(path).is_absolute() {
        vec![PathBuf::from(path)]
    } else {
        let diff = path.strip_prefix("a/").or_else(|| path.strip_prefix("b/"));
        bases
            .iter()
            .flat_map(|base| {
                std::iter::once(base.join(path)).chain(diff.map(|rest| base.join(rest)))
            })
            .collect()
    };
    candidates.into_iter().find(|candidate| candidate.is_file())
}

/// What a click on a path that names no file says.
fn no_file(path: &str, bases: &[PathBuf]) -> String {
    if path.starts_with('~') || Path::new(path).is_absolute() {
        return format!("no file {path}");
    }
    let places: Vec<String> = bases
        .iter()
        .map(|base| base.display().to_string())
        .collect();
    format!("no file {path} in {}", places.join(" or "))
}

/// How long a file waits for a starting Neovim's server.
const EDITOR_START: Duration = Duration::from_secs(10);

/// Whether a command's program is Neovim.
fn is_nvim(program: &str) -> bool {
    Path::new(program)
        .file_name()
        .is_some_and(|name| name == "nvim")
}

/// The server address of the Neovim with this pid: the one `--listen`
/// gave it, else Neovim's default, whose name holds the pid of the server
/// process. Since Neovim 0.10 the terminal UI in the foreground runs the
/// server as its child.
fn server(pid: u32, argv: &[String]) -> Option<String> {
    if let Some(at) = argv.iter().position(|arg| arg == "--listen") {
        return argv.get(at + 1).cloned();
    }
    let mut names = vec![format!("nvim.{pid}.0")];
    if let Ok(output) = std::process::Command::new("pgrep")
        .args(["-P", &pid.to_string()])
        .stdin(std::process::Stdio::null())
        .output()
    {
        names.extend(
            String::from_utf8_lossy(&output.stdout)
                .split_whitespace()
                .map(|child| format!("nvim.{child}.0")),
        );
    }
    let mut places: Vec<PathBuf> = Vec::new();
    if let Some(runtime) = std::env::var_os("XDG_RUNTIME_DIR") {
        places.push(PathBuf::from(runtime));
    }
    // `stdpath("run")` without XDG_RUNTIME_DIR: a random directory under
    // `$TMPDIR/nvim.$USER`.
    let user = std::env::var("USER").unwrap_or_default();
    for temp in [std::env::temp_dir(), PathBuf::from("/tmp")] {
        let base = temp.join(format!("nvim.{user}"));
        places.push(base.clone());
        if let Ok(entries) = std::fs::read_dir(&base) {
            places.extend(entries.flatten().map(|entry| entry.path()));
        }
    }
    places
        .iter()
        .flat_map(|place| names.iter().map(|name| place.join(name)))
        .find(|socket| socket.exists())
        .map(|socket| socket.to_string_lossy().into_owned())
}

/// Asks the Neovim at `address` to edit `path` at `line`.
fn remote_edit(address: &str, path: &Path, line: Option<u32>) -> Result<(), String> {
    // A Vim string in single quotes doubles its quotes.
    let quoted = path.to_string_lossy().replace('\'', "''");
    let jump = line.map(|line| format!("+{line} ")).unwrap_or_default();
    let expr = format!("execute('edit {jump}' .. fnameescape('{quoted}'))");
    let output = std::process::Command::new("nvim")
        .args(["--server", address, "--remote-expr", &expr])
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|error| format!("run nvim --server {address}: {error}"))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(format!(
            "nvim --server {address} --remote-expr failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ))
    }
}

/// The files under `root` that its ignore files do not hide, sorted, at
/// most `limit`; whether there were more.
fn walk(root: &Path, limit: usize) -> (Vec<String>, bool) {
    let mut paths = Vec::new();
    let mut truncated = false;
    for entry in ignore::WalkBuilder::new(root)
        .require_git(false)
        .build()
        .flatten()
    {
        if !entry.file_type().is_some_and(|kind| kind.is_file()) {
            continue;
        }
        let Ok(relative) = entry.path().strip_prefix(root) else {
            continue;
        };
        if paths.len() == limit {
            truncated = true;
            break;
        }
        paths.push(
            relative
                .components()
                .map(|part| part.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/"),
        );
    }
    paths.sort();
    (paths, truncated)
}

/// The lines of the text files under `root` that hold `query`, as
/// `git grep` finds them in a worktree.
fn find(root: &Path, query: &str) -> (Vec<Hit>, bool) {
    let fold = !query.chars().any(char::is_uppercase);
    let needle = if fold {
        query.to_lowercase()
    } else {
        query.to_owned()
    };
    let (paths, _) = walk(root, tuning::FILES_MAX);
    let mut hits = Vec::new();
    for path in paths {
        let Ok(file) = std::fs::File::open(root.join(&path)) else {
            continue;
        };
        let mut text = Vec::new();
        if file
            .take(tuning::FOUND_FILE_BYTES)
            .read_to_end(&mut text)
            .is_err()
            || text.contains(&0)
        {
            continue;
        }
        for (number, line) in BufReader::new(text.as_slice()).lines().enumerate() {
            let Ok(line) = line else {
                break;
            };
            let holds = if fold {
                line.to_lowercase().contains(&needle)
            } else {
                line.contains(&needle)
            };
            if !holds {
                continue;
            }
            if hits.len() == tuning::FOUND_MAX {
                return (hits, true);
            }
            hits.push(Hit {
                path: path.clone(),
                line: u32::try_from(number + 1).unwrap_or(u32::MAX),
                text: line.chars().take(tuning::FOUND_LINE_CHARS).collect(),
            });
        }
    }
    (hits, false)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn a_printed_path_is_found_where_the_pane_is_then_in_the_workspace() {
        let root = std::env::temp_dir().join(format!("twyx-resolve-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let sub = root.join("sub");
        let home = root.join("home");
        for dir in [sub.join("src"), root.join("src"), home.join("notes")] {
            std::fs::create_dir_all(dir).unwrap();
        }
        for file in [
            sub.join("src/x.rs"),
            root.join("src/x.rs"),
            root.join("top.rs"),
            home.join("notes/todo.md"),
        ] {
            std::fs::write(file, "").unwrap();
        }
        let bases = [sub.clone(), root.clone()];
        let found = |path: &str| resolve(path, &bases, Some(&home));
        // Where the pane is comes first.
        assert_eq!(found("src/x.rs"), Some(sub.join("src/x.rs")));
        assert_eq!(found("./src/x.rs"), Some(sub.join("./src/x.rs")));
        // Then the workspace's directory.
        assert_eq!(found("top.rs"), Some(root.join("top.rs")));
        assert_eq!(found("../top.rs"), Some(sub.join("../top.rs")));
        // A Git diff's sides.
        assert_eq!(found("b/top.rs"), Some(root.join("top.rs")));
        assert_eq!(found("a/src/x.rs"), Some(sub.join("src/x.rs")));
        // Home, and absolute paths.
        assert_eq!(found("~/notes/todo.md"), Some(home.join("notes/todo.md")));
        let absolute = root.join("top.rs").display().to_string();
        assert_eq!(found(&absolute), Some(root.join("top.rs")));
        // A directory, or nothing, is no file.
        assert_eq!(found("src"), None);
        assert_eq!(found("missing.rs"), None);
        assert_eq!(
            no_file("missing.rs", &bases),
            format!(
                "no file missing.rs in {} or {}",
                sub.display(),
                root.display()
            )
        );
        assert_eq!(no_file("/nope", &bases), "no file /nope");
        let _ = std::fs::remove_dir_all(&root);
    }
}
