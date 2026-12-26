//! The daemon end to end: panes that outlive it, adoption, the size lease and
//! frame forwarding. Drives the real binaries.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use twyx_core::keys::CopyMotion;
use twyx_core::layout::{Axis, Side};
use twyx_protocol::client::{
    Closing, FromDaemon, Launch, MAJOR, MINOR, PaneState, Place, ServerHello, ToDaemon,
};
use twyx_protocol::holder::{CopyAction, PaneColours, SelectAction, SelectUnit, ToHolder};
use twyx_protocol::input::{InputEvent, KeyCode, KeyEvent, Modifiers};
use twyx_protocol::wire;

mod support;

use support::{Client, Sandbox, new_pane_at, sh};

fn new_pane(client: &mut Client, cwd: &str, script: &str) {
    client
        .send(&ToDaemon::NewPane {
            launch: Launch::Command(vec![
                "/bin/sh".to_owned(),
                "-c".to_owned(),
                script.to_owned(),
            ]),
            cwd: cwd.to_owned(),
            place: Place::Split(Axis::Row),
            history: true,
        })
        .expect("ask for a pane");
}

#[test]
fn invariant_1_a_pane_outlives_the_daemon_and_a_new_daemon_adopts_it() {
    let mut sandbox = Sandbox::new("adopt");
    sandbox.start();

    let mut client = sandbox.connect(40, 6);
    assert!(client.hello.panes.is_empty());
    new_pane(&mut client, &sandbox.cwd(), "printf 'hello'; exec sleep 8");

    let pane = client.wait_for_pane();
    client.wait_for_text(pane.pane, "hello");

    let first_pid = client.hello.pid;
    sandbox.kill();
    drop(client);

    sandbox.start();
    let mut client = sandbox.connect(40, 6);
    assert_ne!(client.hello.pid, first_pid, "the daemon restarted");
    assert_eq!(
        client.hello.panes.len(),
        1,
        "the pane was adopted; the daemon logged: {}",
        sandbox.daemon_log()
    );
    let adopted = client.hello.panes[0].pane;
    client.wait_for_text(adopted, "hello");

    client
        .send(&ToDaemon::KillPane { pane: adopted })
        .expect("close the pane");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        client.pump();
        if let Some(info) = client.panes.get(&adopted)
            && info.state != PaneState::Running
        {
            break;
        }
        assert!(Instant::now() < deadline, "the pane never ended");
    }
}

#[test]
fn input_reaches_an_adopted_pane() {
    let mut sandbox = Sandbox::new("input");
    sandbox.start();
    let mut client = sandbox.connect(40, 6);
    new_pane(&mut client, &sandbox.cwd(), "exec cat");
    client.wait_for_pane();

    sandbox.kill();
    drop(client);
    sandbox.start();
    let mut client = sandbox.connect(40, 6);
    let adopted = client.hello.panes[0].pane;

    for ch in "typed-after-adoption".chars() {
        client
            .send(&ToDaemon::Input(InputEvent::Key(KeyEvent::press(
                KeyCode::Char(ch),
                Modifiers::empty(),
            ))))
            .expect("send input");
    }
    client.wait_for_text(adopted, "typed-after-adoption");
}

#[test]
fn invariant_3_only_the_leaseholder_sets_the_pane_size() {
    let mut sandbox = Sandbox::new("lease");
    sandbox.start();

    let mut first = sandbox.connect(40, 6);
    new_pane(&mut first, &sandbox.cwd(), "exec sleep 8");
    let pane = first.wait_for_pane().pane;
    let first_id = first.hello.client;

    let mut second = sandbox.connect(60, 10);
    let second_id = second.hello.client;
    second.wait_for_lease(Some(first_id));

    // Input from another client takes the lease before the input reaches the
    // pane, and with it the size.
    second
        .send(&ToDaemon::Input(InputEvent::Key(KeyEvent::press(
            KeyCode::Char('a'),
            Modifiers::empty(),
        ))))
        .expect("send input");
    first.wait_for_lease(Some(second_id));
    // One pane fills the tab inside its one-cell frame.
    second.wait_for_cols(pane, 58);

    // A resize from the client without the lease changes nothing.
    first
        .send(&ToDaemon::Resize { cols: 70, rows: 12 })
        .expect("send a resize");
    first
        .send(&ToDaemon::Snapshot { pane })
        .expect("ask for the screen");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        second.pump();
        if second.screen_size(pane).0 == 58 {
            break;
        }
        assert!(Instant::now() < deadline, "the pane never arrived");
    }
    assert_eq!(second.screen_size(pane), (58, 8));

    // A disconnect releases the lease to the remaining client, whose size now
    // applies.
    drop(second);
    first.wait_for_lease(Some(first_id));
    first.wait_for_cols(pane, 68);
}

#[test]
fn a_look_from_a_narrow_client_resizes_only_the_pane_it_shows() {
    let mut sandbox = Sandbox::new("one-pane");
    sandbox.start();
    let mut desk = sandbox.connect(160, 40);
    let left = new_pane_at(&mut desk, &sandbox.cwd(), sh("exec cat"), Place::NewTab);
    let right = new_pane_at(
        &mut desk,
        &sandbox.cwd(),
        sh("exec cat"),
        Place::Split(Axis::Row),
    );
    desk.wait_for_cols(left, 78);
    let (left_size, right_size) = (desk.size(left), desk.size(right));

    let mut phone = sandbox.connect(0, 0);
    phone
        .send(&ToDaemon::OnePane { cols: 46, rows: 20 })
        .expect("send the size");
    desk.wait_until("the phone's pane", |desk| {
        desk.size(right) == Some((46, 18))
    });
    assert_eq!(desk.size(left), left_size);

    phone
        .send(&ToDaemon::Focus { side: Side::Left })
        .expect("go to the other pane");
    desk.wait_until("the other pane", |desk| desk.size(left) == Some((46, 18)));
    desk.wait_until("the first pane's own size", |desk| {
        desk.size(right) == right_size
    });

    drop(phone);
    desk.wait_until("the desk as it was", |desk| desk.size(left) == left_size);
}

impl Client {
    fn tab_count(&self) -> usize {
        self.workspace
            .as_ref()
            .map_or(0, |workspace| workspace.tabs.len())
    }

    fn size(&self, pane: u64) -> Option<(u16, u16)> {
        self.panes.get(&pane).map(|info| (info.cols, info.rows))
    }
}

#[test]
fn a_split_sizes_every_pane_to_its_place_in_the_leaseholders_area() {
    let mut sandbox = Sandbox::new("split");
    sandbox.start();
    let mut client = sandbox.connect(81, 10);
    let cwd = sandbox.cwd();
    let left = new_pane_at(&mut client, &cwd, sh("exec cat"), Place::Split(Axis::Row));
    client.wait_until("one pane in its frame", |c| c.size(left) == Some((79, 8)));
    let right = new_pane_at(&mut client, &cwd, sh("exec cat"), Place::Split(Axis::Row));
    // 81 columns hold four rules, one blank and 76 inner columns, half each.
    client.wait_until("two panes side by side", |c| {
        c.size(left) == Some((38, 8)) && c.size(right) == Some((38, 8))
    });
    let below = new_pane_at(
        &mut client,
        &cwd,
        sh("exec cat"),
        Place::Split(Axis::Column),
    );
    // The right pane splits in two: 10 rows hold two boxes a blank apart and
    // 5 inner rows.
    client.wait_until("the right pane split", |c| {
        c.size(right) == Some((38, 3)) && c.size(below) == Some((38, 2))
    });
}

#[test]
fn each_client_has_its_own_focus_and_input_follows_it() {
    let mut sandbox = Sandbox::new("focus");
    sandbox.start();
    let mut first = sandbox.connect(80, 10);
    let cwd = sandbox.cwd();
    let left = new_pane_at(&mut first, &cwd, sh("exec cat"), Place::Split(Axis::Row));
    let right = new_pane_at(&mut first, &cwd, sh("exec cat"), Place::Split(Axis::Row));
    // The first client focused the pane it made last.
    let mut second = sandbox.connect(80, 10);
    second
        .send(&ToDaemon::Focus { side: Side::Left })
        .expect("focus left");
    second.type_text("from-second");
    first.type_text("from-first");
    first.wait_for_text(left, "from-second");
    first.wait_for_text(right, "from-first");
    assert!(!first.text(left).contains("from-first"));
}

#[test]
fn a_shell_pane_closes_with_its_shell_and_a_command_pane_stays_to_run_again() {
    let mut sandbox = Sandbox::new("exit");
    sandbox.start();
    let mut client = sandbox.connect(80, 10);
    let cwd = sandbox.cwd();
    let command = new_pane_at(
        &mut client,
        &cwd,
        sh("echo ran; read line; exit 3"),
        Place::Split(Axis::Row),
    );
    let shell = new_pane_at(&mut client, &cwd, Launch::Shell, Place::Split(Axis::Row));
    client.wait_until("the shell prompt", |c| c.panes.contains_key(&shell));
    client.type_text("exit\r");
    client.wait_until("the shell pane closed", |c| !c.panes.contains_key(&shell));
    assert_eq!(client.tab_count(), 1);

    client
        .send(&ToDaemon::FocusLeaf {
            leaf: client
                .workspace
                .as_ref()
                .and_then(|workspace| workspace.tabs[0].layout.leaves().first().cloned())
                .expect("a leaf")
                .id,
        })
        .expect("focus the command pane");
    client.wait_for_text(command, "ran");
    client.type_text("\r");
    client.wait_until("the command ended", |c| {
        c.panes.get(&command).map(|info| info.state.clone()) == Some(PaneState::Exited { code: 3 })
    });

    client
        .send(&ToDaemon::RunAgain { pane: command })
        .expect("run again");
    client.wait_until("the old pane replaced", |c| {
        !c.panes.contains_key(&command) && !c.panes.is_empty()
    });
    let again = *client.panes.keys().next().expect("the new pane");
    client.wait_for_text(again, "ran");
    client.wait_until("the same leaf shows the new pane", |c| {
        let leaves = c.workspace.as_ref().expect("a workspace").tabs[0]
            .layout
            .leaves();
        leaves.len() == 1 && leaves[0].terminal().map(|pane| pane.raw()) == Some(again)
    });
}

#[test]
fn tabs_open_rename_and_close_with_their_panes() {
    let mut sandbox = Sandbox::new("tabs");
    sandbox.start();
    let mut client = sandbox.connect(80, 10);
    let cwd = sandbox.cwd();
    let first = new_pane_at(&mut client, &cwd, sh("exec cat"), Place::Split(Axis::Row));
    let second = new_pane_at(&mut client, &cwd, sh("exec cat"), Place::NewTab);
    client.wait_until("two tabs, the new one shown", |c| {
        c.tab_count() == 2 && c.tab == Some(c.workspace.as_ref().unwrap().tabs[1].tab)
    });
    let tabs: Vec<u64> = client
        .workspace
        .as_ref()
        .unwrap()
        .tabs
        .iter()
        .map(|t| t.tab)
        .collect();

    client
        .send(&ToDaemon::RenameTab {
            tab: tabs[1],
            name: "logs".to_owned(),
        })
        .expect("rename");
    client.wait_until("the name", |c| {
        c.workspace.as_ref().unwrap().tabs[1].name == "logs"
    });

    client
        .send(&ToDaemon::CloseTab { tab: tabs[1] })
        .expect("close the tab");
    client.wait_until("one tab and its pane gone", |c| {
        c.tab_count() == 1 && !c.panes.contains_key(&second) && c.tab == Some(tabs[0])
    });
    assert!(client.panes.contains_key(&first));
}

impl Sandbox {
    fn panes_dir(&self) -> PathBuf {
        self.root.join("run/twyx/panes")
    }

    /// Kills one holder the way a crash or a reboot would.
    fn kill_holder(&self, pane: u64) {
        let socket = self.panes_dir().join(format!("{}.sock", stem(pane)));
        let status = Command::new("pkill")
            .args(["-9", "-f"])
            .arg(&socket)
            .status()
            .expect("run pkill");
        assert!(status.success(), "no holder for pane {pane}");
    }

    /// Sends a pane's holder a signal, such as `STOP` or `CONT`.
    fn signal_holder(&self, pane: u64, signal: &str) {
        let socket = self.panes_dir().join(format!("{}.sock", stem(pane)));
        let status = Command::new("pkill")
            .arg(format!("-{signal}"))
            .arg("-f")
            .arg(&socket)
            .status()
            .expect("run pkill");
        assert!(status.success(), "no holder for pane {pane}");
    }

    /// Starts a holder the daemon has no row for.
    fn stray_holder(&self, pane: u64) {
        let socket = self.panes_dir().join(format!("{}.sock", stem(pane)));
        let mut child = self
            .command(&[
                "holder",
                "--pane",
                &stem(pane),
                "--socket",
                &socket.to_string_lossy(),
                "--",
                "/bin/sh",
                "-c",
                "exec cat",
            ])
            .stderr(Stdio::null())
            .spawn()
            .expect("start a holder");
        let deadline = Instant::now() + Duration::from_secs(5);
        while !socket.exists() {
            assert!(Instant::now() < deadline, "the stray holder never listened");
            std::thread::sleep(Duration::from_millis(20));
        }
        // The sandbox ends it; this reaps it.
        std::thread::spawn(move || child.wait());
    }
}

fn stem(pane: u64) -> String {
    twyx_core::pane::PaneId::from_raw(pane).stem()
}

#[test]
fn invariant_8_after_a_daemon_start_running_means_a_live_holder_owned_by_one_pane() {
    let mut sandbox = Sandbox::new("inv8");
    sandbox.start();
    let mut client = sandbox.connect(80, 10);
    let cwd = sandbox.cwd();
    let live = new_pane_at(&mut client, &cwd, sh("exec cat"), Place::Split(Axis::Row));
    let crashed = new_pane_at(&mut client, &cwd, sh("exec cat"), Place::Split(Axis::Row));
    client.wait_until("both panes saved", |c| {
        c.workspace.as_ref().is_some_and(|w| {
            w.tabs
                .iter()
                .map(|t| t.layout.leaves().len())
                .sum::<usize>()
                == 2
        })
    });
    drop(client);
    sandbox.kill();
    sandbox.kill_holder(crashed);
    sandbox.stray_holder(999);

    sandbox.start();
    let mut client = sandbox.connect(80, 10);
    client.wait_until("the workspace", |c| c.workspace.is_some());
    let states: HashMap<u64, PaneState> = client
        .hello
        .panes
        .iter()
        .map(|info| (info.pane, info.state.clone()))
        .collect();
    assert_eq!(states.get(&live), Some(&PaneState::Running));
    assert_eq!(states.get(&crashed), Some(&PaneState::Lost));
    assert_eq!(states.get(&999), Some(&PaneState::Running));

    let workspace = client.workspace.clone().expect("a workspace");
    let mut shown: Vec<u64> = workspace
        .tabs
        .iter()
        .flat_map(|tab| tab.layout.leaves())
        .filter_map(|leaf| leaf.terminal().map(|pane| pane.raw()))
        .collect();
    shown.sort_unstable();
    let mut expected = vec![live, crashed, 999];
    expected.sort_unstable();
    assert_eq!(shown, expected, "every pane in exactly one leaf");
    let recovered = workspace
        .tabs
        .iter()
        .find(|tab| tab.name == "Recovered")
        .expect("a Recovered tab");
    assert_eq!(recovered.layout.leaves()[0].terminal().unwrap().raw(), 999);
}

#[test]
fn tabs_and_layouts_survive_a_host_restart_and_ended_panes_run_again() {
    let mut sandbox = Sandbox::new("reboot");
    sandbox.start();
    let mut client = sandbox.connect(80, 10);
    let cwd = sandbox.cwd();
    let left = new_pane_at(
        &mut client,
        &cwd,
        sh("echo left; exec cat"),
        Place::Split(Axis::Row),
    );
    let right = new_pane_at(
        &mut client,
        &cwd,
        sh("exec cat"),
        Place::Split(Axis::Column),
    );
    let logs = new_pane_at(&mut client, &cwd, sh("exec cat"), Place::NewTab);
    client.wait_until("two tabs", |c| c.tab_count() == 2);
    let logs_tab = client.workspace.as_ref().unwrap().tabs[1].tab;
    client
        .send(&ToDaemon::RenameTab {
            tab: logs_tab,
            name: "logs".to_owned(),
        })
        .expect("rename");
    client.wait_until("the name", |c| {
        c.workspace.as_ref().unwrap().tabs[1].name == "logs"
    });
    let before = client.workspace.clone().expect("a workspace");
    drop(client);

    // A host restart ends the daemon and every holder.
    sandbox.kill();
    for pane in [left, right, logs] {
        sandbox.kill_holder(pane);
    }
    sandbox.start();
    let mut client = sandbox.connect(80, 10);
    client.wait_until("the workspace", |c| c.workspace.is_some());
    let after = client.workspace.clone().expect("a workspace");
    assert_eq!(
        after
            .tabs
            .iter()
            .map(|t| (&t.name, &t.layout))
            .collect::<Vec<_>>(),
        before
            .tabs
            .iter()
            .map(|t| (&t.name, &t.layout))
            .collect::<Vec<_>>(),
    );
    for info in &client.hello.panes {
        assert_eq!(info.state, PaneState::Lost, "pane {}", info.pane);
    }
    assert!(client.panes[&left].cwd == cwd);

    client
        .send(&ToDaemon::RunAgain { pane: left })
        .expect("run again");
    client.wait_until("a new pane in the left leaf", |c| {
        !c.panes.contains_key(&left) && c.panes.len() == 3
    });
    let again = *client
        .panes
        .keys()
        .find(|pane| ![right, logs].contains(pane))
        .expect("the new pane");
    client.wait_for_text(again, "left");
}

#[test]
fn invariant_9_only_the_daemon_opens_the_database() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    for entry in std::fs::read_dir(&crates)
        .expect("list the crates")
        .flatten()
    {
        let manifest = entry.path().join("Cargo.toml");
        let Ok(text) = std::fs::read_to_string(&manifest) else {
            continue;
        };
        let name = entry.file_name().to_string_lossy().into_owned();
        assert_eq!(
            text.contains("rusqlite"),
            name == "twyx-daemon",
            "{name} and the SQLite dependency"
        );
    }
}

/// A daemon from another build: it greets every client, says how many other
/// interactive clients it has, and reports whether a client asked it to stop.
fn old_daemon(sandbox: &Sandbox, clients: u32) -> std::sync::mpsc::Receiver<bool> {
    use std::os::unix::net::UnixListener;
    let socket = sandbox.socket();
    let listener = UnixListener::bind(&socket).expect("listen as the old daemon");
    let (told, stopped) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { continue };
            let mut reader = BufReader::new(stream.try_clone().expect("clone"));
            let mut writer = stream;
            if reader
                .fill_buf()
                .ok()
                .and_then(|bytes| bytes.first().copied())
                == Some(b'{')
            {
                if old_api(&mut reader, &mut writer, clients, &socket) {
                    let _ = told.send(true);
                    return;
                }
                let _ = told.send(false);
                continue;
            }
            if !matches!(
                wire::read::<ToDaemon>(&mut reader),
                Ok(Some(ToDaemon::Hello(_)))
            ) {
                continue;
            }
            let _ = wire::write(
                &mut writer,
                &FromDaemon::Welcome(ServerHello {
                    major: MAJOR,
                    minor: MINOR,
                    build: "an-older-build".to_owned(),
                    pid: std::process::id(),
                    client: 1,
                    panes: Vec::new(),
                    clients,
                    legacy: Vec::new(),
                    sidebar: None,
                }),
            );
            if let Ok(Some(ToDaemon::Shutdown)) = wire::read::<ToDaemon>(&mut reader) {
                let _ = told.send(true);
                // An old daemon that stops takes its socket with it.
                let _ = std::fs::remove_file(&socket);
                return;
            }
            let _ = told.send(false);
        }
    });
    stopped
}

/// The old daemon's side of API v1: `hello`, an empty `pane.list`, and
/// `daemon.stop`, which it reports.
fn old_api(
    reader: &mut BufReader<std::os::unix::net::UnixStream>,
    writer: &mut std::os::unix::net::UnixStream,
    clients: u32,
    socket: &Path,
) -> bool {
    use std::io::Write;
    for line in reader.lines() {
        let Ok(line) = line else { break };
        let request: serde_json::Value = serde_json::from_str(&line).expect("a request");
        let result = match request["method"].as_str() {
            Some("hello") => serde_json::json!({
                "version": 1, "minor": 0, "build": "an-older-build",
                "pid": std::process::id(), "clients": clients,
            }),
            Some("daemon.stop") => {
                // An old daemon that stops takes its socket with it.
                let _ = std::fs::remove_file(socket);
                return true;
            }
            _ => serde_json::json!([]),
        };
        let reply = serde_json::json!({ "id": request["id"], "result": result });
        let _ = writeln!(writer, "{reply}");
    }
    false
}

#[test]
fn a_client_alone_replaces_a_daemon_from_another_build() {
    let sandbox = Sandbox::new("upgrade");
    let stopped = old_daemon(&sandbox, 0);
    let output = sandbox
        .command(&["pane", "list"])
        .stdout(Stdio::piped())
        .output()
        .expect("run twyx pane list");
    assert!(output.status.success(), "{output:?}");
    assert_eq!(stopped.recv_timeout(Duration::from_secs(5)), Ok(true));
    let mut client = sandbox.connect(80, 10);
    assert_ne!(client.hello.build, "an-older-build");
    client.wait_until("this build's daemon", |c| c.workspace.is_some());
    let _ = client.send(&ToDaemon::Shutdown);
}

#[test]
fn a_command_keeps_a_daemon_from_another_build_that_clients_use() {
    let sandbox = Sandbox::new("keep");
    let stopped = old_daemon(&sandbox, 1);
    let output = sandbox
        .command(&["pane", "list"])
        .stdout(Stdio::piped())
        .output()
        .expect("run twyx pane list");
    assert!(output.status.success(), "{output:?}");
    assert_eq!(stopped.recv_timeout(Duration::from_secs(5)), Ok(false));
}

/// Listens on `socket` as a holder from a build too old to adopt.
fn old_holder(socket: &Path) {
    use std::os::unix::net::UnixListener;
    use twyx_protocol::holder::{FromHolder, ToHolder};
    let listener = UnixListener::bind(socket).expect("listen as an old holder");
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { continue };
            let mut reader = BufReader::new(stream.try_clone().expect("clone"));
            let mut writer = stream;
            if let Ok(Some(ToHolder::Hello(_))) = wire::read::<ToHolder>(&mut reader) {
                let _ = wire::write(&mut writer, &FromHolder::Unsupported { major: 0, minor: 9 });
            }
        }
    });
}

#[test]
fn a_holder_too_old_to_adopt_is_listed_with_its_pid() {
    let mut sandbox = Sandbox::new("legacy");
    std::fs::create_dir_all(sandbox.panes_dir()).expect("create the panes directory");
    let socket = sandbox.panes_dir().join(format!("{}.sock", stem(7)));
    old_holder(&socket);
    sandbox.start();
    let client = sandbox.connect(80, 10);
    assert_eq!(client.hello.legacy.len(), 1);
    let legacy = &client.hello.legacy[0];
    assert_eq!((legacy.major, legacy.pid), (0, Some(std::process::id())));
    assert!(socket.exists(), "a legacy holder keeps its socket");
}

impl Sandbox {
    fn history(&self, pane: u64) -> PathBuf {
        self.root.join("state/twyx/history").join(stem(pane))
    }

    fn wait_for_history(&self, pane: u64) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !self.history(pane).join("checkpoint-1").exists() {
            assert!(Instant::now() < deadline, "no history for pane {pane}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Waits until the history files stop changing: the history writer runs
    /// behind the screen.
    fn wait_for_history_writes(&self, pane: u64) {
        let sizes = || -> Vec<(std::ffi::OsString, u64)> {
            let mut sizes: Vec<_> = std::fs::read_dir(self.history(pane))
                .map(|entries| {
                    entries
                        .filter_map(|entry| {
                            let entry = entry.ok()?;
                            Some((entry.file_name(), entry.metadata().ok()?.len()))
                        })
                        .collect()
                })
                .unwrap_or_default();
            sizes.sort();
            sizes
        };
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut last = sizes();
        let mut since = Instant::now();
        while since.elapsed() < Duration::from_millis(500) {
            assert!(Instant::now() < deadline, "the history never settled");
            std::thread::sleep(Duration::from_millis(20));
            let now = sizes();
            if now != last {
                last = now;
                since = Instant::now();
            }
        }
    }
}

#[test]
fn invariant_21_a_pane_whose_holder_died_shows_its_last_screen_from_history() {
    let mut sandbox = Sandbox::new("inv21");
    sandbox.start();
    let mut client = sandbox.connect(60, 10);
    let cwd = sandbox.cwd();
    let pane = new_pane_at(
        &mut client,
        &cwd,
        sh("for n in 1 2 3; do echo \"history line $n\"; done; exec cat"),
        Place::Split(Axis::Row),
    );
    client.wait_for_text(pane, "history line 3");
    sandbox.wait_for_history(pane);
    // Output after the checkpoint lands in the log.
    // The terminal echoes the line, and cat writes it again.
    client.type_text("logged-after\r");
    client.wait_for_text(pane, "logged-after\nlogged-after");
    sandbox.wait_for_history_writes(pane);
    let before = client.text(pane);
    drop(client);

    sandbox.kill();
    sandbox.kill_holder(pane);
    sandbox.start();
    let mut client = sandbox.connect(60, 10);
    client.wait_until("the restored screen", |c| !c.text(pane).is_empty());
    assert_eq!(client.text(pane), before);
    assert_eq!(client.panes[&pane].state, PaneState::Lost);
}

#[test]
fn invariant_22_closing_a_pane_deletes_its_history_and_a_pane_without_one_writes_none() {
    let mut sandbox = Sandbox::new("inv22");
    sandbox.start();
    let mut client = sandbox.connect(60, 10);
    let cwd = sandbox.cwd();
    let kept = new_pane_at(
        &mut client,
        &cwd,
        sh("echo kept; exec cat"),
        Place::Split(Axis::Row),
    );
    sandbox.wait_for_history(kept);
    client
        .send(&ToDaemon::NewPane {
            launch: sh("echo private; exec cat"),
            cwd: cwd.clone(),
            place: Place::Split(Axis::Row),
            history: false,
        })
        .expect("ask for a pane");
    let mut private = 0;
    client.wait_until("the private pane", |c| {
        private = c.panes.keys().copied().find(|p| *p != kept).unwrap_or(0);
        private != 0
    });
    client.wait_for_text(private, "private");
    std::thread::sleep(Duration::from_millis(300));
    assert!(
        !sandbox.history(private).exists(),
        "a pane without history wrote some"
    );

    client
        .send(&ToDaemon::ClosePane)
        .expect("close the focused pane");
    client.wait_until("the private pane closed", |c| {
        !c.panes.contains_key(&private)
    });
    client
        .send(&ToDaemon::FocusLeaf {
            leaf: client.workspace.as_ref().unwrap().tabs[0].layout.leaves()[0].id,
        })
        .expect("focus the kept pane");
    client.send(&ToDaemon::ClosePane).expect("close it");
    client.wait_until("the kept pane closed", |c| !c.panes.contains_key(&kept));
    let deadline = Instant::now() + Duration::from_secs(5);
    while sandbox.history(kept).exists() {
        assert!(Instant::now() < deadline, "the history outlived its pane");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn run_again_shows_the_old_run_above_a_divider() {
    let mut sandbox = Sandbox::new("again");
    sandbox.start();
    let mut client = sandbox.connect(60, 12);
    let cwd = sandbox.cwd();
    let pane = new_pane_at(
        &mut client,
        &cwd,
        sh("echo \"run $(cat count 2>/dev/null || echo 1)\"; echo 2 > count; exec cat"),
        Place::Split(Axis::Row),
    );
    client.wait_for_text(pane, "run 1");
    sandbox.wait_for_history(pane);
    drop(client);
    sandbox.kill();
    sandbox.kill_holder(pane);
    sandbox.start();

    let mut client = sandbox.connect(60, 12);
    client.wait_until("the lost pane", |c| c.panes.contains_key(&pane));
    client
        .send(&ToDaemon::RunAgain { pane })
        .expect("run again");
    client.wait_until("the new run", |c| {
        !c.panes.contains_key(&pane) && c.panes.len() == 1
    });
    let again = *client.panes.keys().next().expect("the new pane");
    client.wait_for_text(again, "run 2");
    let text = client.text(again);
    let old = text.find("run 1").expect("the old run is there");
    let divider = text.find("ran again").expect("a divider");
    assert!(
        old < divider && divider < text.find("run 2").expect("the new run"),
        "{text}"
    );
}

#[test]
fn invariant_14_only_the_focused_pane_sets_the_clipboard_by_default() {
    let mut sandbox = Sandbox::new("osc52");
    sandbox.start();
    let mut client = sandbox.connect(80, 10);
    let cwd = sandbox.cwd();
    // The pane made last has the focus.
    let hidden = new_pane_at(
        &mut client,
        &cwd,
        sh("sleep 0.5; printf '\\033]52;c;aGlkZGVu\\007'; exec cat"),
        Place::Split(Axis::Row),
    );
    let focused = new_pane_at(
        &mut client,
        &cwd,
        sh("sleep 1.5; printf '\\033]52;c;Zm9jdXNlZA==\\007'; exec cat"),
        Place::Split(Axis::Row),
    );
    let mut from_hidden = false;
    let text = client.expect(
        "the focused pane's clipboard write",
        |message| match message {
            FromDaemon::Clipboard { pane, .. } if *pane == hidden => {
                from_hidden = true;
                None
            }
            FromDaemon::Clipboard { pane, text } if *pane == focused => Some(text.clone()),
            _ => None,
        },
    );
    assert_eq!(text, "focused");
    assert!(!from_hidden, "a pane without the focus set the clipboard");
}

/// A program that asks for the background colour and the light or dark
/// scheme, asks to hear when the scheme changes, and prints each answer.
const COLOUR_READER: &str = r#"
import os, sys, termios, tty
fd = sys.stdin.fileno()
tty.setraw(fd)
os.write(1, b"\x1b[?2031h\x1b]11;?\x07\x1b[?996n")
seen = b""
while True:
    seen += os.read(fd, 64)
    for end in (b"\x07", b"n"):
        while end in seen:
            answer, seen = seen.split(end, 1)
            os.write(1, (answer.replace(b"\x1b", b"ESC") + b"|\r\n"))
"#;

#[test]
fn a_pane_reports_the_leaseholders_paper_and_hears_when_it_changes() {
    let mut sandbox = Sandbox::new("colours");
    sandbox.start();
    let mut light = sandbox.connect(80, 24);
    light
        .send(&ToDaemon::Colours(PaneColours {
            paper: [0xf4, 0xf1, 0xea],
            ink: [0x2b, 0x2b, 0x2b],
        }))
        .unwrap();
    let pane = new_pane_at(
        &mut light,
        "",
        Launch::Command(vec![
            "python3".to_owned(),
            "-c".to_owned(),
            COLOUR_READER.to_owned(),
        ]),
        Place::NewTab,
    );
    light.wait_for_text(pane, "rgb:f4f4/f1f1/eaea|");
    light.wait_for_text(pane, "ESC[?997;2|");

    // A dark client takes the lease with its input: the program hears of it.
    let mut dark = sandbox.connect(80, 24);
    dark.send(&ToDaemon::Colours(PaneColours {
        paper: [0x1b, 0x1b, 0x1b],
        ink: [0xe8, 0xe6, 0xe1],
    }))
    .unwrap();
    dark.send(&ToDaemon::Input(InputEvent::Key(KeyEvent::press(
        KeyCode::Char('x'),
        Modifiers::empty(),
    ))))
    .unwrap();
    light.wait_for_text(pane, "ESC[?997;1|");
}

#[test]
fn a_client_that_stops_reading_loses_the_lease_and_catches_up_with_the_screen() {
    let mut sandbox = Sandbox::new("stall");
    sandbox.start();
    let mut stuck = sandbox.connect(80, 20);
    let stuck_id = stuck.hello.client;
    let cwd = sandbox.cwd();
    let stop = sandbox.root.join("stop");
    let pane = new_pane_at(
        &mut stuck,
        &cwd,
        sh(&format!(
            "n=0; while [ ! -e '{}' ]; do n=$((n+1)); echo \"flood line $n\"; done; \
             echo caught-up-mark; exec cat",
            stop.display()
        )),
        Place::Split(Axis::Row),
    );
    stuck.wait_for_text(pane, "flood line");

    // The client stops reading while the pane floods; its writes block.
    std::thread::sleep(Duration::from_secs(5));
    let mut fresh = sandbox.connect(70, 12);
    let fresh_id = fresh.hello.client;
    fresh.wait_for_lease(Some(fresh_id));
    assert_ne!(fresh_id, stuck_id);

    // Once the stuck client reads again it gets the pane whole, with no
    // frame missing in between.
    std::fs::write(&stop, "").expect("stop the flood");
    fresh.wait_for_text(pane, "caught-up-mark");
    stuck.wait_for_text(pane, "caught-up-mark");
    stuck.wait_for_lease(Some(fresh_id));
}

#[test]
fn two_daemons_started_at_once_leave_one_serving_and_it_logs() {
    let mut sandbox = Sandbox::new("race");
    let mut started: Vec<std::process::Child> = (0..2)
        .map(|_| {
            sandbox
                .command(&["daemon", "run"])
                .stderr(Stdio::null())
                .spawn()
                .expect("start a daemon")
        })
        .collect();
    // The one without the lock leaves at once, and the socket stays good.
    let deadline = Instant::now() + Duration::from_secs(10);
    let loser = loop {
        if let Some(index) = started
            .iter_mut()
            .position(|child| child.try_wait().expect("poll a daemon").is_some())
        {
            break index;
        }
        assert!(Instant::now() < deadline, "both daemons kept running");
        std::thread::sleep(Duration::from_millis(20));
    };
    let mut lost = started.remove(loser);
    assert!(lost.wait().expect("the exit").success());
    sandbox.daemon = started.pop();
    let client = sandbox.connect(40, 6);
    assert_eq!(
        Some(client.hello.pid),
        sandbox.daemon.as_ref().map(std::process::Child::id),
        "the daemon with the lock serves the socket"
    );
    let log = sandbox.daemon_log();
    assert!(log.contains("started"), "{log}");
}

#[test]
fn a_holder_writes_its_errors_to_its_pane_log() {
    let mut sandbox = Sandbox::new("panelog");
    sandbox.start();
    let mut client = sandbox.connect(40, 6);
    let pane = new_pane_at(
        &mut client,
        &sandbox.cwd(),
        sh("exec cat"),
        Place::Split(Axis::Row),
    );
    let log = sandbox.log_dir().join(format!("pane-{}.log", stem(pane)));
    assert!(log.exists(), "no log at {}", log.display());
}

#[test]
fn a_stopped_holder_holds_up_nothing_and_is_adopted_once_it_answers() {
    let mut sandbox = Sandbox::new("stopped");
    sandbox.start();
    let mut client = sandbox.connect(80, 10);
    let cwd = sandbox.cwd();
    let live = new_pane_at(
        &mut client,
        &cwd,
        sh("echo live-pane; exec cat"),
        Place::Split(Axis::Row),
    );
    let stopped = new_pane_at(
        &mut client,
        &cwd,
        sh("echo stopped-pane; exec cat"),
        Place::Split(Axis::Row),
    );
    client.wait_for_text(stopped, "stopped-pane");
    drop(client);
    sandbox.kill();
    sandbox.signal_holder(stopped, "STOP");

    let begun = Instant::now();
    sandbox.start();
    let mut client = sandbox.connect(80, 10);
    assert!(
        begun.elapsed() < Duration::from_secs(8),
        "the daemon waited {:?} for a stopped holder",
        begun.elapsed()
    );
    assert_eq!(client.panes[&live].state, PaneState::Running);
    assert_eq!(client.panes[&stopped].state, PaneState::Lost);
    assert!(
        sandbox
            .panes_dir()
            .join(format!("{}.sock", stem(stopped)))
            .exists(),
        "a live holder keeps its socket"
    );

    sandbox.signal_holder(stopped, "CONT");
    client.wait_until("the woken holder adopted", |c| {
        c.panes.get(&stopped).map(|info| info.state.clone()) == Some(PaneState::Running)
    });
    client.wait_for_text(stopped, "stopped-pane");
}

#[test]
fn a_closed_pane_whose_holder_does_not_exit_is_killed() {
    let mut sandbox = Sandbox::new("stuckclose");
    sandbox.start();
    let mut client = sandbox.connect(80, 10);
    // A job that ignores the hangup, as nohup does, would outlive the
    // terminal; it goes with the holder.
    let job = sandbox.root.join("stuckclose-job");
    std::fs::write(&job, "trap '' HUP\nsleep 300\n").expect("write the job");
    let job = job.to_string_lossy().into_owned();
    let pane = new_pane_at(
        &mut client,
        &sandbox.cwd(),
        sh(&format!("/bin/sh '{job}' & echo job-started; exec cat")),
        Place::Split(Axis::Row),
    );
    client.wait_for_text(pane, "job-started");
    let running = |pattern: &str| {
        Command::new("pgrep")
            .arg("-f")
            .arg(pattern)
            .stdout(Stdio::null())
            .status()
            .expect("run pgrep")
            .success()
    };
    assert!(running(&job), "the job did not start");
    sandbox.signal_holder(pane, "STOP");
    client.send(&ToDaemon::ClosePane).expect("close the pane");
    client.wait_until("the pane closed", |c| !c.panes.contains_key(&pane));
    let socket = sandbox.panes_dir().join(format!("{}.sock", stem(pane)));
    let socket = socket.to_string_lossy().into_owned();
    let deadline = Instant::now() + Duration::from_secs(15);
    while running(&socket) || running(&job) {
        assert!(
            Instant::now() < deadline,
            "the stuck holder or its job outlived the pane"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// A shell pane that went to `dir` and printed a line, with its history
/// written.
fn shell_in(sandbox: &Sandbox, client: &mut Client, dir: &Path) -> u64 {
    std::fs::create_dir_all(dir).expect("create the directory");
    let pane = new_pane_at(
        client,
        &sandbox.cwd(),
        Launch::Shell,
        Place::Split(Axis::Row),
    );
    sandbox.wait_for_history(pane);
    client.type_text(&format!("cd '{}'; echo old-run-line\r", dir.display()));
    client.wait_for_text(pane, "\nold-run-line");
    sandbox.wait_for_history_writes(pane);
    // The daemon reads where the shell is once a second.
    std::thread::sleep(Duration::from_millis(2500));
    pane
}

/// Waits for the pane that took the leaf of `old`, and checks it is a live
/// shell in `dir` with the old run above.
fn wait_for_revived(client: &mut Client, old: u64, dir: &Path) {
    let mut revived = None;
    client.wait_until("a shell in the old pane's leaf", |c| {
        revived = c
            .panes
            .values()
            .find(|info| info.pane != old && info.launch == Launch::Shell)
            .filter(|info| info.state == PaneState::Running)
            .map(|info| info.pane);
        revived.is_some() && !c.panes.contains_key(&old)
    });
    let revived = revived.expect("the revived pane");
    client.wait_for_text(revived, "old-run-line");
    let leaf_of = |c: &Client| {
        c.workspace.as_ref().and_then(|workspace| {
            workspace
                .tabs
                .iter()
                .flat_map(|tab| tab.layout.leaves())
                .find(|leaf| leaf.terminal().map(|pane| pane.raw()) == Some(revived))
        })
    };
    client.wait_until("the revived pane's leaf", |c| leaf_of(c).is_some());
    let leaf = leaf_of(client).expect("the leaf");
    client
        .send(&ToDaemon::FocusLeaf { leaf: leaf.id })
        .expect("focus the shell");
    client.type_text("basename \"$PWD\" | tr a-z A-Z\r");
    let name = dir.file_name().expect("a name").to_string_lossy();
    client.wait_for_text(revived, &name.to_uppercase());
}

#[test]
fn a_shell_pane_comes_back_after_a_reboot_in_its_last_directory() {
    let mut sandbox = Sandbox::new("revive");
    sandbox.start();
    let mut client = sandbox.connect(80, 12);
    let dir = sandbox.root.join("went-here");
    let shell = shell_in(&sandbox, &mut client, &dir);
    let command = new_pane_at(
        &mut client,
        &sandbox.cwd(),
        sh("echo a-command; exec cat"),
        Place::Split(Axis::Row),
    );
    client.wait_for_text(command, "a-command");
    drop(client);

    // A reboot ends the daemon and every holder.
    sandbox.kill();
    sandbox.kill_holder(shell);
    sandbox.kill_holder(command);
    sandbox.start();
    let mut client = sandbox.connect(80, 12);
    wait_for_revived(&mut client, shell, &dir);
    // A command does not run again by itself.
    assert_eq!(client.panes[&command].state, PaneState::Lost);
}

#[test]
fn a_shell_a_holder_too_old_to_adopt_still_runs_is_not_started_again() {
    let mut sandbox = Sandbox::new("legacy-shell");
    sandbox.start();
    let mut client = sandbox.connect(80, 12);
    let dir = sandbox.root.join("old-build-here");
    let shell = shell_in(&sandbox, &mut client, &dir);
    drop(client);

    // An upgrade across a holder protocol bump: the old holder still runs
    // the shell, and answers the new daemon that it is too old.
    sandbox.kill();
    sandbox.kill_holder(shell);
    let socket = sandbox.panes_dir().join(format!("{}.sock", stem(shell)));
    let _ = std::fs::remove_file(&socket);
    old_holder(&socket);
    sandbox.start();
    let mut client = sandbox.connect(80, 12);
    assert_eq!(client.hello.legacy.len(), 1);
    settle(&mut client);
    assert_eq!(
        client.panes.get(&shell).map(|info| info.state.clone()),
        Some(PaneState::Lost)
    );
    assert!(
        !client
            .panes
            .values()
            .any(|info| info.pane != shell && info.launch == Launch::Shell),
        "a second shell started in the old one's leaf"
    );
    assert!(
        sandbox.history(shell).exists(),
        "the old shell's history went"
    );
}

#[test]
fn a_shell_whose_holder_dies_comes_back_in_its_leaf() {
    let mut sandbox = Sandbox::new("crash");
    sandbox.start();
    let mut client = sandbox.connect(80, 12);
    let dir = sandbox.root.join("crashed-here");
    let shell = shell_in(&sandbox, &mut client, &dir);
    sandbox.kill_holder(shell);
    wait_for_revived(&mut client, shell, &dir);
}

#[test]
fn moving_focus_between_panes_tells_both_panes() {
    let mut sandbox = Sandbox::new("panefocus");
    sandbox.start();
    let mut client = sandbox.connect(80, 12);
    let cwd = sandbox.cwd();
    // Each pane asks for focus events; the terminal echoes them.
    let script = |name: &str| {
        sh(&format!(
            "printf '\\033[?1004h'; echo ready-{name}; exec cat"
        ))
    };
    let first = new_pane_at(&mut client, &cwd, script("first"), Place::Split(Axis::Row));
    client.wait_for_text(first, "ready-first");
    let second = new_pane_at(&mut client, &cwd, script("second"), Place::Split(Axis::Row));
    client.wait_for_text(second, "ready-second");
    // The new pane took the focus from the first.
    client.wait_for_text(first, "^[[O");

    let leaf = client
        .workspace
        .as_ref()
        .and_then(|workspace| {
            workspace.tabs[0]
                .layout
                .leaves()
                .into_iter()
                .find(|leaf| leaf.terminal().map(|pane| pane.raw()) == Some(first))
        })
        .expect("the first pane's leaf");
    client
        .send(&ToDaemon::FocusLeaf { leaf: leaf.id })
        .expect("focus the first pane");
    client.wait_for_text(first, "^[[O^[[I");
    client.wait_for_text(second, "^[[O");

    // A client whose window loses focus takes it from its pane.
    client
        .send(&ToDaemon::Input(InputEvent::Focus(false)))
        .expect("lose focus");
    client.wait_for_text(first, "^[[O^[[I^[[O");
}

#[test]
fn the_wheel_scrolls_a_pane_without_the_focus_and_typing_into_it_brings_it_back() {
    let mut sandbox = Sandbox::new("wheel");
    sandbox.start();
    let mut client = sandbox.connect(80, 12);
    let cwd = sandbox.cwd();
    let numbers = sh("seq 1 100; exec cat");
    let left = new_pane_at(&mut client, &cwd, numbers, Place::Split(Axis::Row));
    client.wait_for_text(left, "100");
    let right = new_pane_at(&mut client, &cwd, sh("exec cat"), Place::Split(Axis::Row));

    // The right pane has the focus; the wheel scrolls the left one.
    client
        .send(&ToDaemon::Scroll {
            pane: left,
            lines: -10,
        })
        .expect("scroll");
    client.wait_until("the left pane scrolled", |c| c.scrolled_up(left) == 10);
    assert!(!client.text(left).contains("100"), "{}", client.text(left));

    // Keys go to the focused pane and leave the scrolled one as it is.
    client.type_text("right-keys");
    client.wait_for_text(right, "right-keys");
    // So does what a script sends it, such as `twyx pane send`.
    client
        .send(&ToDaemon::SendToPane {
            pane: left,
            input: vec![InputEvent::Key(KeyEvent::press(
                KeyCode::Char('s'),
                Modifiers::empty(),
            ))],
        })
        .expect("send to the left pane");
    std::thread::sleep(Duration::from_millis(300));
    settle(&mut client);
    assert_eq!(client.scrolled_up(left), 10);

    // Down past the bottom stops at the live screen.
    client
        .send(&ToDaemon::Scroll {
            pane: left,
            lines: 30,
        })
        .expect("scroll down");
    client.wait_until("the left pane at the bottom", |c| c.scrolled_up(left) == 0);

    // A key sent to the pane under the pointer brings its viewport back.
    client
        .send(&ToDaemon::Scroll {
            pane: left,
            lines: -5,
        })
        .expect("scroll");
    client.wait_until("the left pane scrolled", |c| c.scrolled_up(left) == 5);
    client
        .send(&ToDaemon::InputTo {
            pane: left,
            event: InputEvent::Key(KeyEvent::press(KeyCode::Char('z'), Modifiers::empty())),
        })
        .expect("a key for the left pane");
    client.wait_until("the left pane back at the bottom", |c| {
        c.scrolled_up(left) == 0
    });
    client.wait_for_text(left, "sz");
    assert!(!client.text(right).contains('z'));
}

#[test]
fn a_selection_is_the_panes_and_its_text_goes_to_the_client_that_copied_it() {
    let mut sandbox = Sandbox::new("select");
    sandbox.start();
    let mut first = sandbox.connect(30, 8);
    let cwd = sandbox.cwd();
    let long = "a-path/that/is/longer/than/one/row/of/the/pane.txt";
    let pane = new_pane_at(
        &mut first,
        &cwd,
        sh(&format!("printf '%s\\n' '{long}'; exec cat")),
        Place::NewTab,
    );
    first.wait_for_text(pane, "pane.txt");
    assert_eq!(first.selects.get(&pane), Some(&true));
    let mut second = sandbox.connect(30, 8);
    first
        .send(&ToDaemon::Select {
            pane,
            action: SelectAction::Start {
                col: 3,
                row: 1,
                unit: SelectUnit::Word,
            },
        })
        .expect("a double click");
    first
        .send(&ToDaemon::Select {
            pane,
            action: SelectAction::Copy,
        })
        .expect("copy");
    let text = first.expect("the selection's text", |message| match message {
        FromDaemon::Selected { pane: from, text } if *from == pane => Some(text.clone()),
        _ => None,
    });
    assert_eq!(text, long, "the wrapped path, as one line");
    // The other client hears nothing of it.
    second
        .send(&ToDaemon::Sync { token: 7 })
        .expect("send a sync");
    let mut heard = Vec::new();
    second.expect("the sync", |message| {
        heard.push(message.clone());
        matches!(message, FromDaemon::Synced { token: 7 }).then_some(())
    });
    assert!(
        !heard
            .iter()
            .any(|message| matches!(message, FromDaemon::Selected { .. })),
        "{heard:?}"
    );
}

#[test]
fn a_holder_before_minor_8_gets_no_selection() {
    let mut sandbox = Sandbox::new("oldselect");
    let pane = 7;
    let hear = holder_at_minor(&sandbox, pane, 7);
    sandbox.start();
    let mut client = sandbox.connect(80, 10);
    focus_pane(&mut client, pane);
    settle(&mut client);
    assert_eq!(
        client.selects.get(&pane),
        Some(&false),
        "its frames say it does not select"
    );
    client
        .send(&ToDaemon::Select {
            pane,
            action: SelectAction::Clear,
        })
        .expect("send");
    client.send(&ToDaemon::Input(key('s'))).expect("a key");
    let heard = heard_until_input(&hear);
    assert!(
        !heard
            .iter()
            .any(|message| matches!(message, ToHolder::Select { .. })),
        "{heard:?}"
    );
}

#[test]
fn a_client_that_goes_away_leaves_no_pane_in_copy_mode_or_scrolled() {
    let mut sandbox = Sandbox::new("copygone");
    sandbox.start();
    let mut first = sandbox.connect(80, 12);
    let cwd = sandbox.cwd();
    let copied = new_pane_at(
        &mut first,
        &cwd,
        sh("seq 1 100; exec cat"),
        Place::Split(Axis::Row),
    );
    first.wait_for_text(copied, "100");
    let scrolled = new_pane_at(
        &mut first,
        &cwd,
        sh("seq 1 100; exec cat"),
        Place::Split(Axis::Row),
    );
    first.wait_for_text(scrolled, "100");
    first
        .send(&ToDaemon::Scroll {
            pane: scrolled,
            lines: -10,
        })
        .expect("scroll");
    focus_pane(&mut first, copied);
    first
        .send(&ToDaemon::Copy(CopyAction::Enter))
        .expect("open copy mode");
    first
        .send(&ToDaemon::Copy(CopyAction::Move(CopyMotion::PageUp)))
        .expect("move up a page");
    first.wait_until("both panes up in their history", |c| {
        c.scrolled_up(copied) > 0 && c.scrolled_up(scrolled) == 10
    });
    drop(first);

    let mut next = sandbox.connect(80, 12);
    next.wait_until("both panes at their live screens", |c| {
        c.screens.contains_key(&copied)
            && c.screens.contains_key(&scrolled)
            && c.scrolled_up(copied) == 0
            && c.scrolled_up(scrolled) == 0
    });
    // Copy mode is closed: a key reaches the program again.
    focus_pane(&mut next, copied);
    next.type_text("after");
    next.wait_for_text(copied, "after");
}

/// Reads every message the daemon sent before it handled a sync.
fn settle(client: &mut Client) {
    client
        .send(&ToDaemon::Sync { token: 4242 })
        .expect("send a sync");
    client.expect("the sync", |message| {
        matches!(message, FromDaemon::Synced { token: 4242 }).then_some(())
    });
}

/// Focuses the leaf that shows a pane, for the client.
fn focus_pane(client: &mut Client, pane: u64) {
    let leaf_of = |client: &Client| {
        client.workspace.as_ref().and_then(|workspace| {
            workspace
                .tabs
                .iter()
                .flat_map(|tab| tab.layout.leaves())
                .find(|leaf| leaf.terminal().map(|shown| shown.raw()) == Some(pane))
        })
    };
    client.wait_until("the pane's leaf", |c| leaf_of(c).is_some());
    let leaf = leaf_of(client).expect("the pane's leaf");
    client
        .send(&ToDaemon::FocusLeaf { leaf: leaf.id })
        .expect("focus the pane");
}

/// Restarts the daemon with the holder of `pane` stopped, so the pane
/// waits, lost, for its holder to answer.
fn restart_with_stopped_holder(sandbox: &mut Sandbox, pane: u64) -> Client {
    sandbox.kill();
    sandbox.signal_holder(pane, "STOP");
    sandbox.start();
    let client = sandbox.connect(80, 12);
    assert_eq!(client.panes[&pane].state, PaneState::Lost);
    client
}

#[test]
fn a_holder_adopted_late_reports_the_end_it_saw_while_stopped() {
    let mut sandbox = Sandbox::new("lateexit");
    sandbox.start();
    let mut client = sandbox.connect(80, 12);
    let job = sandbox.root.join("lateexit-job");
    std::fs::write(&job, "sleep 300\n").expect("write the job");
    let pane = new_pane_at(
        &mut client,
        &sandbox.cwd(),
        sh(&format!(
            "echo late-ready; exec /bin/sh '{}'",
            job.display()
        )),
        Place::Split(Axis::Row),
    );
    client.wait_for_text(pane, "late-ready");
    drop(client);
    let mut client = restart_with_stopped_holder(&mut sandbox, pane);
    let before = client.panes.len();

    // The command ends while its holder cannot say so. The holder wakes
    // between two of the daemon's tries, so when it next answers, its
    // welcome and the end come at once.
    std::thread::sleep(twyx_core::tuning::HOLDER_WELCOME_TIMEOUT + Duration::from_millis(500));
    // Anchored, so the holder, whose arguments name the job too, is spared.
    let status = Command::new("pkill")
        .arg("-f")
        .arg(format!("^/bin/sh {}", job.display()))
        .status()
        .expect("run pkill");
    assert!(status.success(), "the job was not running");
    sandbox.signal_holder(pane, "CONT");
    client.wait_until("the end the holder saw", |c| {
        matches!(
            c.panes.get(&pane).map(|info| &info.state),
            Some(PaneState::Killed { .. } | PaneState::Exited { .. })
        )
    });
    std::thread::sleep(Duration::from_millis(500));
    settle(&mut client);
    assert_eq!(
        client.panes.len(),
        before,
        "a pane appeared: {:?}",
        client.panes
    );
    assert!(matches!(
        client.panes[&pane].state,
        PaneState::Killed { .. } | PaneState::Exited { .. }
    ));
}

#[test]
fn a_pane_closed_before_its_holder_answers_does_not_come_back() {
    let mut sandbox = Sandbox::new("lateclose");
    sandbox.start();
    let mut client = sandbox.connect(80, 12);
    let pane = new_pane_at(
        &mut client,
        &sandbox.cwd(),
        sh("echo close-me; exec cat"),
        Place::Split(Axis::Row),
    );
    client.wait_for_text(pane, "close-me");
    drop(client);
    let mut client = restart_with_stopped_holder(&mut sandbox, pane);
    focus_pane(&mut client, pane);
    client.send(&ToDaemon::ClosePane).expect("close the pane");
    client.wait_until("the pane closed", |c| !c.panes.contains_key(&pane));

    // Once the holder answers it is told to end, and its pane stays closed.
    sandbox.signal_holder(pane, "CONT");
    let socket = sandbox.panes_dir().join(format!("{}.sock", stem(pane)));
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let alive = Command::new("pgrep")
            .arg("-f")
            .arg(&socket)
            .stdout(Stdio::null())
            .status()
            .expect("run pgrep")
            .success();
        if !alive {
            break;
        }
        assert!(Instant::now() < deadline, "the holder outlived its pane");
        std::thread::sleep(Duration::from_millis(100));
    }
    std::thread::sleep(Duration::from_millis(500));
    settle(&mut client);
    assert!(
        !client.panes.contains_key(&pane),
        "the closed pane came back"
    );
}

#[test]
fn a_shell_whose_stopped_holder_dies_comes_back_in_its_leaf() {
    let mut sandbox = Sandbox::new("latedead");
    sandbox.start();
    let mut client = sandbox.connect(80, 12);
    let dir = sandbox.root.join("waited-here");
    let shell = shell_in(&sandbox, &mut client, &dir);
    drop(client);
    let mut client = restart_with_stopped_holder(&mut sandbox, shell);
    sandbox.kill_holder(shell);
    wait_for_revived(&mut client, shell, &dir);
}

#[test]
fn copy_mode_keys_reach_the_pane_it_opened_in_after_the_focus_moves() {
    let mut sandbox = Sandbox::new("copyfocus");
    sandbox.start();
    let mut client = sandbox.connect(80, 12);
    let cwd = sandbox.cwd();
    let copied = new_pane_at(
        &mut client,
        &cwd,
        sh("seq 1 100; exec cat"),
        Place::Split(Axis::Row),
    );
    client.wait_for_text(copied, "100");
    let other = new_pane_at(&mut client, &cwd, sh("exec cat"), Place::Split(Axis::Row));
    focus_pane(&mut client, copied);
    client
        .send(&ToDaemon::Copy(CopyAction::Enter))
        .expect("open copy mode");
    client
        .send(&ToDaemon::Copy(CopyAction::Move(CopyMotion::PageUp)))
        .expect("move up a page");
    client.wait_until("copy mode up in the history", |c| c.scrolled_up(copied) > 0);

    // The focus moves without the client's keymap, as `twyx pane focus` or
    // a jump to the inbox moves it; the client's Esc still closes copy mode
    // where it is open.
    focus_pane(&mut client, other);
    client
        .send(&ToDaemon::Copy(CopyAction::Exit))
        .expect("close copy mode");
    client.wait_until("the pane back at its live screen", |c| {
        c.scrolled_up(copied) == 0
    });
    focus_pane(&mut client, copied);
    client.type_text("after");
    client.wait_for_text(copied, "after");
    assert!(!client.text(other).contains("after"));
}

#[test]
fn each_client_scrolls_selects_and_copies_on_its_own() {
    let mut sandbox = Sandbox::new("separate");
    sandbox.start();
    let mut first = sandbox.connect(80, 12);
    let cwd = sandbox.cwd();
    let pane = new_pane_at(
        &mut first,
        &cwd,
        sh("seq 1 100; exec cat"),
        Place::Split(Axis::Row),
    );
    first.wait_for_text(pane, "100");
    let mut second = sandbox.connect(80, 12);
    focus_pane(&mut first, pane);
    focus_pane(&mut second, pane);
    second.wait_for_text(pane, "100");

    first
        .send(&ToDaemon::Scroll { pane, lines: -40 })
        .expect("scroll");
    first.wait_until("the first client scrolled", |c| c.scrolled_up(pane) == 40);
    let back = first.text(pane);
    // The other client copies a line of its own from the live screen.
    for action in [
        CopyAction::Enter,
        CopyAction::Search("77".to_owned()),
        CopyAction::Yank,
    ] {
        second.send(&ToDaemon::Copy(action)).expect("copy");
    }
    let copied = second.expect("the copy", |message| match message {
        FromDaemon::Clipboard { text, .. } => Some(text.clone()),
        _ => None,
    });
    assert_eq!(copied, "77");
    // What the other client types brings only that one to the live screen,
    // and its output moves the first one's text nowhere.
    second.type_text("typed\r");
    second.wait_until("the other client at the live screen", |c| {
        c.scrolled_up(pane) == 0 && c.text(pane).matches("typed").count() == 2
    });
    first.wait_until("the lines below counted", |c| c.scrolled_up(pane) == 42);
    assert_eq!(first.text(pane), back);

    // A client that asks for the screen gets its own view of it.
    first
        .send(&ToDaemon::Snapshot { pane })
        .expect("ask for the screen");
    settle(&mut first);
    assert_eq!(first.text(pane), back);

    // Its own key brings it back, and it follows the pane from there.
    first.type_text("here\r");
    first.wait_until("the first client at the live screen", |c| {
        c.scrolled_up(pane) == 0 && c.text(pane).matches("here").count() == 2
    });
    second.wait_until("the other client sees it too", |c| {
        c.text(pane) == first.text(pane)
    });
}

#[test]
fn an_older_holders_copy_mode_closes_with_the_last_client_that_has_it_open() {
    let mut sandbox = Sandbox::new("copyshared");
    let pane = 7;
    let hear = holder_at_minor(&sandbox, pane, 8);
    sandbox.start();
    let mut first = sandbox.connect(80, 12);
    let mut second = sandbox.connect(80, 12);
    for client in [&mut first, &mut second] {
        focus_pane(client, pane);
        client
            .send(&ToDaemon::Copy(CopyAction::Enter))
            .expect("open copy mode");
        settle(client);
    }
    drop(first);
    std::thread::sleep(Duration::from_millis(300));
    second.type_text("k");
    let heard = heard_until_input(&hear);
    assert!(
        !heard.contains(&ToHolder::Copy(CopyAction::Exit)),
        "{heard:?}"
    );
    drop(second);
    let closed = std::iter::from_fn(|| hear.recv_timeout(Duration::from_secs(5)).ok())
        .any(|message| message == ToHolder::Copy(CopyAction::Exit));
    assert!(closed, "the last client closes it");
}

/// A holder from an older build that outlived an upgrade, which welcomes
/// the daemon at holder protocol `minor` and hands the test every message
/// the daemon sends it.
fn holder_at_minor(
    sandbox: &Sandbox,
    pane: u64,
    minor: u16,
) -> std::sync::mpsc::Receiver<ToHolder> {
    use std::os::unix::net::UnixListener;
    use twyx_protocol::grid::{Cell, Cursor, CursorShape, Modes, Row, Screen, Snapshot, Viewport};
    use twyx_protocol::holder::{FromHolder, Welcome};
    std::fs::create_dir_all(sandbox.panes_dir()).expect("create the panes directory");
    let socket = sandbox.panes_dir().join(format!("{}.sock", stem(pane)));
    let listener = UnixListener::bind(&socket).expect("listen as an old holder");
    let (cols, rows) = (20, 4);
    let snapshot = wire::encode_body(&Snapshot {
        seq: 1,
        screen: Screen {
            cols,
            rows,
            cursor: Cursor {
                col: 0,
                row: 0,
                shape: CursorShape::Block,
                visible: true,
            },
            modes: Modes::default(),
            title: String::new(),
        },
        rows: (0..rows)
            .map(|_| Row {
                cells: vec![Cell::blank(); usize::from(cols)],
            })
            .collect(),
        links: Vec::new(),
        scrollback: 0,
        viewport: Viewport::default(),
        copy: Default::default(),
        selects: false,
        fresh_lines: 0,
    })
    .expect("encode a snapshot");
    let (heard, hear) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { continue };
            let mut reader = BufReader::new(stream.try_clone().expect("clone"));
            let mut writer = stream;
            let Ok(Some(ToHolder::Hello(_))) = wire::read::<ToHolder>(&mut reader) else {
                continue;
            };
            let welcome = FromHolder::Welcome(Welcome {
                major: twyx_protocol::holder::MAJOR,
                minor,
                pane,
                build: "an-older-build".to_owned(),
                snapshot: snapshot.clone(),
            });
            if wire::write(&mut writer, &welcome).is_err() {
                continue;
            }
            while let Ok(Some(message)) = wire::read::<ToHolder>(&mut reader) {
                if heard.send(message).is_err() {
                    return;
                }
            }
        }
    });
    hear
}

/// What the holder heard up to and including its first key.
fn heard_until_input(hear: &std::sync::mpsc::Receiver<ToHolder>) -> Vec<ToHolder> {
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut heard = Vec::new();
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let message = hear
            .recv_timeout(left)
            .unwrap_or_else(|_| panic!("no key reached the holder: {heard:?}"));
        let input = matches!(message, ToHolder::Input(InputEvent::Key(_)));
        heard.push(message);
        if input {
            return heard;
        }
    }
}

fn key(ch: char) -> InputEvent {
    InputEvent::Key(KeyEvent::press(KeyCode::Char(ch), Modifiers::empty()))
}

#[test]
fn a_holder_before_minor_7_is_not_scrolled_and_gets_what_a_script_sends_as_input() {
    let mut sandbox = Sandbox::new("oldscroll");
    let pane = 7;
    let hear = holder_at_minor(&sandbox, pane, 6);
    sandbox.start();
    let mut client = sandbox.connect(80, 10);
    focus_pane(&mut client, pane);
    settle(&mut client);
    for message in [
        ToDaemon::Scroll { pane, lines: -3 },
        ToDaemon::Copy(CopyAction::Enter),
        ToDaemon::SendToPane {
            pane,
            input: vec![key('s')],
        },
    ] {
        client.send(&message).expect("send");
    }
    let heard = heard_until_input(&hear);
    assert!(
        !heard
            .iter()
            .any(|message| matches!(message, ToHolder::Scroll { .. } | ToHolder::Scripted(_))),
        "{heard:?}"
    );
    assert!(
        heard.contains(&ToHolder::Copy(CopyAction::Enter)),
        "{heard:?}"
    );
    assert_eq!(heard.last(), Some(&ToHolder::Input(key('s'))));
}

#[test]
fn a_holder_before_minor_8_gets_no_copy_action_added_since() {
    let mut sandbox = Sandbox::new("oldcopykeys");
    let pane = 7;
    let hear = holder_at_minor(&sandbox, pane, 7);
    sandbox.start();
    let mut client = sandbox.connect(80, 10);
    focus_pane(&mut client, pane);
    settle(&mut client);
    for action in [
        CopyAction::Enter,
        CopyAction::Move(CopyMotion::WordEnd),
        CopyAction::Move(CopyMotion::PreviousPrompt),
        CopyAction::SearchDown("needle".to_owned()),
        CopyAction::Move(CopyMotion::PageUp),
    ] {
        client.send(&ToDaemon::Copy(action)).expect("send");
    }
    client.type_text("k");
    let heard = heard_until_input(&hear);
    let copies: Vec<&CopyAction> = heard
        .iter()
        .filter_map(|message| match message {
            ToHolder::Copy(action) => Some(action),
            _ => None,
        })
        .collect();
    assert_eq!(
        copies,
        [
            &CopyAction::Enter,
            &CopyAction::Search("needle".to_owned()),
            &CopyAction::Move(CopyMotion::PageUp),
        ],
        "the old holder searches up, and gets no motion it cannot read"
    );
    let reason = client.expect("a refusal", |message| match message {
        FromDaemon::Refused { reason } => Some(reason.clone()),
        _ => None,
    });
    assert!(reason.contains("before twyx was upgraded"), "{reason}");
}

#[test]
fn a_holder_before_minor_1_gets_no_copy_mode() {
    let mut sandbox = Sandbox::new("oldcopy");
    let pane = 7;
    let hear = holder_at_minor(&sandbox, pane, 0);
    sandbox.start();
    let mut client = sandbox.connect(80, 10);
    focus_pane(&mut client, pane);
    settle(&mut client);
    client
        .send(&ToDaemon::Copy(CopyAction::Enter))
        .expect("open copy mode");
    client.type_text("k");
    let heard = heard_until_input(&hear);
    assert!(
        !heard
            .iter()
            .any(|message| matches!(message, ToHolder::Copy(_))),
        "{heard:?}"
    );
}

#[test]
fn the_wheel_and_keys_for_a_pane_in_another_tab_reach_nothing() {
    let mut sandbox = Sandbox::new("othertab");
    sandbox.start();
    let mut first = sandbox.connect(80, 12);
    let cwd = sandbox.cwd();
    let hidden = new_pane_at(
        &mut first,
        &cwd,
        sh("seq 1 100; exec cat"),
        Place::Split(Axis::Row),
    );
    first.wait_for_text(hidden, "100");
    let shown = new_pane_at(&mut first, &cwd, sh("exec cat"), Place::NewTab);
    let mut second = sandbox.connect(80, 12);
    let second_id = second.hello.client;
    focus_pane(&mut second, shown);
    second.type_text("x");
    first.wait_for_lease(Some(second_id));

    // The first client shows the new tab, not the pane's.
    first
        .send(&ToDaemon::Scroll {
            pane: hidden,
            lines: -10,
        })
        .expect("scroll");
    first
        .send(&ToDaemon::InputTo {
            pane: hidden,
            event: key('y'),
        })
        .expect("a key");
    settle(&mut first);
    assert_eq!(first.lease(), Some(second_id), "no lease for nothing sent");

    focus_pane(&mut first, hidden);
    first
        .send(&ToDaemon::Scroll {
            pane: hidden,
            lines: -5,
        })
        .expect("scroll");
    first.wait_until("the pane scrolled once", |c| c.scrolled_up(hidden) == 5);
    first
        .send(&ToDaemon::InputTo {
            pane: hidden,
            event: key('z'),
        })
        .expect("a key");
    first.wait_for_text(hidden, "z");
    assert!(!first.text(hidden).contains('y'), "{}", first.text(hidden));
}

#[test]
fn daemon_stop_returns_once_the_daemon_is_gone_so_the_next_start_is_a_new_one() {
    let mut sandbox = Sandbox::new("stopstart");
    sandbox.start();
    let old = sandbox.daemon.as_ref().expect("a daemon").id();
    // A pane, so the daemon has something to do as it stops; it keeps
    // running past the daemon.
    let mut client = sandbox.connect(80, 24);
    new_pane(&mut client, &sandbox.cwd(), "sleep 30");
    client.wait_for_pane();
    drop(client);

    let stopped = sandbox
        .command(&["daemon", "stop"])
        .stderr(Stdio::piped())
        .output()
        .expect("run daemon stop");
    assert!(
        stopped.status.success(),
        "{}",
        String::from_utf8_lossy(&stopped.stderr)
    );
    // The old daemon is gone the moment the command returns: its socket does
    // not answer and its lock is free.
    assert!(
        std::os::unix::net::UnixStream::connect(sandbox.socket()).is_err(),
        "the old daemon still answers"
    );
    let lock = std::fs::File::open(sandbox.root.join("run/twyx/twyx.lock")).expect("the lock");
    assert!(
        lock.try_lock().is_ok(),
        "the old daemon still holds its lock"
    );
    drop(lock);

    let started = sandbox
        .command(&["daemon", "start", "--json"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .expect("run daemon start");
    assert!(
        started.status.success(),
        "{}",
        String::from_utf8_lossy(&started.stderr)
    );
    let shown: serde_json::Value =
        serde_json::from_slice(&started.stdout).expect("daemon start --json");
    let new = shown["pid"].as_u64().expect("a pid");
    let mut daemon = sandbox.daemon.take().expect("the old daemon");
    let deadline = Instant::now() + Duration::from_secs(2);
    while daemon.try_wait().expect("wait for the daemon").is_none() {
        assert!(Instant::now() < deadline, "the old daemon is still running");
        std::thread::sleep(Duration::from_millis(10));
    }

    // The new daemon adopts the pane, and stops the same way.
    let mut client = sandbox.connect(80, 24);
    client.wait_for_pane();
    drop(client);
    let stopped = sandbox
        .command(&["daemon", "stop"])
        .stderr(Stdio::piped())
        .output()
        .expect("run daemon stop");
    assert_ne!(new, u64::from(old), "the next start reached the old daemon");
    assert!(
        stopped.status.success(),
        "{}",
        String::from_utf8_lossy(&stopped.stderr)
    );
}

#[test]
fn a_command_whose_reader_went_away_exits_quietly() {
    let sandbox = Sandbox::new("epipe");
    let logs = sandbox.log_dir();
    std::fs::create_dir_all(&logs).expect("create the log directory");
    let log: String = (0..2000).map(|n| format!("line {n}\n")).collect();
    std::fs::write(logs.join("daemon.log"), log).expect("write a daemon log");
    for arguments in [&["daemon", "log"][..], &["skill"][..]] {
        // A pipe whose reader is gone, as `| head -1` leaves it.
        let (reader, writer) = std::io::pipe().expect("a pipe");
        drop(reader);
        let output = sandbox
            .command(arguments)
            .stdout(writer)
            .stderr(Stdio::piped())
            .output()
            .expect("run the command");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!stderr.contains("panicked"), "{arguments:?}: {stderr}");
        assert!(output.status.success(), "{arguments:?}: {stderr}");
    }
}

/// The tab whose layout shows a pane, as the client last heard.
fn tab_of(client: &Client, pane: u64) -> Option<u64> {
    client.workspace.as_ref()?.tabs.iter().find_map(|tab| {
        tab.layout
            .leaves()
            .iter()
            .any(|leaf| leaf.terminal().map(|shown| shown.raw()) == Some(pane))
            .then_some(tab.tab)
    })
}

/// Waits for a pane the client did not know of, and gives it.
fn wait_for_new_pane(client: &mut Client, known: &[u64]) -> u64 {
    let mut created = None;
    client.wait_until("a new pane", |c| {
        created = c.panes.keys().copied().find(|pane| !known.contains(pane));
        created.is_some()
    });
    created.expect("a pane")
}

#[test]
fn a_split_and_a_new_tab_start_where_the_focused_shell_is_now() {
    let mut sandbox = Sandbox::new("splitdir");
    sandbox.start();
    let mut client = sandbox.connect(80, 12);
    let dir = sandbox.root.join("went-deeper");
    std::fs::create_dir_all(&dir).expect("create the directory");
    let shell = new_pane_at(
        &mut client,
        &sandbox.cwd(),
        Launch::Shell,
        Place::Split(Axis::Row),
    );
    client.type_text(&format!("cd '{}'; echo moved-on\r", dir.display()));
    client.wait_for_text(shell, "\nmoved-on");
    // A shell that reports its directory does so with its next prompt.
    client.wait_until("the pane named after its directory", |c| {
        c.panes[&shell].name == "went-deeper"
    });
    let focused = client.panes[&shell].clone();
    assert_eq!(focused.cwd, sandbox.cwd(), "the pane started at the root");

    for command in [
        twyx_core::keys::Command::SplitDown,
        twyx_core::keys::Command::NewTab,
    ] {
        let known: Vec<u64> = client.panes.keys().copied().collect();
        let request = twyx_protocol::client::request(command, Some(&focused), client.hello.minor)
            .expect("a request");
        assert!(
            matches!(request, ToDaemon::NewPaneBeside { .. }),
            "{request:?}"
        );
        client.send(&request).expect("ask for a pane");
        let new = wait_for_new_pane(&mut client, &known);
        client.wait_until("the new pane's focus", |c| {
            c.tab == tab_of(c, new) && c.tab.is_some()
        });
        client.type_text("basename \"$(pwd)\" | tr a-z A-Z\r");
        client.wait_for_text(new, "WENT-DEEPER");
        focus_pane(&mut client, shell);
        client.wait_until("the shell's tab", |c| c.tab == tab_of(c, shell));
    }
}

/// Types text into a pane through `pane.send`'s path, not the focus.
fn type_into(client: &mut Client, pane: u64, text: &str) {
    let input = text
        .chars()
        .map(|ch| match ch {
            '\r' => InputEvent::Key(KeyEvent::press(KeyCode::Enter, Modifiers::empty())),
            ch => key(ch),
        })
        .collect();
    client
        .send(&ToDaemon::SendToPane { pane, input })
        .expect("type into the pane");
}

#[test]
fn pane_new_inside_a_pane_goes_beside_it_and_moves_no_client() {
    let mut sandbox = Sandbox::new("beside");
    sandbox.start();
    let mut client = sandbox.connect(80, 12);
    let cwd = sandbox.cwd();
    let caller = new_pane_at(&mut client, &cwd, Launch::Shell, Place::Split(Axis::Row));
    client.wait_until("the caller's tab", |c| tab_of(c, caller).is_some());
    let caller_tab = tab_of(&client, caller).expect("the caller's tab");
    let zoomed = |c: &Client| {
        c.workspace
            .as_ref()?
            .tabs
            .iter()
            .find(|tab| tab.tab == caller_tab)?
            .layout
            .zoomed
    };
    client.send(&ToDaemon::ToggleZoom).expect("zoom the caller");
    client.wait_until("the caller zoomed", |c| zoomed(c).is_some());
    let zoom = zoomed(&client);
    let shown = new_pane_at(&mut client, &cwd, sh("exec cat"), Place::NewTab);
    client.wait_until("the new tab shown", |c| {
        c.tab.is_some() && c.tab == tab_of(c, shown)
    });
    let shown_tab = client.tab.expect("a tab");
    assert_ne!(shown_tab, caller_tab);
    let shown_leaf = client.leaf.expect("a focused leaf");

    let known: Vec<u64> = client.panes.keys().copied().collect();
    type_into(
        &mut client,
        caller,
        &format!(
            "'{}' pane new -- sh -c 'echo beside-it; exec cat'\r",
            env!("CARGO_BIN_EXE_twyx")
        ),
    );
    let new = wait_for_new_pane(&mut client, &known);
    client.wait_until("the new pane in a tab", |c| tab_of(c, new).is_some());
    assert_eq!(tab_of(&client, new), Some(caller_tab), "beside its caller");
    let caller_leaf = client
        .workspace
        .as_ref()
        .unwrap()
        .tabs
        .iter()
        .find(|tab| tab.tab == caller_tab)
        .map(|tab| tab.layout.leaves().len());
    assert_eq!(caller_leaf, Some(2), "the caller's tab has both panes");
    assert_eq!(zoomed(&client), zoom, "the caller's tab keeps its zoom");
    settle(&mut client);
    assert_eq!(client.tab, Some(shown_tab), "the client stays on its tab");
    assert_eq!(client.leaf, Some(shown_leaf), "and on its pane");

    // The new pane runs; the user sees it when they go to that tab, and
    // their focus there stays on the pane they left.
    client
        .send(&ToDaemon::SelectTab { tab: caller_tab })
        .expect("select the caller's tab");
    client.wait_until("the caller's tab shown", |c| c.tab == Some(caller_tab));
    client.wait_for_text(new, "beside-it");
    let focused = client.leaf.and_then(|leaf| {
        client
            .workspace
            .as_ref()?
            .tabs
            .iter()
            .find_map(|tab| tab.layout.leaf(leaf))
            .and_then(|leaf| leaf.terminal())
    });
    assert_eq!(focused.map(|pane| pane.raw()), Some(caller));
}

/// The ids of the client's tabs, in order.
fn tab_order(client: &Client) -> Vec<u64> {
    client
        .workspace
        .as_ref()
        .map(|workspace| workspace.tabs.iter().map(|tab| tab.tab).collect())
        .unwrap_or_default()
}

#[test]
fn tabs_move_and_keep_their_order_after_the_daemon_restarts() {
    let mut sandbox = Sandbox::new("movetab");
    sandbox.start();
    let mut client = sandbox.connect(80, 10);
    let cwd = sandbox.cwd();
    new_pane_at(&mut client, &cwd, sh("exec cat"), Place::Split(Axis::Row));
    new_pane_at(&mut client, &cwd, sh("exec cat"), Place::NewTab);
    new_pane_at(&mut client, &cwd, sh("exec cat"), Place::NewTab);
    client.wait_until("three tabs", |c| c.tab_count() == 3);
    let [a, b, c] = <[u64; 3]>::try_from(tab_order(&client)).expect("three tabs");

    let moved = |client: &mut Client, message: ToDaemon, order: [u64; 3]| {
        client.send(&message).expect("move a tab");
        client.wait_until(&format!("the order {order:?}"), |client| {
            tab_order(client) == order
        });
    };
    moved(&mut client, ToDaemon::MoveTab { tab: a, to: 2 }, [b, c, a]);
    moved(&mut client, ToDaemon::MoveTab { tab: c, to: 0 }, [c, b, a]);
    // Past the end is the end.
    moved(&mut client, ToDaemon::MoveTab { tab: c, to: 99 }, [b, a, c]);
    // The shown tab moves one place, and wraps at the ends.
    client
        .send(&ToDaemon::SelectTab { tab: a })
        .expect("show a");
    client.wait_until("a shown", |client| client.tab == Some(a));
    moved(
        &mut client,
        ToDaemon::ShiftTab { forward: false },
        [a, b, c],
    );
    moved(
        &mut client,
        ToDaemon::ShiftTab { forward: false },
        [b, c, a],
    );
    moved(&mut client, ToDaemon::ShiftTab { forward: true }, [a, b, c]);
    moved(&mut client, ToDaemon::ShiftTab { forward: true }, [b, a, c]);
    assert_eq!(
        client.tab,
        Some(a),
        "moving a tab does not change the tab shown"
    );

    drop(client);
    sandbox.kill();
    sandbox.start();
    let mut client = sandbox.connect(80, 10);
    client.wait_until("the workspace", |client| client.tab_count() == 3);
    assert_eq!(
        tab_order(&client),
        [b, a, c],
        "the order outlives the daemon"
    );
}

/// The leaf that shows a pane.
fn leaf_of(client: &Client, pane: u64) -> twyx_core::layout::LeafId {
    client
        .workspace
        .as_ref()
        .and_then(|workspace| {
            workspace
                .tabs
                .iter()
                .flat_map(|tab| tab.layout.leaves())
                .find(|leaf| leaf.terminal().map(|shown| shown.raw()) == Some(pane))
        })
        .expect("a leaf for the pane")
        .id
}

/// Asks to close, and gives the question the daemon answers with.
fn ask_close(client: &mut Client, what: Closing) -> (Closing, Vec<String>) {
    client
        .send(&ToDaemon::Close { what, ask: true })
        .expect("ask to close");
    client.expect("a question before closing", |message| match message {
        FromDaemon::ConfirmClose { what, programs } => Some((*what, programs.clone())),
        _ => None,
    })
}

/// Asks to close a tab until the programs it names pass `done`.
fn wait_for_programs(client: &mut Client, tab: u64, done: impl Fn(&[String]) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let (_, programs) = ask_close(client, Closing::Tab(tab));
        if done(&programs) {
            return;
        }
        assert!(Instant::now() < deadline, "the tab runs {programs:?}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn closing_a_pane_or_a_tab_that_runs_a_program_asks_first() {
    let mut sandbox = Sandbox::new("confirm");
    sandbox.start();
    let mut client = sandbox.connect(120, 12);
    let cwd = sandbox.cwd();
    let ended = new_pane_at(&mut client, &cwd, sh("exit 3"), Place::Split(Axis::Row));
    let busy = new_pane_at(&mut client, &cwd, sh("exec cat"), Place::Split(Axis::Row));
    let shell = new_pane_at(&mut client, &cwd, Launch::Shell, Place::Split(Axis::Row));
    client.wait_until("the command ended", |c| {
        c.panes.get(&ended).map(|info| info.state.clone()) == Some(PaneState::Exited { code: 3 })
    });
    let tab = tab_of(&client, busy).expect("a tab");

    // An ended pane closes at once.
    client
        .send(&ToDaemon::Close {
            what: Closing::Leaf(leaf_of(&client, ended)),
            ask: true,
        })
        .expect("close the ended pane");
    client.wait_until("the ended pane closed", |c| !c.panes.contains_key(&ended));

    // A pane that runs its command asks, and stays.
    let busy_leaf = leaf_of(&client, busy);
    let (what, programs) = ask_close(&mut client, Closing::Leaf(busy_leaf));
    assert_eq!(what, Closing::Leaf(busy_leaf));
    assert!(!programs.is_empty());
    assert!(client.panes.contains_key(&busy));

    // A shell asks while it runs a program, and not at its prompt. The
    // shell has the focus.
    client.type_text("sleep 30\r");
    wait_for_programs(&mut client, tab, |programs| {
        programs.iter().any(|program| program == "sleep")
    });
    let shell_leaf = leaf_of(&client, shell);
    assert_eq!(
        ask_close(&mut client, Closing::FocusedPane),
        (Closing::Leaf(shell_leaf), vec!["sleep".to_owned()])
    );
    client
        .send(&ToDaemon::Input(InputEvent::Key(KeyEvent::press(
            KeyCode::Char('c'),
            Modifiers::CTRL,
        ))))
        .expect("interrupt sleep");
    wait_for_programs(&mut client, tab, |programs| {
        !programs.iter().any(|program| program == "sleep")
    });
    client
        .send(&ToDaemon::Close {
            what: Closing::Leaf(shell_leaf),
            ask: true,
        })
        .expect("close the shell");
    client.wait_until("the idle shell closed", |c| !c.panes.contains_key(&shell));

    // The tab asks for its busy pane; once confirmed, it closes.
    let (what, _) = ask_close(&mut client, Closing::FocusedTab);
    assert_eq!(what, Closing::Tab(tab));
    assert!(client.panes.contains_key(&busy));
    client
        .send(&ToDaemon::Close { what, ask: false })
        .expect("close the tab");
    client.wait_until("the tab closed", |c| !c.panes.contains_key(&busy));
}

#[test]
fn a_bell_in_a_background_tab_rings_once_and_marks_the_pane_until_it_is_seen() {
    let mut sandbox = Sandbox::new("bell");
    sandbox.start();
    let mut client = sandbox.connect(80, 10);
    let cwd = sandbox.cwd();
    let ring = sandbox.root.join("ring");
    let notify = sandbox.root.join("notify");
    let wait = |file: &Path| format!("while [ ! -e '{}' ]; do sleep 0.05; done", file.display());
    let script = format!(
        "{}; printf '\\a'; sleep 0.3; printf '\\a'; {}; printf '\\033]9;build ended\\033\\\\'; exec cat",
        wait(&ring),
        wait(&notify)
    );
    let bell = new_pane_at(&mut client, &cwd, sh(&script), Place::Split(Axis::Row));
    client.wait_until("its tab", |c| c.tab.is_some());
    let bell_tab = client.tab.expect("a tab");
    new_pane_at(&mut client, &cwd, sh("exec cat"), Place::NewTab);
    client.wait_until("the new tab shown", |c| {
        c.tab.is_some() && c.tab != Some(bell_tab)
    });

    std::fs::write(&ring, "").expect("ring");
    client.wait_until("the pane marked", |c| c.bells == vec![bell]);
    // Two bells a moment apart ring the terminal once.
    let quiet = Instant::now() + Duration::from_millis(1500);
    while client.pump_before(quiet) {}
    assert_eq!(client.rung, vec![bell]);

    // Its notification goes out as an agent's would.
    std::fs::write(&notify, "").expect("notify");
    client.wait_until("the notification", |c| !c.notices.is_empty());
    assert!(
        client.notices[0].0.starts_with("build ended · "),
        "{:?}",
        client.notices
    );
    assert!(!client.notices[0].1, "without a sound");

    // Seen, the mark goes.
    client
        .send(&ToDaemon::SelectTab { tab: bell_tab })
        .expect("select the bell's tab");
    client.wait_until("the mark gone", |c| c.bells.is_empty());

    // A client that comes is told of the marks even when there are none:
    // one that comes back after a restart still shows the old ones.
    let mut second = sandbox.connect(80, 10);
    let panes = second.expect("the bell marks", |message| match message {
        FromDaemon::Bells { panes } => Some(panes.clone()),
        _ => None,
    });
    assert_eq!(panes, Vec::<u64>::new());
}
