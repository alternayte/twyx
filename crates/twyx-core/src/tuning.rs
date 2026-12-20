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
/// It keeps about 11,000 lines of 120 columns.
pub const PANE_SCROLLBACK_BYTES: usize = 12 << 20;

/// The most scrollback lines one pane keeps, as many as Zellij keeps.
pub const PANE_SCROLLBACK_LINES: u32 = 10_000;

/// The bytes one scrollback cell of plain text takes in the engine. The
/// engine enforces the byte budget itself; this only sets a line limit that
/// a narrow pane reaches before the budget.
pub const SCROLLBACK_CELL_BYTES: usize = 8;

/// The most scrollback all panes may hold together, in bytes.
pub const SCROLLBACK_BYTES: usize = 512 << 20;

/// How long a holder keeps a finished pane's exit status and screen while it
/// waits for the daemon to acknowledge them.
pub const EXIT_GRACE: Duration = Duration::from_secs(30);

/// The longest operating system command the holder reads from pane output.
pub const MAX_OSC_BYTES: usize = 4096;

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

/// How often the holder looks at the pane's foreground process.
pub const FOREGROUND_POLL: Duration = Duration::from_millis(500);

/// The shortest time between two notifications for one pane; one that
/// comes sooner stays in the inbox only.
pub const NOTIFY_PANE_GAP: Duration = Duration::from_secs(5);

/// The shortest time between any two notifications.
pub const NOTIFY_GAP: Duration = Duration::from_secs(1);

/// The most characters of a notification's text.
pub const NOTIFY_TEXT_MAX: usize = 120;

/// The largest new file review shows; a larger one is listed but cannot be
/// reviewed.
pub const REVIEW_FILE_MAX: u64 = 1024 * 1024;

/// How often a shown review reads the worktree again, to catch edits that
/// leave its Git state as it was.
pub const REVIEW_REFRESH: Duration = Duration::from_secs(5);

/// How many lines of a check run's output its result keeps.
pub const CHECK_TAIL_LINES: u16 = 20;

/// How long the daemon waits on a client that does not read before it
/// drops the client.
pub const CLIENT_WRITE_TIMEOUT: Duration = Duration::from_secs(10);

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
