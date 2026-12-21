//! API v1 end to end: JSON lines on the daemon socket.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use twyx_core::layout::Axis;
use twyx_protocol::api::Client;
use twyx_protocol::client::{CheckRun, PaneInfo, PaneState, Place};

use support::{Sandbox, new_pane_at, sh};

fn line(reader: &mut BufReader<UnixStream>) -> Value {
    let mut text = String::new();
    reader.read_line(&mut text).unwrap();
    serde_json::from_str(&text).unwrap()
}

#[test]
fn the_api_speaks_json_lines_and_answers_each_method_in_order() {
    let mut sandbox = Sandbox::new("api");
    std::fs::create_dir_all(sandbox.root.join("config/twyx")).unwrap();
    std::fs::write(
        sandbox.root.join("config/twyx/config.toml"),
        "[[check]]\nname = \"ok\"\ncommand = \"true\"\n",
    )
    .unwrap();
    sandbox.start();

    // The envelope, byte for byte, and the rules of the first line.
    let stream = UnixStream::connect(sandbox.socket()).unwrap();
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut writer = stream;
    writer
        .write_all(b"{\"id\":7,\"method\":\"overview\"}\n")
        .unwrap();
    assert_eq!(
        line(&mut reader),
        json!({"id": 7, "error": {"message": "the first request must be hello"}})
    );
    let stream = UnixStream::connect(sandbox.socket()).unwrap();
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut writer = stream;
    writer
        .write_all(b"{\"id\":1,\"method\":\"hello\",\"params\":{\"version\":1}}\n{\"id\":2,\"method\":\"nope\"}\n")
        .unwrap();
    let welcome = line(&mut reader);
    assert_eq!(welcome["id"], 1);
    assert_eq!(welcome["result"]["version"], 1);
    assert_eq!(
        line(&mut reader),
        json!({"id": 2, "error": {"message": "no method \"nope\""}})
    );

    let mut api = Client::connect(&sandbox.socket()).unwrap();
    let repo = sandbox.root.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let git = |args: &[&str]| {
        let status = std::process::Command::new("git")
            .current_dir(&repo)
            .args(args)
            .stdout(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(status.success());
    };
    git(&["init", "--quiet", "-b", "main"]);
    git(&[
        "-c",
        "user.email=t@e",
        "-c",
        "user.name=t",
        "commit",
        "--quiet",
        "--allow-empty",
        "-m",
        "one",
    ]);
    let opened: Value = api
        .call("open", &json!({"path": repo.to_str().unwrap()}))
        .unwrap();
    let workspace = opened["workspace"].as_u64().unwrap();
    let overview: Value = api.call("overview", &json!({})).unwrap();
    let worktree = overview["workspaces"]
        .as_array()
        .unwrap()
        .iter()
        .find(|each| each["workspace"] == workspace)
        .unwrap()["worktree"]
        .as_u64()
        .unwrap();

    let () = api
        .call("events.subscribe", &json!({"kinds": ["check"]}))
        .unwrap();
    let run: CheckRun = api
        .call(
            "check.run",
            &json!({"worktree": worktree, "name": "ok", "wait": true}),
        )
        .unwrap();
    assert_eq!(run.outcome, Some(twyx_core::check::Outcome::Pass));
    let started = api.event().unwrap();
    assert_eq!(started.event, "check.started");
    assert_eq!(api.event().unwrap().event, "check.ended");

    let missing = api
        .call::<Value>(
            "check.run",
            &json!({"worktree": worktree, "name": "missing"}),
        )
        .unwrap_err();
    assert!(missing.to_string().contains("no check named"), "{missing}");

    // Text typed into a pane, then a key, through the clients' queue.
    let out = repo.join("got.txt");
    let pane: PaneInfo = api
        .call(
            "pane.new",
            &json!({
                "argv": ["sh", "-c", "read line; echo \"got $line\" > got.txt"],
                "cwd": repo.to_str().unwrap(),
            }),
        )
        .unwrap();
    let () = api
        .call(
            "pane.send",
            &json!({"pane": pane.pane, "text": "hello", "keys": ["enter"]}),
        )
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while std::fs::read_to_string(&out).unwrap_or_default() != "got hello\n" {
        assert!(Instant::now() < deadline, "the pane did not read the line");
        std::thread::sleep(Duration::from_millis(20));
    }
    let panes: Vec<PaneInfo> = api.call("pane.list", &json!({})).unwrap();
    assert!(panes.iter().any(|each| each.pane == pane.pane));
    let refused = api
        .call::<()>("pane.send", &json!({"pane": 999_999, "keys": ["enter"]}))
        .unwrap_err();
    assert!(refused.to_string().contains("not running"), "{refused}");
}

#[test]
fn twyx_pane_send_types_text_and_keys_into_a_pane() {
    let mut sandbox = Sandbox::new("send");
    sandbox.start();
    let dir = sandbox.root.join("work");
    std::fs::create_dir_all(&dir).unwrap();
    let output = sandbox
        .command(&[
            "pane",
            "new",
            "--cwd",
            dir.to_str().unwrap(),
            "--",
            "sh",
            "-c",
            "read line; echo \"got $line\" > got.txt",
        ])
        .stdout(std::process::Stdio::piped())
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let pane = String::from_utf8(output.stdout).unwrap().trim().to_owned();
    let status = sandbox
        .command(&[
            "pane", "send", &pane, "--text", "hi there", "--key", "enter",
        ])
        .status()
        .unwrap();
    assert!(status.success());
    let deadline = Instant::now() + Duration::from_secs(5);
    while std::fs::read_to_string(dir.join("got.txt")).unwrap_or_default() != "got hi there\n" {
        assert!(Instant::now() < deadline, "the pane did not read the line");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Runs a `twyx` command in the sandbox and gives what it printed.
fn twyx(sandbox: &Sandbox, args: &[&str]) -> std::process::Output {
    sandbox
        .command(args)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .output()
        .unwrap()
}

fn printed(output: &std::process::Output) -> String {
    assert!(
        output.status.success(),
        "the command failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout.clone()).unwrap()
}

#[test]
fn twyx_pane_read_prints_the_screen_the_last_lines_or_the_history() {
    let mut sandbox = Sandbox::new("read");
    sandbox.start();
    let mut client = sandbox.connect(80, 12);
    let pane = new_pane_at(
        &mut client,
        &sandbox.cwd(),
        sh(
            "i=1; while [ $i -le 300 ]; do echo line $i; i=$((i+1)); done; \
            printf '\\033[31mred\\033[0m READY\\n'; exec sleep 60",
        ),
        Place::Split(Axis::Row),
    );
    client.wait_for_text(pane, "READY");
    let id = pane.to_string();

    let screen = printed(&twyx(&sandbox, &["pane", "read", &id]));
    assert!(screen.contains("line 300\nred READY\n"), "{screen:?}");
    assert!(
        !screen.contains("line 200\n"),
        "only the screen: {screen:?}"
    );

    let last = printed(&twyx(&sandbox, &["pane", "read", &id, "--lines", "3"]));
    assert_eq!(last, "line 299\nline 300\nred READY\n");

    let all = printed(&twyx(&sandbox, &["pane", "read", &id, "--scrollback"]));
    assert!(all.starts_with("line 1\nline 2\n"), "{all:?}");
    assert!(all.ends_with("line 300\nred READY\n"), "{all:?}");

    // Colours, only when asked for.
    assert!(!screen.contains('\u{1b}'));
    let ansi = printed(&twyx(
        &sandbox,
        &["pane", "read", &id, "--lines", "1", "--ansi"],
    ));
    assert!(ansi.contains("\u{1b}[") && ansi.contains("red"), "{ansi:?}");

    let json: Value = serde_json::from_str(&printed(&twyx(
        &sandbox,
        &["pane", "read", &id, "--lines", "1", "--json"],
    )))
    .unwrap();
    assert_eq!(
        json,
        json!({"pane": pane, "text": "red READY", "truncated": false})
    );

    let missing = twyx(&sandbox, &["pane", "read", "999999"]);
    assert!(!missing.status.success());
    assert!(
        String::from_utf8_lossy(&missing.stderr).contains("no pane"),
        "{missing:?}"
    );

    // A pane whose command ended still reads, as the lines it last showed.
    let ended = new_pane_at(
        &mut client,
        &sandbox.cwd(),
        sh("echo last words"),
        Place::Split(Axis::Row),
    );
    client.wait_until("the command to end", |client| {
        client.panes[&ended].state != PaneState::Running
    });
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let read = twyx(&sandbox, &["pane", "read", &ended.to_string()]);
        if read.status.success() {
            assert_eq!(printed(&read), "last words\n");
            break;
        }
        assert!(Instant::now() < deadline, "{read:?}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn twyx_pane_wait_waits_for_a_matching_line_or_gives_up() {
    let mut sandbox = Sandbox::new("wait");
    sandbox.start();
    let mut client = sandbox.connect(80, 12);
    let pane = new_pane_at(
        &mut client,
        &sandbox.cwd(),
        sh("echo first; sleep 2; echo 'LATER done'; exec sleep 60"),
        Place::Split(Axis::Row),
    );
    client.wait_for_text(pane, "first");
    let id = pane.to_string();

    // Output that comes later.
    let started = Instant::now();
    let later = twyx(
        &sandbox,
        &[
            "pane",
            "wait",
            &id,
            "--text",
            r"^LATER \w+$",
            "--timeout",
            "20",
        ],
    );
    assert_eq!(printed(&later), "LATER done\n");
    assert!(started.elapsed() >= Duration::from_secs(1), "it waited");

    // Text that is already there counts.
    let json: Value = serde_json::from_str(&printed(&twyx(
        &sandbox,
        &["pane", "wait", &id, "--text", "^first$", "--json"],
    )))
    .unwrap();
    assert_eq!(json, json!({"pane": pane, "line": "first"}));

    // Time runs out.
    let started = Instant::now();
    let never = twyx(
        &sandbox,
        &["pane", "wait", &id, "--text", "NEVER", "--timeout", "1"],
    );
    assert!(!never.status.success());
    assert!(
        String::from_utf8_lossy(&never.stderr).contains("no line of pane"),
        "{never:?}"
    );
    let took = started.elapsed();
    assert!(
        took >= Duration::from_secs(1) && took < Duration::from_secs(5),
        "{took:?}"
    );

    let bad = twyx(&sandbox, &["pane", "wait", &id, "--text", "(unclosed"]);
    assert!(!bad.status.success());

    // A pane that ends first ends the wait.
    let ending = new_pane_at(
        &mut client,
        &sandbox.cwd(),
        sh("sleep 1; echo bye"),
        Place::Split(Axis::Row),
    );
    let started = Instant::now();
    let ended = twyx(
        &sandbox,
        &[
            "pane",
            "wait",
            &ending.to_string(),
            "--text",
            "NEVER",
            "--timeout",
            "30",
        ],
    );
    assert!(!ended.status.success());
    assert!(
        String::from_utf8_lossy(&ended.stderr).contains("has ended"),
        "{ended:?}"
    );
    assert!(started.elapsed() < Duration::from_secs(15));
    // Its last lines still match.
    let bye = twyx(
        &sandbox,
        &["pane", "wait", &ending.to_string(), "--text", "^bye$"],
    );
    assert_eq!(printed(&bye), "bye\n");
}
