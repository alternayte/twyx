//! What a name the user types stands for: a workspace, a worktree or a
//! project in an overview.

use std::path::Path;

use anyhow::{Result, bail};

use crate::client::{Overview, WorkspaceSummary, WorktreeInfo};
use crate::sidebar::Target;

/// A workspace by id or name.
pub fn workspace(overview: &Overview, target: &str) -> Result<Option<u64>> {
    let found: Vec<&WorkspaceSummary> = overview
        .workspaces
        .iter()
        .filter(|workspace| workspace.workspace.to_string() == target || workspace.name == target)
        .collect();
    match found.as_slice() {
        [] => Ok(None),
        [one] => Ok(Some(one.workspace)),
        _ => bail!("{target} names more than one workspace; use its id"),
    }
}

/// A worktree by id, name, `project/name`, branch or path, in one project
/// or in all of them.
pub fn worktree<'a>(
    overview: &'a Overview,
    project: Option<u64>,
    target: &str,
) -> Result<Option<&'a WorktreeInfo>> {
    let path = std::path::absolute(target)
        .ok()
        .and_then(|path| path.canonicalize().ok());
    let found: Vec<&WorktreeInfo> = overview
        .projects
        .iter()
        .filter(|entry| project.is_none_or(|project| entry.project == project))
        .flat_map(|entry| {
            entry
                .worktrees
                .iter()
                .map(move |worktree| (entry, worktree))
        })
        .filter(|(entry, worktree)| {
            worktree.worktree.to_string() == target
                || worktree.name == target
                || format!("{}/{}", entry.name, worktree.name) == target
                || worktree.branch.as_deref() == Some(target)
                || path.as_deref() == Some(Path::new(&worktree.path))
        })
        .map(|(_, worktree)| worktree)
        .collect();
    match found.as_slice() {
        [] => Ok(None),
        [one] => Ok(Some(one)),
        _ => bail!("{target} names more than one worktree; use --project or its id"),
    }
}

/// The main worktree of the repository project named `name`.
pub fn main_worktree<'a>(overview: &'a Overview, name: &str) -> Option<&'a WorktreeInfo> {
    overview
        .projects
        .iter()
        .find(|project| project.git && project.name == name)?
        .worktrees
        .iter()
        .find(|worktree| worktree.name == "main")
}

/// What `name` stands for on another machine: a workspace, a worktree, a
/// repository's main worktree by project name, or a path there.
pub fn target(overview: &Overview, name: &str) -> Result<Target> {
    if let Some(workspace) = workspace(overview, name)? {
        return Ok(Target::Workspace(workspace));
    }
    if let Some(worktree) =
        worktree(overview, None, name)?.or_else(|| main_worktree(overview, name))
    {
        return Ok(match worktree.workspace {
            Some(workspace) => Target::Workspace(workspace),
            None => Target::Open(worktree.path.clone()),
        });
    }
    if name.starts_with(['/', '~']) {
        return Ok(Target::Open(name.to_owned()));
    }
    bail!("no workspace, project or worktree {name}")
}
