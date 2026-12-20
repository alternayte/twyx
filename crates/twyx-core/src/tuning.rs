//! Tuning values: budgets, caps, timers, grace periods and rate limits.
//!
//! Every tuning value in twyx is read from this module.

use std::time::Duration;

/// How long the holder collects output before it publishes one frame.
pub const FRAME_INTERVAL: Duration = Duration::from_millis(8);

/// The largest message either side accepts on a socket.
pub const MAX_MESSAGE_BYTES: usize = 16 << 20;

/// The most scrollback one pane may hold, in bytes.
pub const PANE_SCROLLBACK_BYTES: usize = 8 << 20;

/// The bytes one scrollback cell is budgeted at. A generous bound, so a wide
/// cell cannot exceed the pane's budget.
pub const SCROLLBACK_CELL_BYTES: usize = 64;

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
pub const HISTORY_CHECKPOINT_INTERVAL: Duration = Duration::from_secs(10);

/// The most a pane's history may take on disk.
pub const HISTORY_DISK_BYTES: usize = 32 << 20;

/// The log a pane writes between checkpoints before it checkpoints early.
pub const HISTORY_LOG_BYTES: usize = 4 << 20;

/// The records the history writer may have queued before output is dropped
/// as a gap.
pub const HISTORY_QUEUE: usize = 1024;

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

/// How long the daemon waits on an API client that does not read before it
/// drops the client.
pub const CLIENT_WRITE_TIMEOUT: Duration = Duration::from_secs(10);

/// The frame bytes the daemon queues for a client that reads slowly. Past
/// this, the client's queued frames are dropped, and each pane is sent whole
/// once the client catches up.
pub const CLIENT_SCREEN_BYTES: usize = 4 << 20;

/// The most messages other than frames the daemon queues for a client that
/// does not read; past this the client is dropped and reconnects.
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
