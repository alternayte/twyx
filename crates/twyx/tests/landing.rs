//! Landing end to end: a branch into its base with no forge, and a watched
//! pull request with a fake `gh` that answers from a bare repository.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use twyx_core::inbox::Reason;
use twyx_core::landing::State;
use twyx_core::loops;
use twyx_protocol::client::{Fix, FromDaemon, LandingInfo, RemovalPlan, ToDaemon};

use support::{Client, Sandbox, git, repo};

/// `gh pr view` says what the branch's commit on the remote is worth: CI
/// passes when its file `test` says good. A file `merged` beside the calls'
/// log merges the pull request.
const GH: &str = r#"#!/bin/sh
echo "$*" >> "$DIR/calls"
head=$(git -C "$DIR/origin.git" rev-parse refs/heads/task)
state=OPEN; [ -e "$DIR/merged" ] && state=MERGED
ci=FAILURE; [ "$(git -C "$DIR/origin.git" show "$head:test")" = good ] && ci=SUCCESS
rules=CLEAN; [ $ci = FAILURE ] && rules=UNSTABLE
case "$1 $2" in
  "pr create") echo https://github.com/o/r/pull/7 ;;
  "api graphql") echo '{"data":{"resource":{"reviewThreads":{"nodes":[]},"latestReviews":{"nodes":[]},"comments":{"nodes":[]}}}}' ;;
  "pr view") cat <<JSON
{"number":7,"url":"https://github.com/o/r/pull/7","title":"Task","state":"$state","isDraft":false,
"headRefOid":"$head","baseRefName":"main","mergeable":"MERGEABLE","mergeStateStatus":"$rules",
"reviewDecision":"","mergeCommit":null,"statusCheckRollup":[{"__typename":"CheckRun","name":"test",
"workflowName":"CI","status":"COMPLETED","conclusion":"$ci","startedAt":"2026-01-01T00:00:00Z",
"detailsUrl":"https://github.com/o/r/actions/runs/1/job/2"}]}
JSON
  ;;
esac
"#;

/// The fake agent's step keeps its prompt, then makes the test good.
const AGENT: &str = r#"
printf '%s' "$1" > "$DIR/prompt"
echo good > test
git commit --quiet -am "fix the test"
"$TWYX" step done done
"#;

fn sandbox(name: &str) -> Sandbox {
    let sandbox = Sandbox::new(name);
    let dir = sandbox.root.to_string_lossy().into_owned();
    let config = sandbox.root.join("config/twyx");
    std::fs::create_dir_all(config.join("agents")).unwrap();
    std::fs::write(
        config.join("config.toml"),
        "[[check]]\nname = \"test\"\ncommand = \"grep -q good test\"\nland = true\n",
    )
    .unwrap();
    let script = AGENT
        .replace("\"$TWYX\"", &format!("'{}'", env!("CARGO_BIN_EXE_twyx")))
        .replace("$DIR", &dir);
    let argv = serde_json::to_string(&["/bin/sh", "-c", &script, "fake", "{prompt}"]).unwrap();
    std::fs::write(
        config.join("agents/fake.toml"),
        format!(
            "title = \"Fake\"\nprocesses = [\"fake-agent\"]\ncommand = [\"sh\"]\nheadless = {argv}\n"
        ),
    )
    .unwrap();
    let bin = sandbox.root.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(bin.join("gh"), GH.replace("$DIR", &dir)).unwrap();
    std::fs::set_permissions(bin.join("gh"), std::fs::Permissions::from_mode(0o755)).unwrap();
    sandbox
}

fn start(sandbox: &mut Sandbox) {
    let path = format!(
        "{}:{}",
        sandbox.root.join("bin").display(),
        std::env::var("PATH").unwrap()
    );
    sandbox.start_with(&[("PATH", &path)]);
}

/// A project with a worktree on `task`, whose file `test` says `word`, and
/// the worktree's id.
fn task(sandbox: &Sandbox, client: &mut Client, word: &str) -> (PathBuf, PathBuf, u64) {
    client.send(&ToDaemon::WatchOverview).unwrap();
    let main = repo(sandbox, "app");
    std::fs::write(main.join("test"), "bad\n").unwrap();
    git(&main, &["add", "test"]);
    git(&main, &["commit", "--quiet", "-m", "a test"]);
    let linked = main.parent().unwrap().join("app-task");
    let linked_text = linked.to_string_lossy().into_owned();
    git(
        &main,
        &["worktree", "add", "--quiet", "-b", "task", &linked_text],
    );
    std::fs::write(linked.join("test"), format!("{word}\n")).unwrap();
    std::fs::write(linked.join("new"), "one\n").unwrap();
    git(&linked, &["add", "."]);
    git(&linked, &["commit", "--quiet", "-m", "first try"]);
    std::fs::write(linked.join("new"), "two\n").unwrap();
    git(&linked, &["commit", "--quiet", "-am", "second try"]);
    client
        .send(&ToDaemon::Open {
            path: linked_text.clone(),
            switch: false,
        })
        .unwrap();
    client.expect("the open", |message| match message {
        FromDaemon::Opened { .. } => Some(()),
        _ => None,
    });
    client.send(&ToDaemon::Overview { refresh: true }).unwrap();
    let worktree = client.expect("an overview", |message| match message {
        FromDaemon::Overview(overview) => overview
            .projects
            .iter()
            .flat_map(|project| &project.worktrees)
            .find(|worktree| worktree.path == linked_text)
            .map(|worktree| worktree.worktree),
        _ => None,
    });
    (main, linked, worktree)
}

fn landing(client: &mut Client, worktree: u64) -> LandingInfo {
    client
        .send(&ToDaemon::Landing {
            worktree,
            read: false,
        })
        .unwrap();
    client.expect("the landing", |message| match message {
        FromDaemon::Landing(info) => Some((**info).clone()),
        _ => None,
    })
}

fn wait(client: &mut Client, worktree: u64, state: State) -> LandingInfo {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let info = landing(client, worktree);
        if info.state == Some(state) {
            return info;
        }
        assert!(Instant::now() < deadline, "never {state:?}: {info:?}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn land(client: &mut Client, info: &LandingInfo) {
    client
        .send(&ToDaemon::Land {
            worktree: info.worktree,
            head: info.head.clone(),
            pull: None,
        })
        .unwrap();
}

fn plan(client: &mut Client, worktree: u64) -> RemovalPlan {
    client.send(&ToDaemon::PlanRemoval { worktree }).unwrap();
    client.expect("a removal plan", |message| match message {
        FromDaemon::RemovalPlan(plan) => Some(plan.clone()),
        _ => None,
    })
}

fn tip(dir: &Path) -> String {
    git(dir, &["rev-parse", "main"]).trim().to_owned()
}

#[test]
fn a_branch_lands_as_one_commit_with_the_tree_its_checks_ran_on() {
    let mut sandbox = sandbox("land");
    start(&mut sandbox);
    let mut client = sandbox.connect(80, 24);
    let (main, linked, worktree) = task(&sandbox, &mut client, "good");
    // The base moved on in another file.
    std::fs::write(main.join("README"), "hello again\n").unwrap();
    git(&main, &["commit", "--quiet", "-am", "elsewhere"]);
    let before = tip(&main);
    let shown = landing(&mut client, worktree);
    assert_eq!((shown.commits, shown.dirty), (2, 0));
    land(&mut client, &shown);
    let (commit, push) = client.expect("the landing", |message| match message {
        FromDaemon::Landed { commit, push, .. } => Some((commit.clone(), push.clone())),
        _ => None,
    });
    assert_eq!(push, None, "there is no remote");
    assert_eq!(tip(&main), commit);
    assert_eq!(
        git(&main, &["rev-parse", "main^"]).trim(),
        before,
        "one new commit"
    );
    let tree = git(&main, &["rev-parse", "main^{tree}"]);
    assert_eq!(git(&linked, &["rev-parse", "HEAD^{tree}"]), tree);
    client.send(&ToDaemon::Checks { worktree }).unwrap();
    let key = client.expect("the checks", |message| match message {
        FromDaemon::Checks(info) => info
            .checks
            .iter()
            .find(|check| check.check.name == "test")
            .and_then(|check| check.run.as_ref())
            .map(|run| run.key_before.clone()),
        _ => None,
    });
    assert_eq!(key, tree.trim(), "the check ran on what landed");
    assert_eq!(git(&main, &["status", "--porcelain"]), "");
    assert_eq!(std::fs::read_to_string(main.join("new")).unwrap(), "two\n");

    assert_eq!(landing(&mut client, worktree).state, Some(State::Merged));
    client.wait_until("the cleanup in the inbox", |client| {
        client.inbox.iter().any(|item| {
            item.reason == Reason::Landing
                && item
                    .landing
                    .as_ref()
                    .is_some_and(|landing| landing.state == State::Merged)
        })
    });
    let plan = plan(&mut client, worktree);
    assert!(plan.landed.is_some());
    assert!(
        plan.unmerged.is_empty() && plan.unpushed.is_empty(),
        "nothing is lost: {plan:?}"
    );
    assert!(!sandbox.root.join("calls").exists(), "gh never ran");
}

#[test]
fn a_conflict_or_a_failed_check_leaves_the_base_alone() {
    let mut sandbox = sandbox("noland");
    start(&mut sandbox);
    let mut client = sandbox.connect(80, 24);
    let (main, linked, worktree) = task(&sandbox, &mut client, "worse");
    let before = tip(&main);
    let shown = landing(&mut client, worktree);
    land(&mut client, &shown);
    let info = wait(&mut client, worktree, State::CiFailed);
    assert!(info.failure.unwrap().contains("grep -q good test"));
    assert_eq!(tip(&main), before);

    std::fs::write(main.join("test"), "other\n").unwrap();
    git(&main, &["commit", "--quiet", "-am", "the same line"]);
    let before = tip(&main);
    let info = wait(&mut client, worktree, State::Conflict);
    assert_eq!(info.conflicts, ["test"]);
    land(&mut client, &info);
    let info = wait(&mut client, worktree, State::Conflict);
    assert!(info.failure.unwrap().contains("test"));
    assert_eq!(tip(&main), before);
    assert_eq!(
        git(&linked, &["status", "--porcelain"]),
        "",
        "the merge was undone"
    );
}

#[test]
fn a_loop_fixes_a_pull_request_until_it_is_ready() {
    let mut sandbox = sandbox("ready");
    start(&mut sandbox);
    let mut client = sandbox.connect(80, 24);
    let (main, linked, worktree) = task(&sandbox, &mut client, "worse");
    let origin = sandbox.root.join("origin.git");
    git(
        &sandbox.root,
        &["init", "--quiet", "--bare", &origin.to_string_lossy()],
    );
    git(
        &main,
        &["remote", "add", "origin", &origin.to_string_lossy()],
    );
    git(&main, &["push", "--quiet", "origin", "main"]);
    git(&linked, &["push", "--quiet", "-u", "origin", "task"]);
    assert!(!sandbox.root.join("calls").exists(), "gh never ran");
    client
        .send(&ToDaemon::OpenPullRequest {
            worktree,
            title: "Task".to_owned(),
            body: String::new(),
            fix: Some(Fix {
                agent: "fake".to_owned(),
                cap: 3,
            }),
        })
        .unwrap();
    let info = wait(&mut client, worktree, State::Ready);
    let prompt = std::fs::read_to_string(sandbox.root.join("prompt")).unwrap();
    assert!(
        prompt.contains("CI / test") && prompt.contains("/actions/runs/1/job/2"),
        "{prompt}"
    );
    let head = git(&linked, &["rev-parse", "HEAD"]);
    assert_eq!(git(&origin, &["rev-parse", "task"]), head, "twyx pushed");
    assert_eq!(info.pull.unwrap().head, head.trim());
    client.send(&ToDaemon::Loops).unwrap();
    let (state, steps) = client.expect("the loops", |message| match message {
        FromDaemon::Loops(loops) => loops.first().map(|info| (info.state, info.steps)),
        _ => None,
    });
    assert_eq!((state, steps), (loops::State::Done, 1));
    client.wait_until("one inbox item, that it is ready", |client| {
        let items: Vec<_> = client
            .inbox
            .iter()
            .filter(|item| item.reason == Reason::Landing)
            .collect();
        items.len() == 1
            && items[0]
                .landing
                .as_ref()
                .is_some_and(|landing| landing.state == State::Ready)
    });

    // GitHub squashes it: here the branch's commits are on no other branch.
    std::fs::write(sandbox.root.join("merged"), "").unwrap();
    client
        .send(&ToDaemon::WatchPull {
            worktree,
            watch: true,
        })
        .unwrap();
    wait(&mut client, worktree, State::Merged);
    git(&main, &["push", "--quiet", "origin", "--delete", "task"]);
    let plan = plan(&mut client, worktree);
    assert!(
        plan.unmerged.is_empty() && plan.unpushed.is_empty(),
        "nothing is lost: {plan:?}"
    );
}
