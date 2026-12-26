//! Agent sessions end to end: fake agents in real panes, their kinds from
//! user rule files, and their state from the screen, the terminal and
//! `twyx notify`.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use twyx_core::agent::{AgentState, Need, Source};
use twyx_core::inbox::Reason;
use twyx_core::layout::Axis;
use twyx_core::theme::AgentState as Mark;
use twyx_protocol::client::{InboxItem, Launch, PaneState, Place, ToDaemon};
use twyx_protocol::input::{InputEvent, KeyCode, KeyEvent, Modifiers};

mod support;

use support::{Client, Sandbox, new_pane_at, sh};

/// A fake agent that answers each line it reads. `TWYX` is the binary its
/// `notify` lines run. `hook-` lines report as a hook does, with the
/// session on stdin. `posttool-` lines report an event, then a tool that
/// ran, as Claude Code's post-tool hook of integration version 2 does.
/// `nest-` lines run the agent again as a tool, through a shell, and that
/// run reports as a hook does with its own session. `cd-` lines change its
/// directory, and `pwd` prints it. `say-` lines report a state on the
/// terminal with OSC 7501.
const FAKE_AGENT: &str = r#"#!/bin/sh
if [ "$1" = --nested ]; then
  printf '{"session_id":"s-99"}' |
    "TWYX" notify "$2" --agent fakeagent --session-from-stdin session_id
  exit 0
fi
[ "$1" = --resume ] && printf 'resumed %s\n' "$2"
printf 'fake agent ready\n> '
while IFS= read -r line; do
  case "$line" in
    work) printf 'Working on it\n' ;;
    ask) printf 'Allow this? [y/n]\n' ;;
    busyask) "TWYX" notify working --agent fakeagent; sleep 1; printf 'Allow this? [y/n]\n' ;;
    notify-*) "TWYX" notify "${line#notify-}" --agent fakeagent ;;
    hook-*) printf '{"session_id":"s-42"}' |
      "TWYX" notify "${line#hook-}" --agent fakeagent --session-from-stdin session_id ;;
    posttool-*) "TWYX" notify "${line#posttool-}" --agent fakeagent
      printf '{"session_id":"s-42","hook_event_name":"PostToolUse"}' |
        "TWYX" notify working --agent fakeagent --session-from-stdin session_id
      printf 'TOOL RAN\n' ;;
    nest-*) "TWYX" notify working --agent fakeagent
      sh -c "'$0' --nested '${line#nest-}'; true"
      printf 'NESTED RAN\n' ;;
    say-*) printf '\033]7501;state=%s\033\\' "${line#say-}" ;;
    cd-*) cd "${line#cd-}" ;;
    pwd) pwd ;;
    quit) exit 0 ;;
  esac
  printf '> '
done
"#;

const FAKE_RULES: &str = r#"title = "Fake agent"
processes = ["fakeagent"]
command = ["fakeagent"]
resume = ["AGENT", "--resume", "{session}"]

[[screen]]
name = "question"
state = "awaiting-approval"
rows = 2
all = ['Allow this\? \[y/n\]']

[[screen]]
name = "busy"
state = "working"
rows = 2
all = ['^Working on it']

[[screen]]
name = "prompt"
state = "awaiting-prompt"
rows = 1
all = ['^>$']
"#;

fn install(sandbox: &Sandbox, kind: &str, rules: &str, script: &str) -> PathBuf {
    let agents = sandbox.root.join("config/twyx/agents");
    std::fs::create_dir_all(&agents).expect("create the agents directory");
    let bin = sandbox.root.join("bin");
    std::fs::create_dir_all(&bin).expect("create bin");
    let path = bin.join(kind);
    std::fs::write(
        agents.join(format!("{kind}.toml")),
        rules.replace("AGENT", &path.to_string_lossy()),
    )
    .expect("write the rule file");
    std::fs::write(&path, script.replace("TWYX", env!("CARGO_BIN_EXE_twyx")))
        .expect("write the agent");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    path
}

fn start(sandbox: &Sandbox, client: &mut Client, agent: &Path) -> u64 {
    new_pane_at(
        client,
        &sandbox.cwd(),
        Launch::Command(vec![agent.to_string_lossy().into_owned()]),
        Place::Split(Axis::Row),
    )
}

fn agent_of(client: &Client, pane: u64) -> Option<(String, AgentState, Source)> {
    let agent = client.panes.get(&pane)?.agent.as_ref()?;
    Some((agent.kind.clone(), agent.state, agent.source))
}

fn wait_for_state(client: &mut Client, pane: u64, state: AgentState, source: Source) {
    client.wait_until(
        &format!("{} from {}", state.name(), source.name()),
        |client| {
            agent_of(client, pane).is_some_and(|(_, seen, from)| seen == state && from == source)
        },
    );
}

fn pane_list(sandbox: &Sandbox) -> String {
    let output = sandbox
        .command(&["pane", "list"])
        .stdout(Stdio::piped())
        .output()
        .expect("run twyx pane list");
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[test]
fn an_agent_session_starts_with_its_process_follows_its_screen_and_ends_with_it() {
    let mut sandbox = Sandbox::new("ascreen");
    let agent = install(&sandbox, "fakeagent", FAKE_RULES, FAKE_AGENT);
    sandbox.start();
    let mut client = sandbox.connect(60, 10);
    let pane = start(&sandbox, &mut client, &agent);

    wait_for_state(
        &mut client,
        pane,
        AgentState::AwaitingPrompt,
        Source::Screen,
    );
    assert_eq!(agent_of(&client, pane).unwrap().0, "fakeagent");

    client.type_text("work\r");
    wait_for_state(&mut client, pane, AgentState::Working, Source::Screen);
    client.type_text("ask\r");
    wait_for_state(
        &mut client,
        pane,
        AgentState::AwaitingApproval,
        Source::Screen,
    );
    client.type_text("y\r");
    wait_for_state(
        &mut client,
        pane,
        AgentState::AwaitingPrompt,
        Source::Screen,
    );

    client.type_text("quit\r");
    client.wait_until("the session to end with the process", |client| {
        client
            .panes
            .get(&pane)
            .is_some_and(|info| info.agent.is_none())
    });
}

#[test]
fn an_agent_that_a_shell_execs_starts_a_session_in_the_same_process() {
    let mut sandbox = Sandbox::new("aexec");
    let agent = install(&sandbox, "fakeagent", FAKE_RULES, FAKE_AGENT);
    sandbox.start();
    let mut client = sandbox.connect(60, 10);
    // The shell is the foreground process first; exec keeps its pid.
    let pane = new_pane_at(
        &mut client,
        &sandbox.cwd(),
        sh(&format!("sleep 1; exec '{}'", agent.display())),
        Place::Split(Axis::Row),
    );
    wait_for_state(
        &mut client,
        pane,
        AgentState::AwaitingPrompt,
        Source::Screen,
    );
    assert_eq!(agent_of(&client, pane).unwrap().0, "fakeagent");
}

#[test]
fn an_integration_outranks_the_screen_until_the_user_sends_a_key() {
    let mut sandbox = Sandbox::new("anotify");
    let agent = install(&sandbox, "fakeagent", FAKE_RULES, FAKE_AGENT);
    sandbox.start();
    let mut client = sandbox.connect(60, 10);
    let pane = start(&sandbox, &mut client, &agent);
    wait_for_state(
        &mut client,
        pane,
        AgentState::AwaitingPrompt,
        Source::Screen,
    );

    client.type_text("busyask\r");
    wait_for_state(&mut client, pane, AgentState::Working, Source::Integration);
    client.wait_for_text(pane, "Allow this?");
    // Past the screen's settle time, so the holder has read it.
    std::thread::sleep(Duration::from_secs(1));
    assert!(
        pane_list(&sandbox).contains("fakeagent working (integration)"),
        "the screen's approval overrode the integration: {}",
        pane_list(&sandbox)
    );

    // The user answered what the integration reported; the screen decides
    // until the integration reports again.
    client.type_text("n");
    wait_for_state(
        &mut client,
        pane,
        AgentState::AwaitingApproval,
        Source::Screen,
    );

    client.type_text("\rhook-awaiting-approval\r");
    wait_for_state(
        &mut client,
        pane,
        AgentState::AwaitingApproval,
        Source::Integration,
    );
    assert_eq!(
        client.panes[&pane]
            .agent
            .as_ref()
            .unwrap()
            .session
            .as_deref(),
        Some("s-42"),
        "the session reference from the hook's stdin"
    );
}

#[test]
fn after_a_host_restart_an_agent_pane_resumes_its_session() {
    let mut sandbox = Sandbox::new("aresume");
    let agent = install(&sandbox, "fakeagent", FAKE_RULES, FAKE_AGENT);
    sandbox.start();
    let mut client = sandbox.connect(60, 10);
    let pane = start(&sandbox, &mut client, &agent);
    wait_for_state(
        &mut client,
        pane,
        AgentState::AwaitingPrompt,
        Source::Screen,
    );
    client.type_text("hook-session\r");
    client.wait_until("the session reference", |client| {
        client.panes[&pane]
            .agent
            .as_ref()
            .is_some_and(|agent| agent.session.as_deref() == Some("s-42"))
    });
    drop(client);

    // A host restart ends the daemon, the holder and the agent.
    sandbox.kill();
    let socket = sandbox.root.join("run/twyx/panes").join(format!(
        "{}.sock",
        twyx_core::pane::PaneId::from_raw(pane).stem()
    ));
    for process in [socket.as_path(), agent.as_path()] {
        let _ = std::process::Command::new("pkill")
            .args(["-9", "-f"])
            .arg(process)
            .status();
    }
    sandbox.start();
    let mut client = sandbox.connect(60, 10);
    client.wait_until("the ended pane to offer Resume", |client| {
        client
            .panes
            .get(&pane)
            .is_some_and(|info| info.resume.as_deref() == Some("fakeagent"))
    });
    assert_eq!(client.panes[&pane].state, PaneState::Lost);
    assert!(
        client.panes[&pane].agent.is_none(),
        "nothing runs without a user action"
    );

    client
        .send(&ToDaemon::Resume { panes: vec![pane] })
        .expect("resume");
    client.wait_until("a new pane in the leaf", |client| {
        !client.panes.contains_key(&pane) && client.panes.len() == 1
    });
    let resumed = *client.panes.keys().next().unwrap();
    client.wait_for_text(resumed, "resumed s-42");
    client.wait_until("the resumed session to keep its reference", |client| {
        client.panes[&resumed].agent.as_ref().is_some_and(|agent| {
            agent.kind == "fakeagent" && agent.session.as_deref() == Some("s-42")
        })
    });
}

/// Ends the daemon, the pane's holder and the agent, as a host restart
/// does.
fn restart_host(sandbox: &mut Sandbox, pane: u64, agent: &Path) {
    sandbox.kill();
    let socket = sandbox.root.join("run/twyx/panes").join(format!(
        "{}.sock",
        twyx_core::pane::PaneId::from_raw(pane).stem()
    ));
    for process in [socket.as_path(), agent] {
        let _ = std::process::Command::new("pkill")
            .args(["-9", "-f"])
            .arg(process)
            .status();
    }
    sandbox.start();
}

#[test]
fn with_the_setting_on_an_agent_resumes_by_itself_where_it_ran_and_leaves_a_shell() {
    let mut sandbox = Sandbox::new("aautoresume");
    let agent = install(&sandbox, "fakeagent", FAKE_RULES, FAKE_AGENT);
    std::fs::write(
        sandbox.root.join("config/twyx/config.toml"),
        "[agents]\nresume-after-restart = true\n",
    )
    .expect("write the config");
    let deep = sandbox.root.join("deep");
    std::fs::create_dir_all(&deep).expect("create a directory");
    let deep = deep.canonicalize().expect("a real path");
    let deep = deep.to_string_lossy().into_owned();
    sandbox.start();
    let mut client = sandbox.connect(60, 10);
    let pane = start(&sandbox, &mut client, &agent);
    wait_for_state(
        &mut client,
        pane,
        AgentState::AwaitingPrompt,
        Source::Screen,
    );
    client.type_text("hook-session\r");
    client.wait_until("the session reference", |client| {
        client.panes[&pane]
            .agent
            .as_ref()
            .is_some_and(|agent| agent.session.as_deref() == Some("s-42"))
    });
    // The agent moves away from where its pane started; the daemon looks
    // for its directory once a second.
    client.type_text(&format!("cd-{deep}\r"));
    std::thread::sleep(Duration::from_millis(2_500));
    drop(client);

    restart_host(&mut sandbox, pane, &agent);
    let mut client = sandbox.connect(100, 24);
    // Nobody asks: the agent resumes by itself, in its leaf.
    client.wait_until("a resumed pane in the leaf", |client| {
        !client.panes.contains_key(&pane) && client.panes.len() == 1
    });
    let resumed = *client.panes.keys().next().unwrap();
    client.wait_for_text(resumed, "resumed s-42");
    assert_eq!(client.panes[&resumed].cwd, deep, "where the agent last ran");
    client.wait_until("the resumed session", |client| {
        client.panes[&resumed]
            .agent
            .as_ref()
            .is_some_and(|agent| agent.kind == "fakeagent")
    });
    client.type_text("pwd\r");
    client.wait_for_wrapped(resumed, &deep);

    // When the agent ends, a shell takes its place there, its output above.
    client.type_text("quit\r");
    client.wait_until("a shell in the leaf", |client| {
        !client.panes.contains_key(&resumed)
            && client.panes.len() == 1
            && client
                .panes
                .values()
                .all(|info| info.launch == Launch::Shell && info.state == PaneState::Running)
    });
    let shell = *client.panes.keys().next().unwrap();
    assert_eq!(client.panes[&shell].cwd, deep);
    client.wait_for_text(shell, "resumed s-42");
    client.type_text("echo shell-in-$PWD\r");
    client.wait_for_wrapped(shell, &format!("shell-in-{deep}"));
}

#[test]
fn a_resumed_agent_by_hand_also_leaves_a_shell_when_it_ends() {
    let mut sandbox = Sandbox::new("aresumeshell");
    let agent = install(&sandbox, "fakeagent", FAKE_RULES, FAKE_AGENT);
    sandbox.start();
    let mut client = sandbox.connect(60, 10);
    let pane = start(&sandbox, &mut client, &agent);
    wait_for_state(
        &mut client,
        pane,
        AgentState::AwaitingPrompt,
        Source::Screen,
    );
    client.type_text("hook-session\r");
    client.wait_until("the session reference", |client| {
        client.panes[&pane]
            .agent
            .as_ref()
            .is_some_and(|agent| agent.session.as_deref() == Some("s-42"))
    });
    drop(client);
    restart_host(&mut sandbox, pane, &agent);

    // The setting is off: the pane waits for the user.
    let mut client = sandbox.connect(60, 10);
    client.wait_until("the ended pane to offer Resume", |client| {
        client
            .panes
            .get(&pane)
            .is_some_and(|info| info.resume.as_deref() == Some("fakeagent"))
    });
    assert_eq!(client.panes[&pane].state, PaneState::Lost);

    client
        .send(&ToDaemon::Resume { panes: vec![pane] })
        .expect("resume");
    client.wait_until("a new pane in the leaf", |client| {
        !client.panes.contains_key(&pane) && client.panes.len() == 1
    });
    let resumed = *client.panes.keys().next().unwrap();
    client.wait_for_text(resumed, "resumed s-42");
    client.wait_until("the resumed session", |client| {
        client.panes[&resumed].agent.is_some()
    });
    client.type_text("quit\r");
    client.wait_until("a shell in the leaf", |client| {
        !client.panes.contains_key(&resumed)
            && client.panes.len() == 1
            && client
                .panes
                .values()
                .all(|info| info.launch == Launch::Shell)
    });
}

#[test]
fn invariant_15_output_silence_never_sets_a_state_other_than_unknown() {
    let mut sandbox = Sandbox::new("aquiet");
    let rules =
        "title = \"Quiet agent\"\nprocesses = [\"quietagent\"]\ncommand = [\"quietagent\"]\n";
    // A prompt mark once the session has started, then nothing at all.
    let script = "#!/bin/sh\nsleep 2\nprintf '\\033]133;C\\007'\nwhile :; do sleep 1; done\n";
    let agent = install(&sandbox, "quietagent", rules, script);
    sandbox.start();
    let mut client = sandbox.connect(60, 10);
    let pane = start(&sandbox, &mut client, &agent);

    client.wait_until("the session to start", |client| {
        agent_of(client, pane).is_some()
    });
    assert_eq!(
        agent_of(&client, pane).map(|(_, state, source)| (state, source)),
        Some((AgentState::Unknown, Source::Process))
    );

    wait_for_state(&mut client, pane, AgentState::Working, Source::Terminal);
    std::thread::sleep(Duration::from_secs(4));
    assert!(
        pane_list(&sandbox).contains("quietagent working (terminal)"),
        "silence changed the state: {}",
        pane_list(&sandbox)
    );
}

fn item(client: &Client, pane: u64) -> Option<(InboxItem, Option<Mark>)> {
    client
        .inbox
        .iter()
        .find(|item| item.pane == Some(pane))
        .map(|item| (item.clone(), item.mark))
}

#[test]
fn an_inbox_item_is_read_once_its_pane_comes_into_view_in_a_focused_client() {
    let mut sandbox = Sandbox::new("ainbox");
    let agent = install(&sandbox, "fakeagent", FAKE_RULES, FAKE_AGENT);
    sandbox.start();
    let mut client = sandbox.connect(60, 10);
    client.send(&ToDaemon::WatchOverview).expect("watch");
    let pane = start(&sandbox, &mut client, &agent);
    wait_for_state(
        &mut client,
        pane,
        AgentState::AwaitingPrompt,
        Source::Screen,
    );

    // In view in a focused client: seen as it appears.
    client.type_text("ask\r");
    client.wait_until("an approval item, read", |client| {
        item(client, pane).is_some_and(|(item, mark)| {
            item.reason == Reason::NeedsApproval && item.read && mark == Some(Mark::NeedsApproval)
        })
    });

    // The client loses focus; the finished turn waits for the user.
    client
        .send(&ToDaemon::Input(InputEvent::Focus(false)))
        .expect("focus out");
    client.type_text("work\r");
    wait_for_state(&mut client, pane, AgentState::Working, Source::Screen);
    client.type_text("\r");
    client.wait_until("a finished turn, unread and done", |client| {
        item(client, pane).is_some_and(|(item, mark)| {
            item.reason == Reason::TurnFinished && !item.read && mark == Some(Mark::Done)
        })
    });
    assert_eq!(client.inbox.len(), 1, "one item per pane");

    client
        .send(&ToDaemon::Input(InputEvent::Focus(true)))
        .expect("focus in");
    client.wait_until("the item read, the pane idle", |client| {
        item(client, pane).is_some_and(|(item, mark)| item.read && mark == Some(Mark::Idle))
    });

    let id = client.inbox[0].item;
    client
        .send(&ToDaemon::MarkUnread { item: id })
        .expect("mark unread");
    client.wait_until("unread again, while the pane stays in view", |client| {
        item(client, pane).is_some_and(|(item, mark)| !item.read && mark == Some(Mark::Done))
    });
    client
        .send(&ToDaemon::Dismiss { item: id })
        .expect("dismiss");
    client.wait_until("no item", |client| client.inbox.is_empty());
}

#[test]
fn invariant_23_a_notification_never_fires_for_a_pane_in_view_in_a_focused_client() {
    let mut sandbox = Sandbox::new("anotice");
    let agent = install(&sandbox, "fakeagent", FAKE_RULES, FAKE_AGENT);
    sandbox.start();
    let mut client = sandbox.connect(60, 10);
    client.send(&ToDaemon::WatchOverview).expect("watch");
    let pane = start(&sandbox, &mut client, &agent);
    wait_for_state(
        &mut client,
        pane,
        AgentState::AwaitingPrompt,
        Source::Screen,
    );

    client.type_text("ask\r");
    client.wait_until("an approval item, read", |client| {
        item(client, pane).is_some_and(|(item, _)| item.read)
    });
    assert!(client.notices.is_empty(), "notified: {:?}", client.notices);

    // Out of focus, the same pane notifies, with the sound the default
    // config gives an approval.
    client
        .send(&ToDaemon::Input(InputEvent::Focus(false)))
        .expect("focus out");
    client.type_text("y\r");
    wait_for_state(
        &mut client,
        pane,
        AgentState::AwaitingPrompt,
        Source::Screen,
    );
    client.type_text("ask\r");
    client.wait_until("a notification", |client| !client.notices.is_empty());
    assert_eq!(
        client.notices,
        vec![("fakeagent needs approval · default".to_owned(), true)]
    );
}

/// The pane's agent's state, source and session reference.
fn reported(client: &Client, pane: u64) -> (AgentState, Source, Option<String>) {
    let agent = client.panes[&pane]
        .agent
        .as_ref()
        .expect("an agent session");
    (agent.state, agent.source, agent.session.clone())
}

#[test]
fn a_tool_that_ran_means_working_only_after_an_approval() {
    let mut sandbox = Sandbox::new("aposttool");
    let agent = install(&sandbox, "fakeagent", FAKE_RULES, FAKE_AGENT);
    sandbox.start();
    let mut client = sandbox.connect(60, 10);
    let pane = start(&sandbox, &mut client, &agent);
    wait_for_state(
        &mut client,
        pane,
        AgentState::AwaitingPrompt,
        Source::Screen,
    );
    client.type_text("hook-session\r");
    client.wait_until("the session reference", |c| {
        reported(c, pane).2.as_deref() == Some("s-42")
    });

    // A late post-tool hook after the turn ended, as from a subagent.
    client.type_text("posttool-turn-finished\r");
    client.wait_for_text(pane, "TOOL RAN");
    assert_eq!(
        reported(&client, pane),
        (
            AgentState::AwaitingPrompt,
            Source::Integration,
            Some("s-42".to_owned())
        ),
        "the finished turn stays finished"
    );

    // The tool ran because the user granted the approval.
    client.type_text("posttool-awaiting-approval\r");
    wait_for_state(&mut client, pane, AgentState::Working, Source::Integration);
}

#[test]
fn an_agent_the_panes_agent_runs_as_a_tool_reports_nothing_for_the_pane() {
    let mut sandbox = Sandbox::new("anested");
    let agent = install(&sandbox, "fakeagent", FAKE_RULES, FAKE_AGENT);
    sandbox.start();
    let mut client = sandbox.connect(60, 10);
    client.send(&ToDaemon::WatchOverview).expect("watch");
    let pane = start(&sandbox, &mut client, &agent);
    wait_for_state(
        &mut client,
        pane,
        AgentState::AwaitingPrompt,
        Source::Screen,
    );
    client.type_text("hook-session\r");
    client.wait_until("the session reference", |c| {
        reported(c, pane).2.as_deref() == Some("s-42")
    });

    client.type_text("nest-turn-finished\r");
    client.wait_for_text(pane, "NESTED RAN");
    assert_eq!(
        reported(&client, pane),
        (
            AgentState::Working,
            Source::Integration,
            Some("s-42".to_owned())
        ),
        "the nested run's end and session are not the pane's"
    );
    assert!(
        !client
            .inbox
            .iter()
            .any(|item| item.pane == Some(pane) && item.reason == Reason::TurnFinished),
        "{:?}",
        client.inbox
    );

    // The pane's own agent still reports.
    client.type_text("hook-turn-finished\r");
    wait_for_state(
        &mut client,
        pane,
        AgentState::AwaitingPrompt,
        Source::Integration,
    );
}

#[test]
fn an_agents_own_word_decides_its_state_over_its_screen_and_its_hooks() {
    let mut sandbox = Sandbox::new("aprogram");
    let agent = install(&sandbox, "fakeagent", FAKE_RULES, FAKE_AGENT);
    sandbox.start();
    let mut client = sandbox.connect(60, 10);
    client.send(&ToDaemon::WatchOverview).expect("watch");
    let pane = start(&sandbox, &mut client, &agent);
    wait_for_state(
        &mut client,
        pane,
        AgentState::AwaitingPrompt,
        Source::Screen,
    );
    client
        .send(&ToDaemon::Input(InputEvent::Focus(false)))
        .expect("focus out");

    client.type_text("say-working\r");
    wait_for_state(&mut client, pane, AgentState::Working, Source::Program);
    client.type_text("hook-turn-finished\r");
    client.wait_until("the session reference", |c| {
        reported(c, pane).2.as_deref() == Some("s-42")
    });
    assert_eq!(reported(&client, pane).0, AgentState::Working);

    // "Which db?", from a helper of the agent.
    client.type_text("say-blocked:kind=question:id=w/1:msg=V2hpY2ggZGI/\r");
    client.wait_until("the question in the inbox", |client| {
        item(client, pane).is_some_and(|(item, mark)| {
            item.reason == Reason::NeedsApproval
                && mark == Some(Mark::NeedsAnswer)
                && item.message.as_deref() == Some("Which db?")
        })
    });
    let info = client.panes[&pane].agent.clone().expect("an agent");
    assert_eq!(info.need, Some(Need::Answer));
    client.wait_until("a notification", |client| !client.notices.is_empty());
    assert_eq!(
        client.notices,
        vec![(
            "fakeagent needs answer · default: Which db?".to_owned(),
            true
        )]
    );

    // The daemon goes; the next one hears it all again, and the user not.
    client.type_text("say-clear:id=w\r");
    wait_for_state(&mut client, pane, AgentState::Working, Source::Program);
    let created = client.inbox[0].created_ms;
    drop(client);
    sandbox.kill();
    sandbox.start();
    let mut client = sandbox.connect(60, 10);
    client.send(&ToDaemon::WatchOverview).expect("watch");
    wait_for_state(&mut client, pane, AgentState::Working, Source::Program);
    client.wait_until("the inbox", |client| !client.inbox.is_empty());
    assert_eq!(client.inbox[0].created_ms, created);

    client
        .send(&ToDaemon::Input(InputEvent::Focus(false)))
        .expect("focus out");
    client.type_text("say-error:msg=UmF0ZSBsaW1pdA==\r");
    client.wait_until("a failed item", |client| {
        item(client, pane).is_some_and(|(item, mark)| {
            item.reason == Reason::Failed
                && mark == Some(Mark::Failed)
                && item.message.as_deref() == Some("Rate limit")
        })
    });
    assert_eq!(reported(&client, pane).0, AgentState::AwaitingPrompt);
}

#[test]
fn a_program_that_is_no_agent_raises_an_item_until_its_process_ends() {
    let mut sandbox = Sandbox::new("aplain");
    sandbox.start();
    let mut client = sandbox.connect(60, 10);
    client.send(&ToDaemon::WatchOverview).expect("watch");
    let pane = new_pane_at(
        &mut client,
        &sandbox.cwd(),
        Launch::Command(vec!["/bin/sh".to_owned(), "-i".to_owned()]),
        Place::Split(Axis::Row),
    );
    client
        .send(&ToDaemon::Input(InputEvent::Focus(false)))
        .expect("focus out");
    client.type_text(
        "printf '\\033]7501;state=blocked:kind=permission:msg=QXBwbHk/\\033\\134'; sleep 60\r",
    );
    client.wait_until("the request in the inbox", |client| {
        item(client, pane).is_some_and(|(item, mark)| {
            mark == Some(Mark::NeedsApproval) && item.message.as_deref() == Some("Apply?")
        })
    });
    // It waits as long as its process does.
    std::thread::sleep(Duration::from_millis(1500));
    client.send(&ToDaemon::Inbox).expect("ask for the inbox");
    client.wait_until("the inbox", |client| !client.inbox.is_empty());
    assert_eq!(
        item(&client, pane).map(|(_, mark)| mark),
        Some(Some(Mark::NeedsApproval))
    );
    client
        .send(&ToDaemon::Input(InputEvent::Key(KeyEvent::press(
            KeyCode::Char('c'),
            Modifiers::CTRL,
        ))))
        .expect("interrupt");
    client.wait_until("the item says it no longer waits", |client| {
        item(client, pane).is_some_and(|(item, mark)| {
            mark.is_none()
                && item.message.is_none()
                && twyx_protocol::lists::state(&item) == "no longer waits"
        })
    });
}

#[test]
fn a_pane_answers_the_state_query_and_a_wait_ends_at_the_state() {
    let mut sandbox = Sandbox::new("awaitstate");
    let agent = install(&sandbox, "fakeagent", FAKE_RULES, FAKE_AGENT);
    sandbox.start();
    let mut client = sandbox.connect(80, 10);
    let asker = new_pane_at(
        &mut client,
        &sandbox.cwd(),
        sh(
            "stty -echo -icanon; printf '\\033]7501;?\\033\\134'; dd bs=1 count=12 2>/dev/null | od -c | head -1; sleep 60",
        ),
        Place::NewTab,
    );
    client.wait_for_text(asker, "]   7   5   0   1   ;   ?");

    let pane = start(&sandbox, &mut client, &agent);
    client.type_text("say-working\r");
    wait_for_state(&mut client, pane, AgentState::Working, Source::Program);
    let waiting = sandbox
        .command(&[
            "pane",
            "wait",
            &pane.to_string(),
            "--state",
            "awaiting-prompt",
        ])
        .stdout(Stdio::piped())
        .spawn()
        .expect("run twyx pane wait");
    std::thread::sleep(Duration::from_millis(500));
    client.type_text("say-done\r");
    let output = waiting.wait_with_output().expect("the wait ends");
    assert!(output.status.success());
    assert_eq!(output.stdout, b"awaiting-prompt\n");
}
