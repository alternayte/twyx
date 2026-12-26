//! Landing a branch without a forge: how it stands against its base, the
//! merge of the base into it, and the move of the base to the tree that
//! merge made.

use std::io::Write;
use std::path::Path;
use std::process::Stdio;

use anyhow::{Context, Result, bail};
use twyx_core::landing::Method;

use super::{GitError, background, command_line, git, run};

/// A branch against its base, as of the commits it names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Against {
    pub branch: String,
    pub head: String,
    /// The tree of `head`.
    pub tree: String,
    /// The base branch's name, such as `main`.
    pub name: String,
    /// The ref it was compared with, and its commit.
    pub base_ref: String,
    pub base: String,
    /// The commits the base does not have.
    pub commits: u32,
    /// The paths that conflict when the base is merged in.
    pub conflicts: Vec<String>,
    /// Why a local landing cannot move the base, if it cannot.
    pub fixed: Option<String>,
    refs: Bases,
}

/// The base branch's refs and their commits.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Bases {
    name: String,
    local: Option<String>,
    remote: Option<(String, String)>,
}

/// Every ref of `patterns` that exists: its name, its commit, and the ref
/// it stands for.
fn refs(dir: &Path, patterns: &[&str]) -> Result<Vec<(String, String, String)>> {
    let mut args = vec![
        "for-each-ref",
        "--format=%(refname)%00%(objectname)%00%(symref)",
    ];
    args.extend(patterns);
    Ok(run(background(dir, &args))?
        .lines()
        .filter_map(|line| {
            let mut fields = line.split('\0').map(str::to_owned);
            Some((fields.next()?, fields.next()?, fields.next()?))
        })
        .collect())
}

/// The refs of the base that `git::base_branch` finds: the override, else
/// the remote's default branch, else `main`, else `master`.
fn bases(dir: &Path, wanted: Option<&str>) -> Result<Option<Bases>> {
    let full = |name: &str| {
        [
            format!("refs/heads/{name}"),
            format!("refs/remotes/origin/{name}"),
        ]
    };
    let bases = |found: &[(String, String, String)], name: &str| {
        let oid = |wanted: &str| {
            found
                .iter()
                .find(|(reference, ..)| reference == wanted)
                .map(|(_, oid, _)| oid.clone())
        };
        let [local, remote] = full(name);
        let bases = Bases {
            name: name.to_owned(),
            local: oid(&local),
            remote: oid(&remote).map(|oid| (remote, oid)),
        };
        (bases.local.is_some() || bases.remote.is_some()).then_some(bases)
    };
    if let Some(wanted) = wanted {
        let [local, remote] = full(wanted);
        let found = bases(&refs(dir, &[&local, &remote])?, wanted);
        let Some((_, name)) = wanted.split_once('/').filter(|_| found.is_none()) else {
            return Ok(found);
        };
        // A remote-tracking branch, such as `upstream/main`.
        let remote = format!("refs/remotes/{wanted}");
        let local = format!("refs/heads/{name}");
        let mut named = Bases {
            name: name.to_owned(),
            local: None,
            remote: None,
        };
        for (reference, oid, _) in refs(dir, &[&local, &remote])? {
            if reference == local {
                named.local = Some(oid);
            } else if reference == remote {
                named.remote = Some((reference, oid));
            }
        }
        return Ok(named.remote.is_some().then_some(named));
    }
    const HEAD: &str = "refs/remotes/origin/HEAD";
    let mut patterns = vec![HEAD.to_owned()];
    patterns.extend(full("main"));
    patterns.extend(full("master"));
    let patterns: Vec<&str> = patterns.iter().map(String::as_str).collect();
    let found = refs(dir, &patterns)?;
    let default = found
        .iter()
        .find(|(reference, ..)| reference == HEAD)
        .and_then(|(_, _, target)| target.strip_prefix("refs/remotes/origin/"));
    match default {
        Some(name @ ("main" | "master")) => Ok(bases(&found, name)),
        Some(name) => {
            let [local, remote] = full(name);
            Ok(bases(&refs(dir, &[&local, &remote])?, name))
        }
        None => Ok(["main", "master"]
            .into_iter()
            .filter(|name| {
                let [local, _] = full(name);
                found.iter().any(|(reference, ..)| *reference == local)
            })
            .find_map(|name| bases(&found, name))),
    }
}

fn count(dir: &Path, range: &str) -> Result<u32> {
    let out = run(background(dir, &["rev-list", "--count", range, "--"]))?;
    out.trim()
        .parse()
        .with_context(|| format!("read the count of {range}"))
}

/// A remote-tracking ref as Git shows it, such as `origin/main`.
fn short(reference: &str) -> &str {
    reference.strip_prefix("refs/remotes/").unwrap_or(reference)
}

/// The commit a revision names.
pub(crate) fn commit_of(dir: &Path, revision: &str) -> Result<String> {
    let peeled = format!("{revision}^{{commit}}");
    Ok(run(background(
        dir,
        &["rev-parse", "--verify", "--quiet", &peeled],
    ))?
    .trim()
    .to_owned())
}

/// Whether the repository has this commit.
pub(crate) fn has_commit(dir: &Path, oid: &str) -> bool {
    commit_of(dir, oid).is_ok()
}

/// How `branch` at `head` stands against its base. `None` for the base
/// itself, and without one. `known` answers while no commit moved.
pub(crate) fn against(
    dir: &Path,
    branch: &str,
    head: &str,
    wanted: Option<&str>,
    known: Option<Against>,
) -> Result<Option<Against>> {
    let Some(refs) = bases(dir, wanted)? else {
        return Ok(None);
    };
    if refs.name == branch || head.is_empty() {
        return Ok(None);
    }
    if let Some(known) = known
        && known.refs == refs
        && known.head == head
        && known.branch == branch
    {
        return Ok(Some(known));
    }
    let local = format!("refs/heads/{}", refs.name);
    // A local base that lacks what its remote has says less than the remote.
    let (base_ref, base, fixed) = match (&refs.local, &refs.remote) {
        (Some(local_oid), Some((remote, remote_oid))) => {
            match count(dir, &format!("{local_oid}..{remote_oid}"))? {
                0 => (local, local_oid.clone(), None),
                behind => (
                    remote.clone(),
                    remote_oid.clone(),
                    Some(format!(
                        "{} is {behind} commit{} behind {}; pull it first",
                        refs.name,
                        if behind == 1 { "" } else { "s" },
                        short(remote)
                    )),
                ),
            }
        }
        (Some(oid), None) => (local, oid.clone(), None),
        (None, Some((remote, oid))) => (
            remote.clone(),
            oid.clone(),
            Some(format!(
                "there is no local branch {}; make it with git branch {} {}",
                refs.name,
                refs.name,
                short(remote)
            )),
        ),
        (None, None) => return Ok(None),
    };
    Ok(Some(Against {
        branch: branch.to_owned(),
        head: head.to_owned(),
        tree: tree_of(dir, head)?,
        name: refs.name.clone(),
        commits: count(dir, &format!("{base}..{head}"))?,
        conflicts: merged_tree(dir, None, head, &base)?
            .err()
            .unwrap_or_default(),
        base_ref,
        base,
        fixed,
        refs,
    }))
}

fn tree_of(dir: &Path, commit: &str) -> Result<String> {
    let tree = format!("{commit}^{{tree}}");
    Ok(run(background(dir, &["rev-parse", "--verify", &tree]))?
        .trim()
        .to_owned())
}

/// The tree of a merge of two commits, or the paths in conflict. It writes
/// objects only: no index and no working tree. `from` replaces their merge
/// base.
fn merged_tree(
    dir: &Path,
    from: Option<&str>,
    ours: &str,
    theirs: &str,
) -> Result<std::result::Result<String, Vec<String>>> {
    let from = from.map(|from| format!("--merge-base={from}"));
    let mut args = vec![
        "merge-tree",
        "--write-tree",
        "--name-only",
        "--no-messages",
        "-z",
    ];
    args.extend(from.as_deref());
    args.extend([ours, theirs]);
    let command = background(dir, &args);
    let line = command_line(&command);
    let mut command = command;
    let output = command.output().with_context(|| format!("run {line}"))?;
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let mut fields = stdout.split('\0').filter(|field| !field.is_empty());
    let tree = fields.next().map(str::to_owned);
    match (output.status.code(), tree) {
        (Some(0), Some(tree)) => Ok(Ok(tree)),
        (Some(1), Some(_)) => {
            let mut paths: Vec<String> = fields.map(str::to_owned).collect();
            paths.dedup();
            Ok(Err(paths))
        }
        _ => Err(GitError {
            command: line,
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        }
        .into()),
    }
}

/// What came of making a branch ready to land.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Prepared {
    /// The branch holds the base: its commit, its tree, and the base's
    /// name and commit.
    Ready {
        head: String,
        tree: String,
        name: String,
        base: String,
    },
    Conflict {
        head: String,
        name: String,
        paths: Vec<String>,
    },
}

/// The branch and commit of a worktree with nothing uncommitted.
fn clean(worktree: &Path) -> Result<(String, String)> {
    let status = super::status(worktree)?;
    let changes = status.changes.len();
    if changes > 0 {
        bail!(
            "the worktree has {changes} uncommitted change{}; commit or discard {} first",
            if changes == 1 { "" } else { "s" },
            if changes == 1 { "it" } else { "them" }
        );
    }
    let Some(branch) = status.branch else {
        bail!("HEAD is detached; check out a branch first");
    };
    Ok((branch, status.head))
}

/// Merges the base into the worktree's branch, unless the branch has it
/// already or the two conflict. `shown` is the commit the user saw.
pub(crate) fn prepare(
    worktree: &Path,
    wanted: Option<&str>,
    shown: Option<&str>,
) -> Result<Prepared> {
    let (branch, head) = clean(worktree)?;
    if shown.is_some_and(|shown| shown != head) {
        bail!("{branch} has other commits since you looked; look at it again");
    }
    let Some(against) = against(worktree, &branch, &head, wanted, None)? else {
        bail!("{branch} has no base branch to land on");
    };
    if let Some(why) = against.fixed {
        bail!(why);
    }
    if against.commits == 0 {
        bail!(
            "{} has every commit of {branch}: nothing to land",
            against.name
        );
    }
    if !against.conflicts.is_empty() {
        return Ok(Prepared::Conflict {
            head,
            name: against.name,
            paths: against.conflicts,
        });
    }
    let (head, tree) = if count(worktree, &format!("{head}..{}", against.base))? == 0 {
        (head, against.tree)
    } else {
        let merged = run(git(
            worktree,
            &[
                "merge",
                "--quiet",
                "-m",
                &format!("Merge branch '{}' into {branch}", against.name),
                &against.base,
            ],
        ));
        if let Err(error) = merged {
            let _ = run(git(worktree, &["merge", "--abort"]));
            return Err(error);
        }
        let (_, head) = clean(worktree)?;
        let tree = tree_of(worktree, &head)?;
        (head, tree)
    };
    if tree == tree_of(worktree, &against.base)? {
        bail!(
            "{branch} changes nothing on {}: nothing to land",
            against.name
        );
    }
    Ok(Prepared::Ready {
        head,
        tree,
        name: against.name,
        base: against.base,
    })
}

/// What a landing puts on the base.
#[derive(Debug, Clone)]
pub(crate) struct Landing {
    /// The branch's commit, which holds the base, and its tree, which the
    /// checks passed on.
    pub head: String,
    pub tree: String,
    pub name: String,
    pub base: String,
    pub method: Method,
}

/// How a landing ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Landed {
    /// The base is at this commit now.
    At(String),
    /// The base moved since the checks ran: it needs preparing again.
    BaseMoved,
}

/// Moves the base to a commit with exactly the landing's tree.
pub(crate) fn land(worktree: &Path, landing: &Landing) -> Result<Landed> {
    let (branch, head) = clean(worktree)?;
    if head != landing.head {
        bail!("{branch} has other commits since the checks ran; land it again");
    }
    let base_ref = format!("refs/heads/{}", landing.name);
    if commit_of(worktree, &base_ref)? != landing.base {
        return Ok(Landed::BaseMoved);
    }
    let commit = match landing.method {
        Method::Squash => {
            let messages: Vec<String> = own_commits(worktree, landing)?
                .iter()
                .map(|commit| message(worktree, commit))
                .collect::<Result<_>>()?;
            commit_tree(
                worktree,
                &landing.tree,
                &[&landing.base],
                &twyx_core::landing::squash_message(&branch, &messages),
                None,
            )?
        }
        Method::Merge => commit_tree(
            worktree,
            &landing.tree,
            &[&landing.base, &head],
            &format!("Merge branch '{branch}'"),
            None,
        )?,
        Method::Rebase => replay(worktree, landing)?,
    };
    let holder = super::worktrees(worktree)?
        .into_iter()
        .find(|entry| entry.branch.as_deref() == Some(&landing.name) && !entry.prunable);
    match holder {
        // Its files move with it, and Git refuses to lose a change there.
        Some(entry) => {
            run(git(
                &entry.path,
                &["merge", "--ff-only", "--quiet", &commit],
            ))
            .with_context(|| {
                format!("{} did not move in {}", landing.name, entry.path.display())
            })?;
        }
        None => {
            let reason = format!("twyx: land {branch}");
            run(git(
                worktree,
                &[
                    "update-ref",
                    "-m",
                    &reason,
                    &base_ref,
                    &commit,
                    &landing.base,
                ],
            ))
            .with_context(|| format!("{} did not move", landing.name))?;
        }
    }
    Ok(Landed::At(commit))
}

/// The branch's commits that the base does not have, oldest first, without
/// merges.
fn own_commits(worktree: &Path, landing: &Landing) -> Result<Vec<String>> {
    let range = format!("{}..{}", landing.base, landing.head);
    Ok(run(background(
        worktree,
        &[
            "rev-list",
            "--reverse",
            "--topo-order",
            "--no-merges",
            &range,
            "--",
        ],
    ))?
    .lines()
    .map(str::to_owned)
    .collect())
}

fn message(worktree: &Path, commit: &str) -> Result<String> {
    run(background(
        worktree,
        &["show", "--no-patch", "--format=%B", commit, "--"],
    ))
}

/// Makes the branch's commits again on the base, each with its author.
fn replay(worktree: &Path, landing: &Landing) -> Result<String> {
    let other = "squash or merge lands it: set [landing] method";
    let mut tip = landing.base.clone();
    let mut tree = tree_of(worktree, &tip)?;
    for commit in own_commits(worktree, landing)? {
        let parent = commit_of(worktree, &format!("{commit}^"))?;
        let next = match merged_tree(worktree, Some(&parent), &tip, &commit)? {
            Ok(next) => next,
            Err(paths) => bail!(
                "commit {} does not apply to {} by itself ({}); {other}",
                twyx_core::landing::short(&commit),
                landing.name,
                paths.join(", ")
            ),
        };
        // The base has this change already.
        if next == tree {
            continue;
        }
        let author = run(background(
            worktree,
            &[
                "show",
                "--no-patch",
                "--date=raw",
                "--format=%an%x00%ae%x00%ad",
                &commit,
                "--",
            ],
        ))?;
        tip = commit_tree(
            worktree,
            &next,
            &[&tip],
            &message(worktree, &commit)?,
            Some(author.trim_end_matches('\n')),
        )?;
        tree = next;
    }
    if tree != landing.tree {
        bail!("the commits by themselves do not make the source the checks ran on; {other}");
    }
    Ok(tip)
}

/// Makes a commit of a tree, signed when the user's commits are. `author`
/// is a name, an address and a date, apart by a zero byte.
fn commit_tree(
    worktree: &Path,
    tree: &str,
    parents: &[&str],
    message: &str,
    author: Option<&str>,
) -> Result<String> {
    let signs = run(background(
        worktree,
        &["config", "--type=bool", "--get", "commit.gpgSign"],
    ))
    .is_ok_and(|value| value.trim() == "true");
    let mut args = vec!["commit-tree"];
    if signs {
        args.push("-S");
    }
    for parent in parents {
        args.extend(["-p", parent]);
    }
    args.extend(["-F", "-", tree]);
    let mut command = git(worktree, &args);
    command.stdin(Stdio::piped());
    for (name, value) in ["GIT_AUTHOR_NAME", "GIT_AUTHOR_EMAIL", "GIT_AUTHOR_DATE"]
        .into_iter()
        .zip(author.into_iter().flat_map(|author| author.split('\0')))
    {
        command.env(name, value);
    }
    let line = command_line(&command);
    let mut child = command.spawn().with_context(|| format!("run {line}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(message.trim_end().as_bytes())
            .and_then(|()| stdin.write_all(b"\n"))
            .with_context(|| format!("write the message to {line}"))?;
    }
    let output = child
        .wait_with_output()
        .with_context(|| format!("run {line}"))?;
    if !output.status.success() {
        return Err(GitError {
            command: line,
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        }
        .into());
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

/// The remote of a base branch, and how many of its commits that remote's
/// copy lacks. `None` without a remote.
pub(crate) fn base_ahead(dir: &Path, name: &str) -> Option<(String, u32)> {
    let remote = super::ship::remote(dir, name).ok()?;
    let copy = format!("refs/remotes/{remote}/{name}");
    let range = if has_commit(dir, &copy) {
        format!("{copy}..refs/heads/{name}")
    } else {
        format!("refs/heads/{name}")
    };
    Some((remote, count(dir, &range).ok()?))
}

/// The command that pushes a base branch.
pub(crate) fn push_base_argv(dir: &Path, name: &str) -> Result<Vec<String>> {
    let remote = super::ship::remote(dir, name)?;
    Ok(["git", "push", "--", &remote, name]
        .map(str::to_owned)
        .to_vec())
}

/// How many commits of HEAD a pushed commit lacks; all that no remote has
/// when that commit is not here.
pub(crate) fn ahead_of(worktree: &Path, pushed: &str) -> Result<u32> {
    if has_commit(worktree, pushed) {
        count(worktree, &format!("{pushed}..HEAD"))
    } else {
        super::unpushed(worktree, 1, None).map(|(_, total)| total)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use std::path::PathBuf;
    use std::process::Command;

    struct Repo(PathBuf);

    impl Repo {
        /// `main` in `repo` and `fix` with two commits in `wt`; `main` then
        /// moved on.
        fn new(name: &str) -> Self {
            let root =
                std::env::temp_dir().join(format!("twyx-landing-{}-{name}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(root.join("repo")).unwrap();
            let repo = Self(root.canonicalize().unwrap());
            repo.git("repo", &["init", "--quiet", "-b", "main"]);
            repo.git("repo", &["config", "user.name", "u"]);
            repo.git("repo", &["config", "user.email", "u@e"]);
            repo.git("repo", &["config", "commit.gpgSign", "false"]);
            repo.commit("repo", "a", "1\n2\n3\n");
            repo.git("repo", &["worktree", "add", "-q", "-b", "fix", "../wt"]);
            repo.commit("wt", "b", "b\n");
            repo.commit("wt", "c", "c\n");
            repo.commit("repo", "d", "d\n");
            repo
        }

        fn git(&self, at: &str, args: &[&str]) -> String {
            let output = Command::new("git")
                .current_dir(self.0.join(at))
                .args(args)
                .output()
                .unwrap();
            assert!(output.status.success(), "{args:?}: {output:?}");
            String::from_utf8(output.stdout).unwrap().trim().to_owned()
        }

        fn commit(&self, at: &str, file: &str, text: &str) {
            std::fs::write(self.0.join(at).join(file), text).unwrap();
            self.git(at, &["add", "."]);
            self.git(
                at,
                &[
                    "commit",
                    "-q",
                    "--author",
                    "Ann <ann@e>",
                    "-m",
                    &format!("change {file}"),
                ],
            );
        }

        fn ready(&self, method: Method) -> Landing {
            match prepare(&self.0.join("wt"), None, None).unwrap() {
                Prepared::Ready {
                    head,
                    tree,
                    name,
                    base,
                } => Landing {
                    head,
                    tree,
                    name,
                    base,
                    method,
                },
                other => panic!("{other:?}"),
            }
        }

        fn land(&self, landing: &Landing) -> Result<Landed> {
            land(&self.0.join("wt"), landing)
        }
    }

    impl Drop for Repo {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn each_method_moves_the_base_and_its_files_to_the_checked_tree() {
        for (method, commits, author) in [
            (Method::Squash, "1", "u"),
            (Method::Merge, "4", "u"),
            (Method::Rebase, "2", "Ann"),
        ] {
            let repo = Repo::new(method.name());
            let before = repo.git("repo", &["rev-parse", "main"]);
            let landing = repo.ready(method);
            assert_eq!(repo.git("repo", &["rev-parse", "main"]), before);
            let Landed::At(commit) = repo.land(&landing).unwrap() else {
                panic!("the base did not move");
            };
            assert_eq!(repo.git("repo", &["rev-parse", "main"]), commit);
            assert_eq!(
                repo.git("repo", &["rev-parse", "main^{tree}"]),
                landing.tree
            );
            assert_eq!(repo.git("repo", &["status", "--porcelain"]), "");
            let range = format!("{before}..main");
            assert_eq!(repo.git("repo", &["rev-list", "--count", &range]), commits);
            assert_eq!(repo.git("repo", &["log", "-1", "--format=%an"]), author);
            let lost = super::super::unmerged(
                &repo.0.join("wt"),
                "refs/heads/main",
                "HEAD",
                Some(&landing.head),
            );
            assert_eq!(lost.unwrap(), []);
        }
    }

    #[test]
    fn a_landing_never_moves_a_base_it_was_not_checked_on_or_loses_an_edit() {
        let repo = Repo::new("refuse");
        let landing = repo.ready(Method::Squash);
        repo.commit("repo", "e", "e\n");
        assert_eq!(repo.land(&landing).unwrap(), Landed::BaseMoved);

        let landing = repo.ready(Method::Squash);
        let before = repo.git("repo", &["rev-parse", "main"]);
        std::fs::write(repo.0.join("repo/b"), "mine\n").unwrap();
        assert!(repo.land(&landing).is_err(), "main has its own b");
        assert_eq!(repo.git("repo", &["rev-parse", "main"]), before);
        assert_eq!(
            std::fs::read_to_string(repo.0.join("repo/b")).unwrap(),
            "mine\n"
        );
        std::fs::remove_file(repo.0.join("repo/b")).unwrap();

        repo.commit("wt", "a", "1\nfix\n3\n");
        assert!(repo.land(&landing).is_err(), "the branch moved on");
        repo.commit("repo", "a", "1\nmain\n3\n");
        let head = repo.git("wt", &["rev-parse", "HEAD"]);
        assert_eq!(
            prepare(&repo.0.join("wt"), None, None).unwrap(),
            Prepared::Conflict {
                head: head.clone(),
                name: "main".to_owned(),
                paths: vec!["a".to_owned()],
            }
        );
        assert_eq!(repo.git("wt", &["status", "--porcelain"]), "");
        assert_eq!(repo.git("wt", &["rev-parse", "HEAD"]), head);
    }
}
