//! Tuning values: budgets, caps, timers, grace periods and rate limits.
//!
//! Every tuning value in twyx is read from this module.

use std::time::Duration;

/// How long the holder collects output before it publishes one frame.
pub const FRAME_INTERVAL: Duration = Duration::from_millis(8);

/// The longest a holder sleeps when nothing is due, so an idle pane wakes
/// a few times a second instead of at the frame rate.
pub const HOLDER_IDLE_WAKE: Duration = Duration::from_secs(1);

/// The PTY output chunks a holder reads ahead of its engine. A pane that
/// writes faster than the engine parses waits in `write`, as it would on a
/// slow terminal, so a flood costs no memory.
pub const OUTPUT_QUEUE_CHUNKS: usize = 8;

/// The most bytes the holder reads from the PTY at once.
pub const OUTPUT_CHUNK_BYTES: usize = 64 << 10;

/// The output the holder parses before it serves commands and publishes a
/// frame again, in bytes and in time, so keys, kills and frames keep
/// coming while a pane floods.
pub const OUTPUT_BUDGET_BYTES: usize = 256 << 10;

/// See `OUTPUT_BUDGET_BYTES`.
pub const OUTPUT_BUDGET_TIME: Duration = Duration::from_millis(8);

/// The frames a holder hands to a daemon that has not read them yet. Past
/// this the holder waits and sends one frame with every change since.
pub const FRAMES_IN_FLIGHT: usize = 4;

/// The longest a pane may hold its screen with synchronized output (mode
/// 2026) before the holder shows it anyway.
pub const SYNC_HOLD_MAX: Duration = Duration::from_secs(1);

/// The largest message either side accepts on a socket.
pub const MAX_MESSAGE_BYTES: usize = 16 << 20;

/// The most scrollback one pane may hold, in bytes of the engine's memory.
/// It keeps 10,000 full lines of 200 columns.
pub const PANE_SCROLLBACK_BYTES: usize = 20 << 20;

/// The most scrollback lines one pane keeps, as many as Zellij keeps.
pub const PANE_SCROLLBACK_LINES: u32 = 10_000;

/// The bytes one scrollback cell of plain text takes in the engine. The
/// engine enforces the byte budget itself; this only sets a line limit that
/// a narrow pane reaches before the budget.
pub const SCROLLBACK_CELL_BYTES: usize = 8;

/// The most scrollback all panes may hold together, in bytes.
pub const SCROLLBACK_BYTES: usize = 2 << 30;

/// How long a holder keeps a finished pane's exit status and screen while it
/// waits for the daemon to acknowledge them.
pub const EXIT_GRACE: Duration = Duration::from_secs(30);

/// The longest operating system command the holder reads from pane output.
pub const MAX_OSC_BYTES: usize = 4096;

/// The most OSC 7501 records a pane keeps, its helpers' included.
pub const PROGRAM_RECORDS: usize = 256;

/// The longest title a pane reports, in characters.
pub const TITLE_CHARS: usize = 512;

/// The longest a single notification field may be, in characters.
pub const NOTIFICATION_CHARS: usize = 512;

/// The share of the tab area a new floating pane takes, on each axis.
pub const FLOATING_SIZE: f32 = 0.6;

/// How far each new floating pane is offset from the last, as a share of the
/// tab area.
pub const FLOATING_CASCADE: f32 = 0.03;

/// The smallest share a split gives one child.
pub const MIN_RATIO: f32 = 0.05;

/// How far one resize step moves a rule, as a share of the parent split.
pub const RESIZE_STEP: f32 = 0.05;

/// How far one move step takes a floating pane, as a share of the tab area.
pub const FLOATING_STEP: f32 = 0.05;

/// How often a client looks for a changed config file.
pub const CONFIG_POLL: Duration = Duration::from_secs(1);

/// How often a holder writes a checkpoint of a pane whose output changed.
/// A pane with a large checkpoint waits longer; see
/// `HISTORY_CHECKPOINT_RATE`.
pub const HISTORY_CHECKPOINT_INTERVAL: Duration = Duration::from_secs(10);

/// The bytes a second that timed checkpoints of one pane may write on
/// average. A checkpoint of several megabytes of scrollback waits that much
/// longer for the next, so a pane that redraws all the time does not
/// rewrite its whole scrollback every few seconds.
pub const HISTORY_CHECKPOINT_RATE: usize = 16 << 10;

/// The longest a pane whose output changed goes without a timed checkpoint.
pub const HISTORY_CHECKPOINT_MAX_INTERVAL: Duration = Duration::from_secs(300);

/// The most a pane's history may take on disk.
pub const HISTORY_DISK_BYTES: usize = 32 << 20;

/// The log a pane writes between checkpoints before it checkpoints early.
pub const HISTORY_LOG_BYTES: usize = 4 << 20;

/// The records the history writer may have queued before output is dropped
/// as a gap.
pub const HISTORY_QUEUE: usize = 1024;

/// The output bytes the history writer may have queued before output is
/// dropped as a gap, so a pane that floods a slow disk costs bounded memory.
pub const HISTORY_QUEUE_BYTES: usize = 8 << 20;

/// How long a holder waits before it tries a checkpoint again after the
/// writer had no room for it.
pub const HISTORY_RETRY: Duration = Duration::from_secs(1);

/// How often the daemon looks for a changed HEAD or index in the worktrees
/// that clients show.
pub const GIT_POLL: Duration = Duration::from_secs(1);

/// How often the daemon reads the status of a worktree a client shows when
/// nothing in its Git dir changed, to catch edits to the files.
pub const GIT_STATUS_INTERVAL: Duration = Duration::from_secs(5);

/// How often the daemon reads a watched pull request while its CI runs.
pub const PULL_CI_INTERVAL: Duration = Duration::from_secs(60);

/// How often the daemon reads a watched pull request otherwise.
pub const PULL_INTERVAL: Duration = Duration::from_secs(300);

/// How long a pull request's new commit may have no CI job before twyx
/// takes it that none will start.
pub const PULL_CI_START: Duration = Duration::from_secs(120);

/// How long a pull request's checkout may take, its fetch included.
pub const PULL_CHECKOUT_LIMIT: Duration = Duration::from_secs(600);

/// The most open issues, and the most open pull requests, the new task form
/// lists.
pub const ITEMS_MAX: usize = 100;

/// The ports worktrees get, below those macOS and Linux give out by
/// themselves, and how many each one has.
pub const PORT_FIRST: u16 = 21_000;
pub const PORT_LAST: u16 = 30_999;
pub const PORTS: u16 = 10;

/// How long a port of this machine may take to answer, when twyx looks
/// whether one is in use.
pub const PORT_WAIT: Duration = Duration::from_millis(100);

/// The most changed files a reviewer's prompt names; it goes to the agent
/// as one argument.
pub const REVIEW_PROMPT_FILES: usize = 200;

/// How long one `gh` read may take.
pub const PULL_READ_LIMIT: Duration = Duration::from_secs(30);

/// The most unpushed commits a removal prompt lists; it counts the rest.
pub const PROMPT_COMMITS: usize = 20;

/// How long a confirmed worktree removal waits for the panes it kills.
pub const REMOVAL_KILL_WAIT: Duration = Duration::from_secs(10);

/// How long a pane's output must pause before the holder reads its screen
/// against the agent's screen rules.
pub const SCREEN_SETTLE: Duration = Duration::from_millis(250);

/// The longest the holder goes without reading a changing screen, so an
/// agent that animates without pause is still read.
pub const SCREEN_READ_MAX: Duration = Duration::from_secs(1);

/// The fewest columns a terminal has for the TUI's sidebar to open by itself.
pub const SIDEBAR_COLS: u16 = 140;

/// How often the holder looks at the pane's foreground process.
pub const FOREGROUND_POLL: Duration = Duration::from_millis(500);

/// The shortest time between two looks at the foreground process because the
/// pane's program reported its state.
pub const REPORT_LOOK_GAP: Duration = Duration::from_millis(50);

/// The shortest time between two notifications for one pane; one that
/// comes sooner stays in the inbox only.
pub const NOTIFY_PANE_GAP: Duration = Duration::from_secs(5);

/// The shortest time between any two notifications.
pub const NOTIFY_GAP: Duration = Duration::from_secs(1);

/// How long after the last input a client counts as left, unless the config
/// says otherwise.
pub const AWAY_AFTER: Duration = Duration::from_secs(5 * 60);

/// The longest the user's notification command may run.
pub const AWAY_COMMAND: Duration = Duration::from_secs(30);

/// How often a client in use says so to its daemons, at most.
pub const PRESENT_GAP: Duration = Duration::from_secs(20);

/// A terminal with fewer columns shows one pane at a time, and its lists
/// and dialogs over its whole width.
pub const ONE_PANE_COLS: u16 = 60;

/// The most characters of a notification's text.
pub const NOTIFY_TEXT_MAX: usize = 120;

/// The shortest time between two bells one client rings; a pane that
/// rings faster, as `yes $'\a'` would, rings once a gap.
pub const BELL_GAP: Duration = Duration::from_secs(1);

/// The shortest time between two times the TUI asks the outer terminal for
/// its colours when it gets the focus back.
pub const RECOLOUR_GAP: Duration = Duration::from_secs(2);

/// The largest new file review shows; a larger one is listed but cannot be
/// reviewed.
pub const REVIEW_FILE_MAX: u64 = 1024 * 1024;

/// How often a shown review reads the worktree again, to catch edits that
/// leave its Git state as it was.
pub const REVIEW_REFRESH: Duration = Duration::from_secs(5);

/// How many lines of a check run's output its result keeps.
pub const CHECK_TAIL_LINES: u16 = 20;

/// How long the daemon waits on an API client that does not read before it
/// drops the client.
pub const CLIENT_WRITE_TIMEOUT: Duration = Duration::from_secs(10);

/// The frame bytes the daemon queues for a client that reads slowly. Past
/// this, the client's queued frames are dropped, and each pane is sent whole
/// once the client catches up.
pub const CLIENT_SCREEN_BYTES: usize = 4 << 20;

/// The most messages other than frames the daemon queues for a client that
/// does not read; past this the client is dropped and reconnects. Past as
/// many queued frames, the frames are coalesced as past
/// [`CLIENT_SCREEN_BYTES`].
pub const CLIENT_QUEUE_MESSAGES: usize = 20_000;

/// How long a write to a client may block before the client counts as
/// stalled, so that a new client takes the size lease from it.
pub const CLIENT_STALL: Duration = Duration::from_secs(2);

/// How long a client waits for the daemon's welcome.
pub const DAEMON_WELCOME_TIMEOUT: Duration = Duration::from_secs(5);

/// How long the daemon waits for a holder's welcome. A holder that does not
/// answer in time is busy, not dead: its socket stays, and the daemon tries
/// again later.
pub const HOLDER_WELCOME_TIMEOUT: Duration = Duration::from_secs(2);

/// How long the daemon waits for a holder it just started to listen.
pub const HOLDER_LISTEN_TIMEOUT: Duration = Duration::from_secs(5);

/// How long the daemon waits for the welcome of a holder it just started,
/// which may first replay a long history.
pub const HOLDER_START_TIMEOUT: Duration = Duration::from_secs(30);

/// How often the daemon tries again to adopt a holder that did not answer.
pub const HOLDER_ADOPT_RETRY: Duration = Duration::from_secs(5);

/// How long a closed pane's holder has to exit after it is told to kill its
/// command, before the daemon kills the holder and its command's session.
pub const HOLDER_KILL_GRACE: Duration = Duration::from_secs(5);

/// The shortest time between two starts of a lost shell in one leaf, so a
/// shell whose holder dies at once does not come back without end.
pub const SHELL_REVIVE_GAP: Duration = Duration::from_secs(30);

/// How long the daemon waits before it starts again a shell whose holder
/// vanished while it ran, so that a shutdown that ends the holders first
/// does not start new ones.
pub const SHELL_CRASH_REVIVE_DELAY: Duration = Duration::from_secs(1);

/// How many agent panes resume at once after a restart, when
/// `[agents] resume-after-restart` is on. The next starts when one of them
/// reaches its prompt, or after [`AGENT_RESUME_WAIT`].
pub const AGENT_RESUMES_AT_ONCE: usize = 2;

/// How long a resuming agent counts against [`AGENT_RESUMES_AT_ONCE`] when
/// it does not reach its prompt.
pub const AGENT_RESUME_WAIT: Duration = Duration::from_secs(10);

/// How long a resumed agent's pane waits for its holder to go before its
/// shell takes its place, so that the holder has written the history the
/// shell shows above.
pub const SHELL_FALLBACK_WAIT: Duration = Duration::from_secs(2);

/// The most text one pane read gives, in bytes; a longer read keeps its
/// end.
pub const PANE_READ_BYTES: usize = 4 << 20;

/// How many lines of an ended pane the daemon keeps to read after its
/// holder is gone.
pub const PANE_ENDED_LINES: u32 = 2_000;

/// How many lines, the screen and the history above it, a wait looks at
/// unless it says otherwise.
pub const PANE_WAIT_LINES: u32 = 100;

/// How long a pane wait waits unless it says otherwise, and the longest it
/// may ask for.
pub const PANE_WAIT_TIMEOUT: Duration = Duration::from_secs(30);
pub const PANE_WAIT_TIMEOUT_MAX: Duration = Duration::from_secs(24 * 60 * 60);

/// The size past which a log file is moved aside and started again.
pub const LOG_BYTES: u64 = 2 << 20;

/// How long the log of a pane that no longer exists is kept.
pub const PANE_LOG_AGE: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// The longest clipboard write a pane can make, in characters.
pub const CLIPBOARD_CHARS: usize = 1 << 20;

/// How long a holder waits after its child exits for the pty's last
/// output, when the pty stays open, for example while a background process
/// of the child holds it.
pub const EXIT_DRAIN: Duration = Duration::from_millis(250);

/// How often the TUI looks at its timers when no key and no message comes.
pub const CLIENT_TICK: Duration = Duration::from_millis(100);

/// The most files a workspace's file list holds.
pub const FILES_MAX: usize = 100_000;

/// The most lines a search of a workspace's files returns.
pub const FOUND_MAX: usize = 500;

/// The longest file a search of a plain directory reads, in bytes.
pub const FOUND_FILE_BYTES: u64 = 2 << 20;

/// The longest line a search result keeps, in characters.
pub const FOUND_LINE_CHARS: usize = 300;

/// The longest document a client is sent, in bytes.
pub const DOCUMENT_BYTES: u64 = 4 << 20;

/// How often a client asks whether a shown document changed.
pub const DOCUMENT_REFRESH: Duration = Duration::from_millis(500);

/// The largest remote image the desktop fetches, in bytes.
pub const REMOTE_IMAGE_BYTES: u64 = 16 << 20;

/// How long the desktop waits for one remote image.
pub const REMOTE_IMAGE_TIMEOUT: Duration = Duration::from_secs(20);

/// How long the first answer of another machine's daemon may take: SSH
/// signs in, and the daemon may have to start.
pub const MACHINE_WELCOME: Duration = Duration::from_secs(30);

/// How long `ssh` tries to reach a machine.
pub const MACHINE_CONNECT_SECONDS: u32 = 10;

/// How long a machine may say nothing before the client asks whether it is
/// still there, and how many questions in a row may go without an answer.
pub const MACHINE_PING: Duration = Duration::from_secs(5);
pub const MACHINE_MISSED: u32 = 2;

/// How long a client waits before it tries a lost machine again: at first,
/// and at most.
pub const MACHINE_RETRY: Duration = Duration::from_secs(2);
pub const MACHINE_RETRY_MAX: Duration = Duration::from_secs(30);

/// How long an SSH connection that the user signed in on stays open with
/// nothing on it, in seconds.
pub const MACHINE_KEEP_SECONDS: u32 = 600;

/// How long a login shell may take to say its `PATH`.
pub const LOGIN_SHELL: Duration = Duration::from_secs(5);
