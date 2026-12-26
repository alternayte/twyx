//! Agents as reviewers: who a note is from, what an agent may not do, and
//! what the end of a review says.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use twyx_core::inbox::Reason;
use twyx_protocol::api;
use twyx_protocol::client::{
    FromDaemon, NoteDecision, NoteInfo, NoteState, PaneState, ReviewItem, ToDaemon,
};

use support::{Client, Sandbox, git, repo};

/// Leaves two findings, one of them twice, changes a file when its prompt
/// says so, and tries what only the user may do. `setsid` would leave the
/// agent's session; the parents still tell. Then it waits at its prompt.
const REVIEWER: &str = r#"#!/bin/sh
say() { printf '\033]7501;state=%s\033\\' "$1"; }
say working
sleep 1
unset TWYX_PANE_ID
printf '%s' "$1" > "$DIR/prompt"
"$TWYX" review note add a.txt --lines 1 --text "wrong word" > "$DIR/log" 2>&1
"$TWYX" review note add ./a.txt --lines 1-1 --text "wrong word" >> "$DIR/log" 2>&1
"$TWYX" review note add a.txt --lines 2-3 --text "missing case" >> "$DIR/log" 2>&1
"$TWYX" review note add README --lines 1 --text "unchanged" >> "$DIR/log" 2>&1
"$TWYX" review note add a.txt --lines 9 --text "past the end" >> "$DIR/log" 2>&1
"$TWYX-ask" '{"id":1,"method":"notes.keep","params":{"note":1}}' > "$DIR/kept" 2>&1
"$TWYX-ask" '{"id":1,"method":"review.mark","params":{"worktree":'"$(cat "$DIR/worktree")"',"path":"a.txt"}}' > "$DIR/marked" 2>&1
case "$1" in *"touch it"*) echo more >> a.txt ;; esac
say done
sleep 120
"#;

fn sandbox(name: &str) -> (Sandbox, PathBuf) {
    let sandbox = Sandbox::new(name);
    let root = sandbox.root.clone();
    let agents = root.join("config/twyx/agents");
    std::fs::create_dir_all(&agents).unwrap();
    // On Linux, nc waits for the daemon to hang up, which it never does.
    let ask = format!(
        "#!/bin/sh\n{{ echo '{{\"id\":0,\"method\":\"hello\",\"params\":{{\"version\":{}}}}}'; echo \"$1\"; sleep 1; }} | nc -U '{}' &\nsleep 2\nkill $! 2>/dev/null\n",
        api::VERSION,
        sandbox.socket().display()
    );
    let script = REVIEWER
        .replace("\"$TWYX-ask\"", &format!("'{}/ask'", root.display()))
        .replace("\"$TWYX\"", &format!("'{}'", env!("CARGO_BIN_EXE_twyx")))
        .replace("$DIR", &root.to_string_lossy());
    for (name, text) in [("ask", ask), ("critic", script)] {
        std::fs::write(root.join(name), text).unwrap();
        std::fs::set_permissions(root.join(name), std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    std::fs::write(
        agents.join("critic.toml"),
        format!(
            "title = \"Critic\"\nprocesses = [\"critic\"]\ncommand = [\"{0}\"]\nlaunch_with_prompt = [\"{0}\", \"{{prompt}}\"]\nreports_state = true\n",
            root.join("critic").display()
        ),
    )
    .unwrap();
    (sandbox, root)
}

fn worktree(client: &mut Client, path: &Path) -> u64 {
    let path = path.to_string_lossy().into_owned();
    client
        .send(&ToDaemon::Open {
            path: path.clone(),
            switch: false,
        })
        .unwrap();
    client.expect("the open", |message| match message {
        FromDaemon::Opened { .. } => Some(()),
        _ => None,
    });
    client.send(&ToDaemon::Overview { refresh: true }).unwrap();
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

fn notes(client: &mut Client) -> Vec<NoteInfo> {
    client.expect("the notes", |message| match message {
        FromDaemon::Notes { notes, .. } => Some(notes.clone()),
        _ => None,
    })
}

/// Starts a reviewer and waits for the inbox item of its end.
fn review(client: &mut Client, worktree: u64, line: &str) -> ReviewItem {
    client
        .send(&ToDaemon::StartReviewer {
            worktree,
            agent: "critic".to_owned(),
            line: line.to_owned(),
        })
        .unwrap();
    let pane = client.expect("the reviewer", |message| match message {
        FromDaemon::ReviewerStarted { pane, .. } => Some(*pane),
        _ => None,
    });
    client.wait_until("the end of the review", |client| {
        client
            .inbox
            .iter()
            .any(|item| item.pane == Some(pane) && item.review.is_some())
    });
    let items: Vec<_> = client
        .inbox
        .iter()
        .filter(|item| item.pane == Some(pane))
        .collect();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].reason, Reason::Review);
    items[0].review.clone().unwrap()
}

#[test]
fn a_reviewers_findings_are_its_own_and_only_the_user_decides_on_them() {
    let (mut sandbox, root) = sandbox("reviewer");
    sandbox.start();
    let main = repo(&sandbox, "app");
    git(&main, &["checkout", "--quiet", "-b", "work"]);
    std::fs::write(main.join("a.txt"), "one\ntwo\nthree\n").unwrap();
    let mut client = sandbox.connect(80, 24);
    client.send(&ToDaemon::WatchOverview).unwrap();
    let worktree = worktree(&mut client, &main);
    std::fs::write(root.join("worktree"), worktree.to_string()).unwrap();

    client
        .send(&ToDaemon::AddNote {
            worktree,
            path: "a.txt".to_owned(),
            lines: (1, 1),
            body: "mine".to_owned(),
        })
        .unwrap();
    let mine = notes(&mut client);
    assert_eq!((mine[0].state, &mine[0].agent), (NoteState::Open, &None));

    let first = review(&mut client, worktree, "Look at the words.");
    let log = std::fs::read_to_string(root.join("log")).unwrap();
    assert_eq!((first.findings, first.changed), (2, false), "{log}");
    assert!(log.contains("no change since the base"), "{log}");
    assert!(log.contains("no lines 9-9: it has 3"), "{log}");
    let prompt = std::fs::read_to_string(root.join("prompt")).unwrap();
    assert!(prompt.contains("- a.txt\n") && prompt.ends_with("\n\nLook at the words."));
    for file in ["kept", "marked"] {
        let answer = std::fs::read_to_string(root.join(file)).unwrap();
        assert!(answer.contains("not critic's in pane"), "{answer}");
    }

    client.send(&ToDaemon::Notes { worktree }).unwrap();
    let found: Vec<NoteInfo> = notes(&mut client)
        .into_iter()
        .filter(|note| note.agent.is_some())
        .collect();
    assert_eq!(found.len(), 2, "a repeated finding is one note: {found:?}");
    assert!(found.iter().all(|note| {
        note.state == NoteState::Proposed && note.agent.as_ref().unwrap().kind == "critic"
    }));
    for (note, decision) in [
        (&found[0], NoteDecision::Dismiss),
        (
            &found[1],
            NoteDecision::Edit("the case is missing".to_owned()),
        ),
    ] {
        client
            .send(&ToDaemon::DecideNote {
                note: note.note,
                decision,
            })
            .unwrap();
        notes(&mut client);
    }

    // A second pass repeats both, and the source changes under it. Neither
    // the dismissed one nor the edited one comes back.
    let second = review(&mut client, worktree, "touch it");
    assert!(second.changed);
    client.send(&ToDaemon::Notes { worktree }).unwrap();
    let left: Vec<(String, NoteState)> = notes(&mut client)
        .into_iter()
        .map(|note| (note.body, note.state))
        .collect();
    assert_eq!(
        left,
        [
            ("mine".to_owned(), NoteState::Open),
            ("the case is missing".to_owned(), NoteState::Open),
        ]
    );

    // Only what the user wrote or kept goes to an agent.
    let shell = client
        .panes
        .values()
        .find(|pane| pane.state == PaneState::Running)
        .map(|pane| pane.pane)
        .unwrap();
    client
        .send(&ToDaemon::SendNotes {
            worktree,
            pane: shell,
        })
        .unwrap();
    let text = client.expect("the text on the clipboard", |message| match message {
        FromDaemon::Clipboard { text, .. } => Some(text.clone()),
        _ => None,
    });
    assert!(text.contains("mine") && text.contains("the case is missing"));
    assert!(!text.contains("wrong word"));
}
