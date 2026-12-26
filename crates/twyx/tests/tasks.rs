//! Tasks that start from GitHub items, with a fake `gh`, and the ports of
//! their worktrees.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};
use std::time::{Duration, Instant};

use support::{Sandbox, git, repo};

/// Issue 42 and pull request 57, whose branch `topic` only the remote has.
const GH: &str = r#"#!/bin/sh
echo "$*" >> "$DIR/calls"
case "$1 $2 $3" in
  "issue view 42") printf '%s\n' '{"number":42,"title":"Fix login","url":"https://github.com/o/r/issues/42","body":"It times out.\n`$(touch pwned)`"}' ;;
  "issue view 57") echo '{"number":57,"title":"Topic","url":"https://github.com/o/r/pull/57","body":""}' ;;
  "pr checkout "*) [ -e "$DIR/broken" ] && { echo "no such ref" >&2; exit 1; }
    git fetch --quiet origin topic && git checkout --quiet -b "${5:-topic}" --track origin/topic ;;
  "pr create "*) for last; do :; done; printf '%s\n' "$@" > "$DIR/created"; echo https://github.com/o/r/pull/58 ;;
  "pr view "*) cat <<JSON
{"number":57,"url":"https://github.com/o/r/pull/57","title":"Topic","state":"OPEN","isDraft":false,"body":"",
"headRefName":"topic","isCrossRepository":false,
"headRefOid":"$(git -C "$DIR/origin.git" rev-parse refs/heads/topic)","baseRefName":"main","mergeable":"MERGEABLE","mergeStateStatus":"UNSTABLE",
"reviewDecision":"","mergeCommit":null,"statusCheckRollup":[{"__typename":"CheckRun","name":"test",
"workflowName":"CI","status":"COMPLETED","conclusion":"FAILURE","startedAt":"2026-01-01T00:00:00Z",
"detailsUrl":"https://github.com/o/r/actions/runs/1/job/2"}]}
JSON
  ;;
  "api graphql "*) echo '{"data":{"resource":{"reviewThreads":{"nodes":[]},"latestReviews":{"nodes":[]},"comments":{"nodes":[]}}}}' ;;
esac
"#;

/// A sandbox with a project whose remote has the branches, and an agent that
/// keeps its prompt and port in files named after its worktree.
fn sandbox(name: &str) -> (Sandbox, PathBuf) {
    let mut sandbox = Sandbox::new(name);
    let root = sandbox.root.clone();
    let dir = root.to_string_lossy().into_owned();
    let agents = root.join("config/twyx/agents");
    std::fs::create_dir_all(&agents).unwrap();
    let script = format!(
        "at='{dir}'/$(basename \"$PWD\"); printf %s \"$1\" > \"$at.prompt\"; echo $TWYX_PORT > \"$at.port\"; sleep 60"
    );
    let argv = |last: &str| serde_json::to_string(&["sh", "-c", &script, "fake", last]).unwrap();
    std::fs::write(
        agents.join("fake.toml"),
        format!(
            "title = \"Fake\"\nprocesses = [\"fake-agent\"]\ncommand = {}\nlaunch_with_prompt = {}\n",
            argv(""),
            argv("{prompt}")
        ),
    )
    .unwrap();
    let bin = root.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(bin.join("gh"), GH.replace("$DIR", &dir)).unwrap();
    std::fs::set_permissions(bin.join("gh"), std::fs::Permissions::from_mode(0o755)).unwrap();

    let main = repo(&sandbox, "app");
    let origin = root.join("origin.git").to_string_lossy().into_owned();
    git(&root, &["init", "--quiet", "--bare", &origin]);
    git(&main, &["remote", "add", "origin", &origin]);
    git(&main, &["push", "--quiet", "origin", "main", "main:topic"]);
    start(&mut sandbox);
    (sandbox, main)
}

fn start(sandbox: &mut Sandbox) {
    let path = format!(
        "{}:{}",
        sandbox.root.join("bin").display(),
        std::env::var("PATH").unwrap()
    );
    sandbox.start_with(&[("PATH", &path), ("TWYX_PORT", "1")]);
}

fn run(sandbox: &Sandbox, dir: &Path, args: &[&str]) -> Output {
    sandbox
        .command(args)
        .current_dir(dir)
        .stdout(Stdio::piped())
        .output()
        .unwrap()
}

fn assert_ok(output: &Output) {
    assert!(output.status.success(), "{output:?}");
}

fn read(path: &Path) -> String {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        match std::fs::read_to_string(path) {
            Ok(text) if !text.is_empty() => return text,
            _ => assert!(Instant::now() < deadline, "no {}", path.display()),
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn an_issue_names_the_branch_prompts_the_agent_and_is_closed_by_the_pull_request() {
    let (mut sandbox, main) = sandbox("issue");
    let started = run(
        &sandbox,
        &main,
        &["task", "new", "--issue", "42", "--agent", "fake"],
    );
    assert_ok(&started);
    let linked = main.parent().unwrap().join("app.worktrees/42-fix-login");
    let prompt = read(&sandbox.root.join("42-fix-login.prompt"));
    assert_eq!(
        prompt,
        "GitHub issue #42: Fix login\nhttps://github.com/o/r/issues/42\n\nIt times out.\n`$(touch pwned)`"
    );
    assert!(
        String::from_utf8_lossy(&started.stderr).contains(&prompt),
        "the user sees the whole prompt"
    );
    let port = read(&sandbox.root.join("42-fix-login.port"));
    assert!((21_000..31_000).contains(&port.trim().parse::<u16>().unwrap()));

    // The issue and the ports outlive the daemon.
    sandbox.kill();
    start(&mut sandbox);
    let listed = run(&sandbox, &main, &["ls"]);
    assert_ok(&listed);
    let listed = String::from_utf8_lossy(&listed.stdout).into_owned();
    let line = listed.lines().find(|line| line.contains("42-fix-login"));
    assert!(
        line.unwrap().contains(&format!("ports {}-", port.trim())),
        "{listed}"
    );
    std::fs::write(linked.join("fix"), "x\n").unwrap();
    git(&linked, &["add", "."]);
    git(&linked, &["commit", "--quiet", "-m", "fix"]);
    assert_ok(&run(
        &sandbox,
        &linked,
        &["review", "pr", "--title", "Fix", "--body", "Words."],
    ));
    let created = read(&sandbox.root.join("created"));
    assert!(created.contains("Words.\n\nCloses #42"), "{created}");
}

#[test]
fn a_pull_request_gets_its_branch_in_a_worktree_that_twyx_watches() {
    let (sandbox, main) = sandbox("pull");
    let refused = run(&sandbox, &main, &["task", "new", "--issue", "57"]);
    assert!(String::from_utf8_lossy(&refused.stderr).contains("--pr"));

    std::fs::write(sandbox.root.join("broken"), "").unwrap();
    let asked = ["task", "new", "--pr", "57", "--agent", "shell"];
    let failed = run(&sandbox, &main, &asked);
    assert!(String::from_utf8_lossy(&failed.stderr).contains("no such ref"));
    let linked = main.parent().unwrap().join("app.worktrees/topic");
    assert!(!linked.exists(), "a failed checkout leaves no worktree");

    std::fs::remove_file(sandbox.root.join("broken")).unwrap();
    assert_ok(&run(&sandbox, &main, &asked));
    assert_eq!(git(&linked, &["branch", "--show-current"]).trim(), "topic");
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let listed = run(&sandbox, &main, &["ls", "--json"]);
        let listed = String::from_utf8_lossy(&listed.stdout).into_owned();
        if listed.contains("CiFailed") {
            break;
        }
        assert!(Instant::now() < deadline, "no CI state: {listed}");
        std::thread::sleep(Duration::from_millis(100));
    }
}
