//! Loops end to end, with a fake agent kind whose headless form is a shell
//! script that reports through `twyx step done`.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::path::Path;
use std::time::{Duration, Instant};

use twyx_core::check::Outcome;
use twyx_core::loops::{Report, State};
use twyx_protocol::client::{FromDaemon, LoopInfo, LoopSpec, StepInfo, ToDaemon};

use support::{Client, Sandbox, git, repo};

/// The fake agent's step, by the first line of its prompt: `merge ...`
/// finishes after a moment; `lane` asks to run `merge <its dir>` in main;
/// `silent` exits with no report; anything else appends a line to a file
/// of that name and reports done at the third line.
const SCRIPT: &str = r#"
exec 2>>"$PWD/agent.log"
first=$(printf '%s\n' "$1" | head -n 1)
case "$first" in
  merge*) sleep 1; "$TWYX" step done done --note "$first" ;;
  lane) "$TWYX" step done approve --question "merge $(basename "$PWD")?" --next "merge $(basename "$PWD")" --in main ;;
  silent) exit 0 ;;
  *) echo step >> "$first.txt"
     if [ "$(wc -l < "$first.txt")" -ge 3 ]; then "$TWYX" step done done --note finished
     else "$TWYX" step done continue; fi ;;
esac
"#;

fn sandbox(name: &str) -> Sandbox {
    let sandbox = Sandbox::new(name);
    let config = sandbox.root.join("config/twyx");
    std::fs::create_dir_all(config.join("agents")).unwrap();
    std::fs::write(
        config.join("config.toml"),
        "[[check]]\nname = \"ok\"\ncommand = \"true\"\n\n[[check]]\nname = \"bad\"\ncommand = \"false\"\n",
    )
    .unwrap();
    let script = SCRIPT.replace("\"$TWYX\"", &format!("'{}'", env!("CARGO_BIN_EXE_twyx")));
    let argv = serde_json::to_string(&["/bin/sh", "-c", &script, "fake", "{prompt}"]).unwrap();
    std::fs::write(
        config.join("agents/fake.toml"),
        format!(
            "title = \"Fake\"\nprocesses = [\"fake-agent\"]\ncommand = [\"sh\"]\nheadless = {argv}\n"
        ),
    )
    .unwrap();
    sandbox
}

fn worktree_of(client: &mut Client, path: &Path) -> u64 {
    client
        .send(&ToDaemon::Open {
            path: path.to_string_lossy().into_owned(),
            switch: false,
        })
        .unwrap();
    client.expect("the open", |message| match message {
        FromDaemon::Opened { .. } => Some(()),
        _ => None,
    });
    client.send(&ToDaemon::Overview { refresh: true }).unwrap();
    let path = path.to_string_lossy().into_owned();
    client.expect("an overview", |message| match message {
        FromDaemon::Overview(overview) => overview
            .projects
            .iter()
            .flat_map(|project| &project.worktrees)
            .find(|worktree| worktree.path == path)
            .map(|worktree| worktree.worktree),
        _ => None,
    })
}

fn start(client: &mut Client, worktree: u64, prompt: &str, cap: u32, checks: &[&str]) -> u64 {
    client
        .send(&ToDaemon::StartLoop {
            worktree,
            agent: "fake".to_owned(),
            prompt: prompt.to_owned(),
            spec: LoopSpec {
                cap,
                checks: checks.iter().map(|name| (*name).to_owned()).collect(),
            },
        })
        .unwrap();
    client.expect("the loop's start", |message| match message {
        FromDaemon::LoopStarted { id, note, .. } => {
            assert!(
                note.as_deref()
                    .is_some_and(|note| note.contains("headless"))
            );
            Some(*id)
        }
        FromDaemon::Refused { reason } => panic!("refused: {reason}"),
        _ => None,
    })
}

fn info(client: &mut Client, id: u64) -> LoopInfo {
    client.send(&ToDaemon::Loops).unwrap();
    client.expect("the loops", |message| match message {
        FromDaemon::Loops(loops) => loops.iter().find(|info| info.id == id).cloned(),
        _ => None,
    })
}

fn wait(client: &mut Client, id: u64, state: State) -> LoopInfo {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let info = info(client, id);
        if info.state == state {
            return info;
        }
        assert!(
            Instant::now() < deadline,
            "loop {id} never reached {state:?}: {info:?}"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn steps(client: &mut Client, id: u64) -> Vec<StepInfo> {
    client.send(&ToDaemon::LoopSteps { id }).unwrap();
    client.expect("the steps", |message| match message {
        FromDaemon::LoopSteps { info, steps } if info.id == id => Some(steps.clone()),
        _ => None,
    })
}

#[test]
fn a_loop_runs_fresh_steps_through_its_gate_until_done_or_its_cap() {
    let mut sandbox = sandbox("chain");
    sandbox.start();
    let main = repo(&sandbox, "app");
    let mut client = Client::command(&sandbox.socket());
    let worktree = worktree_of(&mut client, &main);

    let done = start(&mut client, worktree, "notes", 5, &["ok"]);
    let info = wait(&mut client, done, State::Done);
    assert_eq!((info.steps, info.granted), (3, 5));
    let ran = steps(&mut client, done);
    assert_eq!(ran.len(), 3, "{ran:?}");
    assert!(ran[0].prompt.contains("step 1 of 5"));
    assert!(matches!(ran[0].report, Some(Report::Continue { .. })));
    assert_eq!(ran[2].gates, vec![("ok".to_owned(), Outcome::Pass)]);
    assert!(ran.iter().all(|step| step.key.is_some()));
    assert_eq!(
        std::fs::read_to_string(main.join("notes.txt")).unwrap(),
        "step\nstep\nstep\n"
    );

    let capped = start(&mut client, worktree, "capped", 2, &[]);
    let info = wait(&mut client, capped, State::CapReached);
    assert_eq!((info.steps, info.granted), (2, 2));
    client.send(&ToDaemon::Inbox).unwrap();
    let item = client.expect("the inbox", |message| match message {
        FromDaemon::Inbox(items) => items
            .iter()
            .find_map(|item| item.looped.clone().filter(|looped| looped.id == capped)),
        _ => None,
    });
    assert!(item.detail.contains("cap reached: 2 of 2"), "{item:?}");
    client
        .send(&ToDaemon::ContinueLoop {
            id: capped,
            answer: None,
        })
        .unwrap();
    let info = wait(&mut client, capped, State::Done);
    assert_eq!(
        (info.steps, info.granted),
        (3, 4),
        "the grant is the cap again"
    );

    let gated = start(&mut client, worktree, "gated", 5, &["bad"]);
    let info = wait(&mut client, gated, State::Blocked);
    assert_eq!(
        info.detail.as_deref(),
        Some("check bad: fail"),
        "{}",
        std::fs::read_to_string(main.join("agent.log")).unwrap_or_default()
    );
    assert_eq!(info.steps, 1);

    let silent = start(&mut client, worktree, "silent", 5, &[]);
    let info = wait(&mut client, silent, State::Blocked);
    assert_eq!(info.detail.as_deref(), Some("exited without a report"));
    client
        .send(&ToDaemon::ContinueLoop {
            id: silent,
            answer: Some("try again".to_owned()),
        })
        .unwrap();
    // The answered step runs the blocked step's prompt after the answer;
    // the step after it gets the loop's prompt alone, and blocks again.
    wait(&mut client, silent, State::Blocked);
    let ran = steps(&mut client, silent);
    assert_eq!(ran.len(), 3, "{ran:?}");
    assert!(
        ran[1]
            .prompt
            .starts_with("The user answered: try again\n\nsilent\n\n")
    );
    assert!(ran[2].prompt.starts_with("silent\n\n"));
}

#[test]
fn approved_steps_for_one_worktree_run_one_after_the_other() {
    let mut sandbox = sandbox("approve");
    sandbox.start();
    let main = repo(&sandbox, "app");
    let mut lanes = Vec::new();
    for lane in ["s12", "s13"] {
        let path = main.parent().unwrap().join(format!("app-{lane}"));
        git(
            &main,
            &[
                "worktree",
                "add",
                "--quiet",
                "-b",
                lane,
                &path.to_string_lossy(),
            ],
        );
        lanes.push(path);
    }
    let mut client = Client::command(&sandbox.socket());
    worktree_of(&mut client, &main);
    let ids: Vec<u64> = lanes
        .iter()
        .map(|lane| {
            let worktree = worktree_of(&mut client, lane);
            start(&mut client, worktree, "lane", 5, &[])
        })
        .collect();
    for id in &ids {
        let info = wait(&mut client, *id, State::AwaitingApproval);
        assert!(info.detail.as_deref().unwrap().starts_with("merge app-s"));
    }
    for id in &ids {
        client
            .send(&ToDaemon::ContinueLoop {
                id: *id,
                answer: None,
            })
            .unwrap();
    }
    let second = info(&mut client, ids[1]);
    assert_eq!(second.state, State::Queued, "{second:?}");
    assert!(
        second
            .detail
            .as_deref()
            .unwrap()
            .starts_with("approved, waiting for main"),
        "{second:?}"
    );
    let first = wait(&mut client, ids[0], State::Done);
    assert_eq!(first.worktree, main.to_string_lossy());
    let second = wait(&mut client, ids[1], State::Done);
    assert_eq!(second.steps, 2);
    let first_steps = steps(&mut client, ids[0]);
    let second_steps = steps(&mut client, ids[1]);
    assert!(
        second_steps[1].started_ms >= first_steps[1].ended_ms.unwrap(),
        "the second merge started after the first reported"
    );
}

/// An interactive agent that reports its state with OSC 7501 and nothing
/// else: its prompt is one turn, with one step report, and it stays open.
const TOLD: &str = r#"#!/bin/sh
say() { printf '\033]7501;state=%s\033\\' "$1"; }
say working
sleep 1
"$TWYX" step done done --note told
sleep 1
say done
sleep 120
"#;

#[test]
fn a_loop_step_of_an_agent_that_reports_its_own_state_ends_with_its_turn() {
    let mut sandbox = sandbox("told");
    let bin = sandbox.root.join("toldagent");
    std::fs::write(
        &bin,
        TOLD.replace("\"$TWYX\"", &format!("'{}'", env!("CARGO_BIN_EXE_twyx"))),
    )
    .unwrap();
    std::fs::set_permissions(&bin, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    std::fs::write(
        sandbox.root.join("config/twyx/agents/told.toml"),
        format!(
            "title = \"Told\"\nprocesses = [\"toldagent\"]\ncommand = [\"{0}\"]\nlaunch_with_prompt = [\"{0}\", \"{{prompt}}\"]\nreports_state = true\n",
            bin.display()
        ),
    )
    .unwrap();
    sandbox.start();
    let main = repo(&sandbox, "app");
    let mut client = Client::command(&sandbox.socket());
    let worktree = worktree_of(&mut client, &main);
    client
        .send(&ToDaemon::StartLoop {
            worktree,
            agent: "told".to_owned(),
            prompt: "do the work".to_owned(),
            spec: LoopSpec {
                cap: 3,
                checks: Vec::new(),
            },
        })
        .unwrap();
    let id = client.expect("the loop's start", |message| match message {
        FromDaemon::LoopStarted { id, note, .. } => {
            assert_eq!(*note, None, "it runs interactive");
            Some(*id)
        }
        _ => None,
    });
    let info = wait(&mut client, id, State::Done);
    assert_eq!(info.steps, 1);
}
