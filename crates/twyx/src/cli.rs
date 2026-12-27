//! Command line parsing and dispatch.

use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};

use serde::Deserialize;
use serde_json::{Value, json};
use twyx_core::agent::{AgentKinds, AgentState};
use twyx_core::pane::PaneId;
use twyx_core::paths::Paths;
use twyx_core::theme::Variant;
use twyx_holder::engine::Geometry;
use twyx_holder::pty::Spawn;
use twyx_protocol::api;
use twyx_protocol::client::{
    AgentEvent, AgentInfo, InboxItem, PaneInfo, PaneState, TabInfo, ToDaemon,
};
use twyx_protocol::connection as client;

use crate::projects::{Connection, print_json};

#[derive(Debug, Parser)]
#[command(
    name = "twyx",
    version,
    about = "A developer workspace",
    args_conflicts_with_subcommands = true,
    after_help = "Run with no command, twyx attaches this terminal: in a Git repository to its \
                  workspace, elsewhere to the one used last. Inside a twyx pane it refuses, \
                  as the pane is already in twyx; the commands work there."
)]
pub(crate) struct Cli {
    /// Attach even inside a twyx pane, as a client of the daemon that runs
    /// the pane. The client can show its own pane.
    #[arg(long)]
    nested: bool,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Start, stop and inspect the daemon.
    Daemon {
        #[command(subcommand)]
        command: DaemonCommand,
    },
    /// Work with panes.
    Pane {
        #[command(subcommand)]
        command: PaneCommand,
    },
    /// Work with the tabs of the current directory's workspace.
    Tab {
        #[command(subcommand)]
        command: TabCommand,
    },
    /// Print the daemon's events as JSON lines until it stops.
    Events {
        /// An event kind to print: agent, pane, workspace, overview, inbox,
        /// check, ship or loop. Every kind when left out.
        #[arg(long = "kind")]
        kinds: Vec<String>,
        /// The output is JSON lines already; this is accepted for
        /// uniformity.
        #[arg(long)]
        json: bool,
    },
    /// Attach this terminal to a workspace; the active one when left out.
    Attach {
        /// A workspace id or name, a project name, a worktree name or
        /// branch, or a path; `<machine>:<name>` on another machine.
        target: Option<String>,
    },
    /// Show the workspaces and agents of other machines, over SSH.
    Machine {
        #[command(subcommand)]
        command: crate::machines::MachineCommand,
    },
    /// Open the project a path is in and show its workspace: outside twyx,
    /// attach this terminal to it; inside a pane, show it in the client that
    /// last had input.
    Open {
        /// A path in a repository, or a plain directory. A Markdown file
        /// also shows as a document.
        #[arg(default_value = ".")]
        path: PathBuf,
        /// Only record it; switch no client and attach nothing.
        #[arg(long)]
        no_switch: bool,
        #[arg(long)]
        json: bool,
    },
    /// List projects, worktrees and workspaces, with branch and dirty state.
    Ls {
        #[arg(long)]
        json: bool,
    },
    /// Work with workspaces.
    Workspace {
        #[command(subcommand)]
        command: crate::projects::WorkspaceCommand,
    },
    /// Work with the worktrees of a project.
    Worktree {
        #[command(subcommand)]
        command: crate::projects::WorktreeCommand,
    },
    /// List, run and trust recipes.
    Recipe {
        #[command(subcommand)]
        command: crate::recipes::RecipeCommand,
    },
    /// Work with pane history.
    History {
        #[command(subcommand)]
        command: HistoryCommand,
    },
    /// Report an agent's state for the pane this runs in. Agent
    /// integrations run this from their hooks.
    Notify {
        #[arg(value_enum)]
        event: NotifyEvent,
        /// The agent kind; needed when the pane has no agent session yet.
        #[arg(long)]
        agent: Option<String>,
        /// The agent's own reference to its session, for resume.
        #[arg(long)]
        session: Option<String>,
        /// Read a JSON object from stdin and take the session reference from
        /// this field, as a hook gets it.
        #[arg(long, value_name = "FIELD", conflicts_with = "session")]
        session_from_stdin: Option<String>,
    },
    /// List the inbox: the agent sessions and panes that need you, newest
    /// first.
    Inbox {
        #[arg(long)]
        json: bool,
    },
    /// Review the changes of the current worktree since its base.
    Review {
        #[command(subcommand)]
        command: crate::review::ReviewCommand,
    },
    /// Run the checks of the current worktree and read their results.
    Check {
        #[command(subcommand)]
        command: crate::checks::CheckCommand,
    },
    /// Start tasks: a worktree per agent, with the prompt.
    Task {
        #[command(subcommand)]
        command: crate::tasks::TaskCommand,
    },
    /// Start, list, show, stop and continue loops: an agent run as fresh
    /// steps until it reports done or the loop reaches its cap.
    Loop {
        #[command(subcommand)]
        command: crate::loops::LoopCommand,
    },
    /// Report how a loop step ended, from the pane it runs in.
    Step {
        #[command(subcommand)]
        command: crate::loops::StepCommand,
    },
    /// Install, show and remove agent integrations.
    Integration {
        #[command(subcommand)]
        command: crate::integrations::IntegrationCommand,
    },
    /// Print what the outer terminal supports.
    Doctor,
    /// Print a skill file that teaches an agent to use twyx; `setup` prints
    /// the one that sets a repository up for twyx.
    Skill {
        #[arg(value_enum)]
        which: Option<Skill>,
    },
    /// Show the theme specimen: the chrome over sample panes.
    Specimen {
        /// Paint a reference sheet instead of drawing on the terminal's own
        /// paper.
        #[arg(long, value_enum)]
        paper: Option<Paper>,
    },
    /// Run one pane holder. The daemon starts these; running one by hand has
    /// no daemon to adopt it.
    #[command(hide = true)]
    Holder {
        /// The pane this holder owns.
        #[arg(long)]
        pane: String,
        /// The socket the daemon connects to.
        #[arg(long)]
        socket: PathBuf,
        /// Columns of the pane.
        #[arg(long, default_value_t = 80)]
        cols: u16,
        /// Rows of the pane.
        #[arg(long, default_value_t = 24)]
        rows: u16,
        /// Directory the command starts in.
        #[arg(long)]
        cwd: Option<PathBuf>,
        /// Lines of scrollback to keep.
        #[arg(long)]
        scrollback_lines: Option<u32>,
        /// The most scrollback in bytes, below what the lines may take.
        #[arg(long)]
        scrollback_bytes: Option<usize>,
        /// Where to write the pane's history.
        #[arg(long)]
        history: Option<PathBuf>,
        /// A history to show above the new output, for a pane that runs again.
        #[arg(long)]
        after: Option<PathBuf>,
        /// A variable for the command: NAME takes its value from this
        /// process's environment; NAME=VALUE sets it.
        #[arg(long = "env")]
        env: Vec<String>,
        /// The paper and ink the command reads, as RRGGBB:RRGGBB.
        #[arg(long)]
        colours: Option<String>,
        /// Start the command, a shell alone, as a login shell.
        #[arg(long)]
        login: bool,
        /// The command and its arguments.
        #[arg(trailing_var_arg = true, allow_hyphen_values = true, required = true)]
        argv: Vec<String>,
    },
}

#[derive(Debug, Clone, Copy, clap::ValueEnum)]
enum PanePlace {
    /// Split the focused pane, the new one to the right.
    Right,
    /// Split the focused pane, the new one below.
    Down,
    /// Stack it with the focused pane.
    Stack,
    /// Float it over the tab.
    Float,
    /// Open it in a new tab.
    Tab,
}

#[derive(Debug, Clone, Copy, clap::ValueEnum)]
enum NotifyEvent {
    Working,
    AwaitingApproval,
    AwaitingPrompt,
    TurnFinished,
    Error,
    /// Only the session reference.
    Session,
    /// A tool ran: working, if the agent waited for an approval.
    ToolFinished,
}

/// The agent states `twyx pane wait` takes.
#[derive(Debug, Clone, Copy, clap::ValueEnum)]
enum WaitedState {
    Working,
    AwaitingApproval,
    AwaitingPrompt,
}

impl WaitedState {
    fn state(self) -> AgentState {
        match self {
            WaitedState::Working => AgentState::Working,
            WaitedState::AwaitingApproval => AgentState::AwaitingApproval,
            WaitedState::AwaitingPrompt => AgentState::AwaitingPrompt,
        }
    }
}

#[derive(Debug, Clone, Copy, clap::ValueEnum)]
enum Skill {
    /// Write a repository's checks, worktree setup and recipes.
    Setup,
}

#[derive(Debug, Clone, Copy, clap::ValueEnum)]
enum Paper {
    Light,
    Dark,
}

#[derive(Debug, Subcommand)]
enum HistoryCommand {
    /// Delete every pane's history. Running panes start a new one.
    Purge {
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Subcommand)]
enum TabCommand {
    /// List the tabs.
    List {
        #[arg(long)]
        json: bool,
    },
    /// Show a tab in the client that last had input.
    Select {
        /// The tab's id, as `twyx tab list` shows it.
        tab: u64,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Subcommand)]
enum DaemonCommand {
    /// Run the daemon in the foreground.
    Run,
    /// Start the daemon in the background.
    Start {
        #[arg(long)]
        json: bool,
    },
    /// Join standard input and output to the daemon, which starts when none
    /// runs: how a client on another machine reaches it over SSH.
    Connect,
    /// Stop the daemon. Panes keep running.
    Stop {
        #[arg(long)]
        json: bool,
    },
    /// Report whether the daemon runs, and any holders too old to adopt.
    Status {
        #[arg(long)]
        json: bool,
    },
    /// End the holders too old for this daemon to adopt, with their panes.
    KillLegacy {
        #[arg(long)]
        json: bool,
    },
    /// Print the end of the daemon's log, or of one pane's holder.
    Log {
        /// The pane whose holder log to print.
        #[arg(long)]
        pane: Option<String>,
        /// How many lines from the end.
        #[arg(long, default_value_t = 50)]
        lines: usize,
    },
}

#[derive(Debug, Subcommand)]
enum PaneCommand {
    /// Start a pane. Run inside a pane, it goes beside that pane, in its
    /// tab; elsewhere, beside the focused pane of the tab the user last
    /// looked at.
    New {
        /// Directory the command starts in.
        #[arg(long)]
        cwd: Option<PathBuf>,
        /// Where the pane goes, next to the pane it goes beside.
        #[arg(long, value_enum, default_value_t = PanePlace::Right)]
        place: PanePlace,
        /// The pane it goes beside, in that pane's tab. No client changes
        /// tab or focus for it. Inside a pane, the default is that pane.
        #[arg(long, value_name = "PANE")]
        beside: Option<u64>,
        /// Keep no history of this pane on disk.
        #[arg(long)]
        no_history: bool,
        #[arg(long)]
        json: bool,
        /// The command and its arguments. The login shell when empty.
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        argv: Vec<String>,
    },
    /// List the panes.
    List {
        #[arg(long)]
        json: bool,
    },
    /// Kill a pane's process.
    Kill {
        /// The pane to kill.
        pane: u64,
        #[arg(long)]
        json: bool,
    },
    /// Show a pane in the client that last had input.
    Focus {
        /// The pane's id, as `twyx pane list` shows it.
        pane: u64,
        #[arg(long)]
        json: bool,
    },
    /// Type text and keys into a pane, through the same queue as a client's
    /// keys.
    Send {
        /// The pane's id, as `twyx pane list` shows it.
        pane: u64,
        /// Text to type.
        #[arg(long)]
        text: Option<String>,
        /// Send the text as one paste instead of typing it.
        #[arg(long, requires = "text")]
        paste: bool,
        /// A key to press after the text, such as enter or ctrl-c. Repeat
        /// it for more keys.
        #[arg(long = "key")]
        keys: Vec<String>,
        #[arg(long)]
        json: bool,
    },
    /// Print a pane's text: its screen, or the last lines of its history
    /// and screen. A line the pane wrapped prints as one line.
    Read {
        /// The pane to read; `twyx pane list` gives the IDs.
        pane: u64,
        /// The last N lines, counted up from the last line with text.
        #[arg(long, value_name = "N", conflicts_with = "scrollback")]
        lines: Option<u32>,
        /// The whole history and the screen.
        #[arg(long)]
        scrollback: bool,
        /// Keep colours and styles as escape sequences.
        #[arg(long)]
        ansi: bool,
        #[arg(long)]
        json: bool,
    },
    /// Wait until a line of a pane matches a regular expression, and print
    /// that line, or until the agent in it reaches a state. Exits non-zero
    /// when the time is up or the pane ends first.
    Wait {
        /// The pane to watch.
        pane: u64,
        /// The regular expression a line must match.
        #[arg(long, required_unless_present = "state", conflicts_with = "state")]
        text: Option<String>,
        /// The agent state to wait for. A state the agent is in already
        /// counts.
        #[arg(long)]
        state: Option<WaitedState>,
        /// Seconds to wait.
        #[arg(long, value_name = "SECONDS", default_value_t = 30.0)]
        timeout: f64,
        /// How many of the last lines, the screen and the history above
        /// it, to look at.
        #[arg(long, value_name = "N", default_value_t = 100)]
        lines: u32,
        #[arg(long)]
        json: bool,
    },
}

pub fn run() -> Result<()> {
    let cli = Cli::parse();
    let Some(command) = cli.command else {
        let paths = Paths::discover()?;
        // A client inside one of its own daemon's panes can show the very
        // tab it sits in, and fights the client outside for the size lease.
        if !cli.nested && in_own_pane(&paths) {
            bail!(
                "this terminal is already a twyx pane: use the prefix keys here, `twyx open <path>` \
                 or `twyx workspace switch` to show another workspace, or `twyx --nested` to \
                 attach a client anyway"
            );
        }
        // In a repository, twyx shows that directory's workspace; elsewhere,
        // and inside a twyx pane, the last one.
        if std::env::var_os("TWYX_PANE_ID").is_none()
            && let Ok(here) = std::env::current_dir()
            && twyx_core::paths::in_repository(&here)
        {
            return crate::projects::open(&here, false, false);
        }
        return twyx_tui::app::attach(&paths, None, None);
    };
    match command {
        Command::Daemon { command } => daemon(command),
        Command::Machine { command } => crate::machines::run(command),
        Command::Pane { command } => pane(command),
        Command::Attach { target } => crate::projects::attach(target.as_deref()),
        Command::Open {
            path,
            no_switch,
            json,
        } => crate::projects::open(&path, no_switch, json),
        Command::Ls { json } => crate::projects::ls(json),
        Command::Workspace { command } => crate::projects::workspace(command),
        Command::Worktree { command } => crate::projects::worktree(command),
        Command::Recipe { command } => crate::recipes::recipe(command),
        Command::History {
            command: HistoryCommand::Purge { json },
        } => {
            let paths = Paths::discover()?;
            let () = crate::projects::connect(&paths)?.call("history.purge", &Value::Null)?;
            done(json, "deleted all pane history")
        }
        Command::Tab { command } => tab(command),
        Command::Events { kinds, json: _ } => events(kinds),
        Command::Notify {
            event,
            agent,
            session,
            session_from_stdin,
        } => {
            let (session, hook) = match session_from_stdin {
                Some(field) => from_stdin(&field)?,
                None => (session, None),
            };
            // Claude Code's post-tool hooks of integration version 2 and
            // earlier report `working`; the hook's own event says what it
            // means.
            let event = match (event, hook.as_deref()) {
                (NotifyEvent::Working, Some("PostToolUse" | "PostToolUseFailure")) => {
                    NotifyEvent::ToolFinished
                }
                (event, _) => event,
            };
            notify(event, agent, session)
        }
        Command::Integration { command } => crate::integrations::integration(command),
        Command::Inbox { json } => inbox(json),
        Command::Task { command } => crate::tasks::task(command),
        Command::Loop { command } => crate::loops::command(command),
        Command::Step { command } => crate::loops::step(command),
        Command::Review { command } => crate::review::review(command),
        Command::Check { command } => crate::checks::check(command),
        Command::Doctor => twyx_tui::app::doctor(),
        Command::Skill { which } => {
            crate::put(match which {
                None => twyx_core::integration::SKILL,
                Some(Skill::Setup) => twyx_core::integration::SETUP_SKILL,
            });
            Ok(())
        }
        Command::Specimen { paper } => twyx_tui::specimen::run(paper.map(|paper| match paper {
            Paper::Light => Variant::Light,
            Paper::Dark => Variant::Dark,
        })),
        Command::Holder {
            pane,
            socket,
            cols,
            rows,
            cwd,
            scrollback_lines,
            scrollback_bytes,
            history,
            after,
            env,
            colours,
            login,
            argv,
        } => holder(HolderArgs {
            pane,
            socket,
            cols,
            rows,
            cwd,
            scrollback_lines,
            scrollback_bytes,
            history,
            after,
            env,
            colours,
            login,
            argv,
        }),
    }
}

/// Whether this process runs in a pane of the daemon at `paths`: a pane
/// sets `TWYX_PANE_ID`, and `TWYX_SOCKET` to its daemon's socket. A pane of
/// another daemon, as one with its own runtime directory, does not count.
fn in_own_pane(paths: &Paths) -> bool {
    in_pane_of(
        std::env::var_os("TWYX_PANE_ID").as_deref(),
        std::env::var_os("TWYX_SOCKET").as_deref(),
        &paths.socket(),
    )
}

fn in_pane_of(
    pane: Option<&std::ffi::OsStr>,
    socket: Option<&std::ffi::OsStr>,
    daemon: &std::path::Path,
) -> bool {
    let (Some(pane), Some(socket)) = (pane, socket) else {
        return false;
    };
    if pane.is_empty() || socket.is_empty() {
        return false;
    }
    let socket = std::path::Path::new(socket);
    socket == daemon
        || matches!(
            (socket.canonicalize(), daemon.canonicalize()),
            (Ok(socket), Ok(daemon)) if socket == daemon
        )
}

/// How long `twyx daemon stop` waits for the daemon to exit.
const STOP_WAIT: std::time::Duration = std::time::Duration::from_secs(10);

fn daemon(command: DaemonCommand) -> Result<()> {
    let paths = Paths::discover()?;
    match command {
        DaemonCommand::Run => {
            // The daemon outlives the shell that started it.
            let _ = rustix::process::setsid();
            twyx_daemon::daemon::run(paths)
        }
        DaemonCommand::Start { json } => {
            let connection = client::attach_api(&paths)?;
            let pid = connection.welcome.pid;
            if json {
                return print_json(&json!({ "pid": pid }));
            }
            say!("daemon running, pid {pid}");
            Ok(())
        }
        DaemonCommand::Connect => crate::machines::connect(&paths),
        DaemonCommand::Stop { json } => {
            if twyx_protocol::peer::dial(&paths.socket()).is_ok() {
                let pid = match client::connect(&paths.socket(), 80, 24, false, None) {
                    Ok(mut connection) => {
                        connection.send(&ToDaemon::Shutdown)?;
                        connection.hello.pid
                    }
                    // A daemon of another major still says who it is.
                    Err(error) => match error.downcast_ref::<client::Unsupported>() {
                        Some(unsupported) => {
                            if let Some(pid) =
                                rustix::process::Pid::from_raw(unsupported.pid as i32)
                            {
                                rustix::process::kill_process(pid, rustix::process::Signal::TERM)
                                    .context("stop the daemon")?;
                            }
                            unsupported.pid
                        }
                        None => return Err(error),
                    },
                };
                // The next `twyx` must start a new daemon, not reach this
                // one as it ends. Panes keep running and are not waited for.
                match client::wait_gone(&paths, pid, STOP_WAIT) {
                    Ok(None) => {}
                    Ok(Some(next)) => {
                        return done(
                            json,
                            &format!("daemon stopped; an open twyx started a new one, pid {next}"),
                        );
                    }
                    Err(left) => bail!(
                        "the daemon, pid {pid}, has not gone {} seconds after it was asked to stop: {left}; `kill {pid}` ends it, and the panes keep running",
                        STOP_WAIT.as_secs()
                    ),
                }
            }
            done(json, "daemon stopped")
        }
        DaemonCommand::KillLegacy { json } => {
            let mut connection = crate::projects::connect(&paths)?;
            let count = status(&mut connection)?.legacy.len();
            let () = connection.call("daemon.kill_legacy", &Value::Null)?;
            if json {
                return print_json(&json!({ "ended": count }));
            }
            say!(
                "ended {count} legacy holder{}",
                if count == 1 { "" } else { "s" }
            );
            Ok(())
        }
        DaemonCommand::Status { json } => {
            // A bad config falls back to the defaults, and a bad binding is
            // skipped; say so here, every one in full.
            let (config, warnings) =
                match twyx_core::config::load(&paths.config.join("config.toml")) {
                    Ok(config) => (
                        None,
                        config
                            .warnings
                            .iter()
                            .map(ToString::to_string)
                            .collect::<Vec<_>>(),
                    ),
                    Err(error) => (Some(error.to_string()), Vec::new()),
                };
            if !json {
                if let Some(error) = &config {
                    say!("config: {error}; the defaults apply");
                }
                for warning in &warnings {
                    say!("config: {warning}");
                }
            }
            match client::connect(&paths.socket(), 80, 24, false, None) {
                Ok(connection) => {
                    let hello = &connection.hello;
                    if json {
                        return print_json(&json!({
                            "running": true,
                            "pid": hello.pid,
                            "build": hello.build,
                            "panes": hello.panes.len(),
                            "legacy": hello.legacy,
                            "config_error": config,
                            "config_warnings": warnings,
                            "log": paths.daemon_log(),
                        }));
                    }
                    let plural = if hello.panes.len() == 1 { "" } else { "s" };
                    say!(
                        "running pid {} with {} pane{plural}",
                        hello.pid,
                        hello.panes.len()
                    );
                    for holder in &hello.legacy {
                        let pid = holder
                            .pid
                            .map_or_else(|| "unknown".to_owned(), |pid| pid.to_string());
                        say!(
                            "legacy holder {} speaks protocol {}, pid {pid}; twyx daemon kill-legacy ends it",
                            holder.socket,
                            holder.major
                        );
                    }
                    if hello.build != twyx_protocol::BUILD_ID {
                        say!(
                            "build {}, not this build {}",
                            hello.build,
                            twyx_protocol::BUILD_ID
                        );
                    }
                }
                Err(error) => {
                    let unsupported = error.downcast_ref::<client::Unsupported>();
                    if json {
                        return print_json(&json!({
                            "running": unsupported.is_some(),
                            "pid": unsupported.map(|unsupported| unsupported.pid),
                            "log": paths.daemon_log(),
                        }));
                    }
                    match unsupported {
                        Some(unsupported) => say!("running, {unsupported}"),
                        None => say!("stopped"),
                    }
                }
            }
            say!("log: {}", paths.daemon_log().display());
            Ok(())
        }
        DaemonCommand::Log { pane, lines } => {
            let path = match pane {
                Some(pane) => paths.pane_log(
                    pane.parse::<PaneId>()
                        .map_err(|_| anyhow::anyhow!("{pane} is not a pane id"))?,
                ),
                None => paths.daemon_log(),
            };
            let text = match std::fs::read_to_string(&path) {
                Ok(text) => text,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
                Err(error) => {
                    return Err(error).with_context(|| format!("read {}", path.display()));
                }
            };
            eprintln!("{}", path.display());
            let all: Vec<&str> = text.lines().collect();
            for line in &all[all.len().saturating_sub(lines)..] {
                say!("{line}");
            }
            Ok(())
        }
    }
}

/// What `daemon.status` answers.
#[derive(Debug, Deserialize)]
struct DaemonStatus {
    legacy: Vec<twyx_protocol::client::LegacyHolder>,
}

fn status(connection: &mut Connection) -> Result<DaemonStatus> {
    connection.call("daemon.status", &Value::Null)
}

/// The end of a command with nothing to report but that it ran.
fn done(json: bool, text: &str) -> Result<()> {
    if json {
        return print_json(&Value::Null);
    }
    say!("{text}");
    Ok(())
}

fn tab(command: TabCommand) -> Result<()> {
    let paths = Paths::discover()?;
    let mut connection = crate::projects::connect(&paths)?;
    match command {
        TabCommand::List { json } => {
            let workspace = crate::recipes::here(&mut connection)?;
            let tabs: Vec<TabInfo> =
                connection.call("tab.list", &api::WorkspaceRef { workspace })?;
            if json {
                return print_json(&tabs);
            }
            for tab in &tabs {
                let panes = tab.layout.panes().len();
                let name = if tab.name.is_empty() { "-" } else { &tab.name };
                say!(
                    "{}  {name}  {panes} pane{}",
                    tab.tab,
                    if panes == 1 { "" } else { "s" }
                );
            }
            Ok(())
        }
        TabCommand::Select { tab, json } => {
            let () = connection.call("tab.select", &api::TabRef { tab })?;
            done(json, &format!("tab {tab} shown"))
        }
    }
}

fn events(kinds: Vec<String>) -> Result<()> {
    let paths = Paths::discover()?;
    let mut connection = crate::projects::connect(&paths)?;
    let () = connection.call("events.subscribe", &api::Subscribe { kinds })?;
    loop {
        let event = connection.event()?;
        say!(
            "{}",
            serde_json::to_string(&event).context("write an event")?
        );
    }
}

fn pane(command: PaneCommand) -> Result<()> {
    let paths = Paths::discover()?;
    let mut connection = crate::projects::connect(&paths)?;
    match command {
        PaneCommand::New {
            cwd,
            place,
            beside,
            no_history,
            json,
            argv,
        } => {
            let cwd = match cwd {
                Some(cwd) => cwd,
                None => std::env::current_dir().context("current directory")?,
            };
            let beside = match beside {
                Some(_) if connection.welcome.minor < 1 => bail!(
                    "this daemon is too old for --beside; `twyx daemon stop` ends it and the next command starts the new one"
                ),
                Some(pane) => Some(pane),
                None => calling_pane(&mut connection)?,
            };
            let info: PaneInfo = connection.call(
                "pane.new",
                &api::NewPane {
                    argv,
                    cwd: cwd.to_string_lossy().into_owned(),
                    place: match place {
                        PanePlace::Right => api::PanePlace::Right,
                        PanePlace::Down => api::PanePlace::Down,
                        PanePlace::Stack => api::PanePlace::Stack,
                        PanePlace::Float => api::PanePlace::Float,
                        PanePlace::Tab => api::PanePlace::Tab,
                    },
                    history: !no_history,
                    beside,
                },
            )?;
            if json {
                return print_json(&info);
            }
            say!("{}", info.pane);
            Ok(())
        }
        PaneCommand::List { json } => {
            let panes: Vec<PaneInfo> = connection.call("pane.list", &Value::Null)?;
            if json {
                return print_json(&panes);
            }
            if panes.is_empty() {
                say!("no panes");
                return Ok(());
            }
            for pane in panes {
                say!(
                    "{} {}x{} {}{}",
                    pane.pane,
                    pane.cols,
                    pane.rows,
                    state(&pane.state),
                    agent(pane.agent.as_ref())
                );
            }
            Ok(())
        }
        PaneCommand::Kill { pane, json } => {
            let () = connection.call("pane.kill", &api::PaneRef { pane })?;
            done(json, &format!("killed pane {pane}"))
        }
        PaneCommand::Focus { pane, json } => {
            let () = connection.call("pane.focus", &api::PaneRef { pane })?;
            done(json, &format!("pane {pane} shown"))
        }
        PaneCommand::Send {
            pane,
            text,
            paste,
            keys,
            json,
        } => {
            let () = connection.call(
                "pane.send",
                &api::SendToPane {
                    pane,
                    text,
                    paste,
                    keys,
                },
            )?;
            done(json, &format!("sent to pane {pane}"))
        }
        PaneCommand::Read {
            pane,
            lines,
            scrollback,
            ansi,
            json,
        } => {
            needs_minor(&connection, 2, "pane read")?;
            let read: api::PaneText = connection.call(
                "pane.read",
                &api::ReadPane {
                    pane,
                    lines,
                    scrollback,
                    ansi,
                },
            )?;
            if json {
                return print_json(&read);
            }
            if read.truncated {
                eprintln!("twyx: the text is longer than one read gives; this is its end");
            }
            // Escape sequences are what --ansi asks for; plain text is
            // printed as `say!` prints, with any control character shown.
            let mut text = read.text;
            if !text.is_empty() && !text.ends_with('\n') {
                text.push('\n');
            }
            if ansi {
                crate::put(&text);
            } else {
                crate::put(&twyx_core::text::printable(&text));
            }
            Ok(())
        }
        PaneCommand::Wait {
            pane,
            text,
            state,
            timeout,
            lines,
            json,
        } => {
            if let Some(state) = state {
                needs_minor(&connection, 3, "pane wait --state")?;
                let reached: api::PaneReached = connection.call(
                    "pane.wait",
                    &api::WaitForText {
                        pane,
                        state: Some(state.state().name().to_owned()),
                        timeout: Some(timeout),
                        ..api::WaitForText::default()
                    },
                )?;
                if json {
                    return print_json(&reached);
                }
                say!("{}", reached.state);
                return Ok(());
            }
            needs_minor(&connection, 2, "pane wait")?;
            let found: api::PaneMatch = connection.call(
                "pane.wait",
                &api::WaitForText {
                    pane,
                    text: text.unwrap_or_default(),
                    timeout: Some(timeout),
                    lines: Some(lines),
                    ..api::WaitForText::default()
                },
            )?;
            if json {
                return print_json(&found);
            }
            say!("{}", found.line);
            Ok(())
        }
    }
}

/// Fails for a daemon whose API is older than `minor`.
fn needs_minor(connection: &Connection, minor: u16, command: &str) -> Result<()> {
    if connection.welcome.minor < minor {
        bail!(
            "this daemon is too old for `twyx {command}`; `twyx daemon stop` ends it and the next command starts the new one"
        );
    }
    Ok(())
}

/// The pane this command runs in, when this daemon has it and can place a
/// new pane beside it.
fn calling_pane(connection: &mut Connection) -> Result<Option<u64>> {
    let Some(pane) = std::env::var("TWYX_PANE_ID")
        .ok()
        .and_then(|pane| pane.parse::<PaneId>().ok())
    else {
        return Ok(None);
    };
    if connection.welcome.minor < 1 {
        return Ok(None);
    }
    let panes: Vec<PaneInfo> = connection.call("pane.list", &Value::Null)?;
    Ok(panes
        .iter()
        .any(|info| info.pane == pane.raw())
        .then_some(pane.raw()))
}

/// Sends an integration's event to the daemon of the pane this runs in. It
/// never starts or replaces a daemon: a hook must not.
fn notify(event: NotifyEvent, agent: Option<String>, session: Option<String>) -> Result<()> {
    let pane =
        std::env::var("TWYX_PANE_ID").context("not in a twyx pane: TWYX_PANE_ID is not set")?;
    let pane: PaneId = pane.parse().context("TWYX_PANE_ID")?;
    let socket =
        std::env::var_os("TWYX_SOCKET").context("not in a twyx pane: TWYX_SOCKET is not set")?;
    let agents = Paths::discover()?.config.join("agents");
    if let Some(kind) = &agent {
        let known = twyx_core::agent::names_in(&agents);
        if !known.contains(kind) {
            bail!(
                "{kind:?} is not an agent kind; the kinds are {}",
                known.join(", ")
            );
        }
    }
    // An agent that the pane's agent started, such as `claude -p` run as
    // a tool, inherits the pane's variables and runs its hooks too. Its
    // reports are not the pane's agent's: they would replace its session
    // and its state.
    let kinds = AgentKinds::load(&agents).unwrap_or_else(|_| AgentKinds::built_in());
    if let Some(chain) = twyx_holder::process::up_to_holder(std::process::id(), &pane.to_string())
        && kinds.nested(&chain)
    {
        eprintln!("twyx: not reported: an agent that pane {pane}'s agent started runs this");
        return Ok(());
    }
    let mut connection = api::Client::connect(std::path::Path::new(&socket))?;
    let event = match event {
        NotifyEvent::Working => AgentEvent::Working,
        NotifyEvent::AwaitingApproval => AgentEvent::AwaitingApproval,
        NotifyEvent::AwaitingPrompt => AgentEvent::AwaitingPrompt,
        NotifyEvent::TurnFinished => AgentEvent::TurnFinished,
        NotifyEvent::Error => AgentEvent::Error,
        NotifyEvent::Session => AgentEvent::Session,
        NotifyEvent::ToolFinished if connection.welcome.minor >= 1 => AgentEvent::ToolFinished,
        // A daemon before API minor 1 knows only working.
        NotifyEvent::ToolFinished => AgentEvent::Working,
    };
    connection.call(
        "notify",
        &api::Notify {
            pane: pane.raw(),
            agent,
            event,
            session,
        },
    )
}

fn inbox(json: bool) -> Result<()> {
    let paths = Paths::discover()?;
    let mut connection = crate::projects::connect(&paths)?;
    let items: Vec<InboxItem> = connection.call("inbox.list", &Value::Null)?;
    if json {
        return print_json(&items);
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    for item in items {
        let place = match (&item.project, &item.worktree) {
            (Some(project), Some(worktree)) => format!("{project}/{worktree}"),
            (Some(project), None) => project.clone(),
            (None, _) => "-".to_owned(),
        };
        let state = match item.agent {
            Some((state, source)) => format!("{} ({})", state.name(), source.name()),
            None => "-".to_owned(),
        };
        say!(
            "{}  {}  {}  {place}  {}  {}  {}s ago{}",
            item.item,
            twyx_protocol::lists::state(&item),
            state,
            item.pane
                .map_or("landing".to_owned(), |pane| format!("pane {pane}")),
            twyx_protocol::lists::summary(&item),
            now.saturating_sub(item.created_ms / 1000),
            if item.read { "" } else { "  unread" },
        );
    }
    Ok(())
}

/// A string field of the JSON object on stdin, and the hook event it is
/// for, when a Claude Code hook names it.
fn from_stdin(field: &str) -> Result<(Option<String>, Option<String>)> {
    let value: Value =
        serde_json::from_reader(std::io::stdin().lock()).context("read JSON from stdin")?;
    let text = |field: &str| {
        value
            .get(field)
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
            .map(str::to_owned)
    };
    Ok((text(field), text("hook_event_name")))
}

fn agent(agent: Option<&AgentInfo>) -> String {
    agent.map_or_else(String::new, |agent| {
        format!(
            " {} {} ({})",
            agent.kind,
            agent.state.name(),
            agent.source.name()
        )
    })
}

fn state(state: &PaneState) -> String {
    match state {
        PaneState::Running => "running".to_owned(),
        PaneState::Exited { code } => format!("exited {code}"),
        PaneState::Killed { signal } => format!("killed by {signal}"),
        PaneState::Lost => "lost".to_owned(),
    }
}

struct HolderArgs {
    pane: String,
    socket: PathBuf,
    cols: u16,
    rows: u16,
    cwd: Option<PathBuf>,
    scrollback_lines: Option<u32>,
    scrollback_bytes: Option<usize>,
    history: Option<PathBuf>,
    after: Option<PathBuf>,
    env: Vec<String>,
    colours: Option<String>,
    login: bool,
    argv: Vec<String>,
}

fn holder(args: HolderArgs) -> Result<()> {
    let HolderArgs {
        pane,
        socket,
        cols,
        rows,
        cwd,
        scrollback_lines,
        scrollback_bytes,
        history,
        after,
        env: overrides,
        colours,
        login,
        argv,
    } = args;
    let colours = colours
        .map(|colours| {
            let parse = |hex: &str| {
                u32::from_str_radix(hex, 16)
                    .ok()
                    .filter(|_| hex.len() == 6)
                    .map(twyx_core::theme::Rgb::hex)
            };
            colours
                .split_once(':')
                .and_then(|(paper, ink)| Some((parse(paper)?, parse(ink)?)))
                .with_context(|| format!("--colours {colours:?} is not RRGGBB:RRGGBB"))
        })
        .transpose()?;
    let pane: PaneId = pane.parse().context("pane id")?;
    if argv.is_empty() {
        bail!("a pane needs a command");
    }
    let cwd = match cwd {
        Some(cwd) => cwd,
        None => std::env::current_dir().context("current directory")?,
    };
    let mut env: Vec<(String, String)> = overrides
        .iter()
        .filter_map(|setting| match setting.split_once('=') {
            Some((name, value)) => Some((name.to_owned(), value.to_owned())),
            None => Some((setting.clone(), std::env::var(setting).ok()?)),
        })
        .collect();
    // twyx's own variables come last, so a recipe cannot hide the pane.
    env.extend([
        ("TWYX_PANE_ID".to_owned(), pane.to_string()),
        (
            "TWYX_SOCKET".to_owned(),
            Paths::discover()?.socket().to_string_lossy().into_owned(),
        ),
        ("TERM".to_owned(), "xterm-256color".to_owned()),
        ("COLORTERM".to_owned(), "truecolor".to_owned()),
        // The pane's terminal is twyx; the holder drops the variables of
        // the terminal that started the daemon.
        ("TERM_PROGRAM".to_owned(), "twyx".to_owned()),
        (
            "TERM_PROGRAM_VERSION".to_owned(),
            env!("CARGO_PKG_VERSION").to_owned(),
        ),
    ]);

    let spawn = Spawn {
        argv,
        cwd,
        env,
        cols,
        rows,
        login,
    };
    let scrollback_lines = scrollback_lines.unwrap_or_else(|| {
        twyx_holder::session::lines(twyx_core::tuning::PANE_SCROLLBACK_BYTES, cols)
    });

    // A holder outlives the daemon that started it, so it must not share the
    // daemon's session.
    twyx_holder::session::detach();

    let geometry = Geometry {
        cols,
        rows,
        scrollback_lines,
    };
    let config = twyx_holder::runtime::Config {
        socket,
        pane,
        build: twyx_holder::runtime::build_id(),
        spawn,
        scrollback_lines,
        scrollback_bytes,
        exit_grace: twyx_core::tuning::EXIT_GRACE,
        history,
    };

    twyx_holder::runtime::run(config, |answerback| {
        let mut engine = match &after {
            Some(earlier) => twyx_holder::engine::create_after(geometry, answerback, earlier),
            None => twyx_holder::engine::create(geometry, answerback),
        }?;
        // The command's first query may come before any client speaks.
        if let Some((paper, ink)) = colours {
            engine.set_colours(paper, ink);
        }
        Ok(engine)
    })
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;
    use std::path::Path;

    use super::in_pane_of;

    #[test]
    fn a_pane_of_the_same_daemon_is_its_own_pane() {
        let daemon = Path::new("/run/user/1000/twyx/twyx.sock");
        let socket = Some(OsStr::new("/run/user/1000/twyx/twyx.sock"));
        assert!(in_pane_of(Some(OsStr::new("4")), socket, daemon));
        assert!(!in_pane_of(None, socket, daemon));
        assert!(!in_pane_of(Some(OsStr::new("")), socket, daemon));
        assert!(!in_pane_of(Some(OsStr::new("4")), None, daemon));
        assert!(!in_pane_of(
            Some(OsStr::new("4")),
            Some(OsStr::new("/tmp/other/twyx/twyx.sock")),
            daemon
        ));
    }
}
