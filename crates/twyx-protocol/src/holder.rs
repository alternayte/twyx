//! The holder protocol: one socket per pane, the holder on the listening end.
//!
//! The daemon relays frame bodies to clients without parsing them.

use serde::{Deserialize, Serialize};

use twyx_core::agent::{AgentState, Need};
use twyx_core::keys::CopyMotion;

use crate::input::InputEvent;

pub const MAJOR: u16 = 1;
pub const MINOR: u16 = 10;

/// Sent by the daemon when it connects.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hello {
    pub major: u16,
    pub minor: u16,
    pub pane: u64,
    pub build: String,
}

/// The holder's answer, and the screen it replays.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Welcome {
    pub major: u16,
    pub minor: u16,
    pub pane: u64,
    pub build: String,
    pub snapshot: Vec<u8>,
}

/// Why a pane's process ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ExitState {
    Exited { code: u32 },
    Killed { signal: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PromptMark {
    PromptStart,
    CommandStart,
    /// The command ended with this exit code; `None` while it still runs.
    CommandExecuted(Option<u32>),
}

/// What the holder reports from the pane's output.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Signal {
    Bell,
    Title(String),
    Notification {
        title: String,
        body: String,
    },
    PromptMark(PromptMark),
    WorkingDirectory(String),
    ClipboardWrite(String),
    Link(String),
    /// The pane's foreground process changed; `name` is what agent kinds
    /// match. Since minor 2.
    Foreground {
        pid: u32,
        name: String,
    },
    /// The screen rule that matches the visible screen changed. Since
    /// minor 2.
    Screen(Option<ScreenMatch>),
    /// What the pane's program says of itself with OSC 7501 changed;
    /// `None` once it says nothing any more. Since minor 10.
    Program {
        status: Option<ProgramStatus>,
        /// A daemon was told this before: the holder says it again to one
        /// that just attached.
        told: bool,
    },
}

/// What a program reports of itself with OSC 7501.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProgramStatus {
    pub state: ProgramState,
    /// One line of plain text, for the user.
    pub message: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProgramState {
    /// At rest, for the user's next instruction.
    Idle,
    Working,
    /// Finished, with a result the user has not seen.
    Done,
    /// It goes on once the user acts.
    Blocked(Need),
    /// Failed and stopped.
    Error,
}

impl ProgramState {
    /// The agent state it stands for.
    pub fn agent(self) -> AgentState {
        match self {
            ProgramState::Working => AgentState::Working,
            ProgramState::Blocked(_) => AgentState::AwaitingApproval,
            ProgramState::Idle | ProgramState::Done | ProgramState::Error => {
                AgentState::AwaitingPrompt
            }
        }
    }

    pub fn need(self) -> Option<Need> {
        match self {
            ProgramState::Blocked(need) => Some(need),
            _ => None,
        }
    }

    /// Whether the state ends with the process that reported it.
    pub fn ends_with_process(self) -> bool {
        matches!(self, ProgramState::Working | ProgramState::Blocked(_))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScreenMatch {
    pub state: AgentState,
    pub rule: String,
}

/// What copy mode does. The holder keeps a copy cursor, selection and
/// search for each client; for a daemon before minor 9 it keeps one per
/// pane, so every client of the pane sees the same.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum CopyAction {
    Enter,
    Exit,
    Move(CopyMotion),
    /// Starts a selection at the copy cursor, or drops the one there is.
    /// A line selection becomes a plain one from the same start.
    Select,
    /// Selects whole lines from the cursor's line to wherever the cursor
    /// goes, or drops the line selection there is. Before minor 8 it
    /// selected only from the start of the cursor's line to its end.
    SelectLine,
    /// Copies the selection and leaves copy mode.
    Yank,
    /// Finds the needle searching up from the copy cursor, toward older
    /// output, and wraps around past the oldest match. Before minor 8 it
    /// searched from the newest output.
    Search(String),
    /// The next match in the direction of the last search.
    Next,
    /// The next match against the direction of the last search.
    Previous,
    /// Scrolls by lines, up when negative; opens copy mode if it is closed.
    Scroll(i32),
    /// Finds the needle searching down from the copy cursor, toward newer
    /// output, and wraps around past the newest match. Since minor 8.
    SearchDown(String),
}

impl CopyAction {
    /// The first holder protocol minor that reads this action.
    pub fn holder_minor(&self) -> u16 {
        match self {
            CopyAction::Move(motion) => motion.holder_minor(),
            CopyAction::SearchDown(_) => 8,
            _ => 1,
        }
    }

    /// What a holder at protocol `minor` gets for this action: itself, the
    /// nearest action that holder has, or nothing.
    pub fn for_holder(self, minor: u16) -> Option<CopyAction> {
        if minor >= self.holder_minor() {
            return Some(self);
        }
        match self {
            // The older search goes up, from the newest output.
            CopyAction::SearchDown(needle) => Some(CopyAction::Search(needle)),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ToHolder {
    Hello(Hello),
    Resize {
        cols: u16,
        rows: u16,
    },
    Input(InputEvent),
    /// Ask for a full snapshot instead of the next frame.
    Snapshot,
    /// The daemon took the exit status and the final screen.
    AckExit,
    Kill,
    Ping,
    /// Since minor 1.
    Copy(CopyAction),
    /// The agent kind's rule file to read the screen with; `None` stops
    /// reading it. Since minor 2.
    Agent(Option<AgentRules>),
    /// Paste `text` into the pane for the daemon, under Invariant 5: only
    /// while bracketed paste is on and no approval rule matches the screen,
    /// as one bracketed paste with no trailing line break. Since minor 3.
    Inject {
        id: u64,
        text: String,
    },
    /// Kill the pane's whole process group with SIGKILL. Since minor 4.
    KillGroup,
    /// Ask for the last `lines` non-blank rows of the screen as text, for
    /// `FromHolder::Tail`. Since minor 4.
    Tail {
        lines: u16,
    },
    /// The paper and ink a program in the pane reads. Since minor 5.
    Colours(PaneColours),
    /// Scrolls the viewport through the pane's history by lines, up when
    /// negative, without copy mode; in copy mode it is copy mode's scroll.
    /// The next key or paste brings the viewport back to the live screen,
    /// and output that arrives meanwhile leaves it where it is. Frames say
    /// where it is in their [`crate::grid::Viewport`]. Since minor 7.
    Scroll {
        lines: i32,
    },
    /// Input that is not the user's own typing, such as what `twyx pane
    /// send` sends: it reaches the pane as `Input` does and leaves a
    /// scrolled viewport where it is. Since minor 7.
    Scripted(InputEvent),
    /// Changes the pane's mouse selection for `client`, which hears the
    /// text of a `Copy` as `FromHolder::Selected`. The holder drops it in
    /// copy mode, which has the selection then. Since minor 8.
    Select {
        client: u64,
        action: SelectAction,
    },
    /// Asks for the line of text at a cell of the viewport, for `client`,
    /// which hears it as `FromHolder::LineAt`: every row a soft wrap made
    /// of it, joined, as a modifier-click reads a URL or a path that
    /// wrapped. Since minor 8.
    LineAt {
        client: u64,
        col: u16,
        row: u16,
    },
    /// Asks for the pane's text, for `FromHolder::Read` with the same `id`:
    /// the live screen when `lines` is `None`, else the last `lines` lines
    /// of the history and the screen, counted up from the last line with
    /// text. A line the pane soft-wrapped reads as one line. `ansi` keeps
    /// colours and styles as escape sequences. The holder answers this
    /// after its command ended too, until `AckExit`. Since minor 8.
    Read {
        id: u64,
        lines: Option<u32>,
        ansi: bool,
    },
    /// What one client does to its own view of the pane. Since minor 9.
    From {
        client: u64,
        act: ClientAct,
    },
}

/// What a client does to its own view of a pane, which no other client
/// sees. A client that scrolls back, selects or opens copy mode has a view
/// of its own until it is at the live screen again with nothing selected.
/// Since minor 9.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClientAct {
    /// The user's own input: `ToHolder::Input`, and this client's view goes
    /// to the live screen first.
    Input(InputEvent),
    Copy(CopyAction),
    /// `ToHolder::Scroll` for this client's view.
    Scroll {
        lines: i32,
    },
    /// Ask for this client's whole view.
    Snapshot,
    /// The client is gone, and its view with it.
    Leave,
}

/// What a press selects. Since minor 8.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SelectUnit {
    /// The cell, and then what a drag covers.
    Cell,
    /// The word under the pointer, as [`twyx_core::select::is_word_char`]
    /// has words, across a soft wrap; a drag extends it by words.
    Word,
    /// The whole line, every row a soft wrap made of it; a drag extends
    /// it by lines.
    Line,
}

/// The mouse selection, one per client, or one per pane for a daemon
/// before minor 9. The holder keeps it as the engine's own selection, so its text is the engine's (a soft-wrapped line copies
/// as one line, a wide character as itself), it stays on its text while
/// the viewport scrolls and output arrives, and frames show it as reverse
/// video. Points are cells of the viewport. A key or a paste the user
/// sends the pane clears it, and so does losing its text to the history's
/// limit. Since minor 8.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SelectAction {
    /// Selects the unit at a point, in place of any selection there was.
    Start {
        col: u16,
        row: u16,
        unit: SelectUnit,
    },
    /// Scrolls the viewport by `scroll` lines first, up when negative, as
    /// `ToHolder::Scroll` does, then moves the selection's free end to a
    /// point: from the start's unit to the unit at the point.
    Extend {
        col: u16,
        row: u16,
        scroll: i32,
    },
    /// Sends the selection's text, and keeps the selection.
    Copy,
    Clear,
}

/// A client's paper and ink, as red, green and blue.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaneColours {
    pub paper: [u8; 3],
    pub ink: [u8; 3],
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentRules {
    pub kind: String,
    /// The rule file's text.
    pub rules: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum FromHolder {
    /// A `Hello` arrived with a major this build cannot speak.
    Unsupported {
        major: u16,
        minor: u16,
    },
    Welcome(Welcome),
    /// A frame body, opaque to the daemon.
    Frame {
        seq: u64,
        body: Vec<u8>,
    },
    /// A snapshot body, opaque to the daemon.
    Snapshot {
        seq: u64,
        body: Vec<u8>,
    },
    Signal(Signal),
    Exited(ExitState),
    Pong,
    /// The text copy mode copied. Since minor 1.
    Copied(String),
    /// What became of an `Inject`: `Err` says why nothing was written.
    /// Since minor 3.
    Injected {
        id: u64,
        result: Result<(), String>,
    },
    /// The rows a `Tail` asked for, one per line. Since minor 4.
    Tail(String),
    /// The text of the mouse selection, for the client that sent `Copy`.
    /// Since minor 8.
    Selected {
        client: u64,
        text: String,
    },
    /// The line a `LineAt` asked for: its text, a wide character as
    /// itself and a blank cell as a space, without the blanks at its end,
    /// and the index in chars of the character on the cell. Since minor 8.
    LineAt {
        client: u64,
        text: String,
        at: u32,
    },
    /// The text a `Read` asked for. `truncated` says it kept only the end
    /// of a text longer than [`twyx_core::tuning::PANE_READ_BYTES`].
    /// Since minor 8.
    Read {
        id: u64,
        text: String,
        truncated: bool,
    },
    /// Whether a client has a view of its own from here on: then `Frame` and
    /// `Snapshot` are not for it, and `OwnFrame` is. Since minor 9.
    Own {
        client: u64,
        own: bool,
    },
    /// A frame body of one client's own view. The first after `Own` carries
    /// every row. Since minor 9.
    OwnFrame {
        client: u64,
        seq: u64,
        body: Vec<u8>,
    },
    /// The text one client's copy mode copied. Since minor 9.
    /// A client's own view of the pane, whole: the answer to its `Snapshot`.
    OwnSnapshot {
        client: u64,
        seq: u64,
        body: Vec<u8>,
    },
    OwnCopied {
        client: u64,
        text: String,
    },
    /// The most scrollback the pane keeps, in bytes. Since minor 9.
    Budget {
        bytes: u64,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_holder_before_minor_8_gets_only_the_copy_actions_it_reads() {
        let new = [
            CopyAction::Move(CopyMotion::WordEnd),
            CopyAction::Move(CopyMotion::BigWordForward),
            CopyAction::Move(CopyMotion::BigWordBack),
            CopyAction::Move(CopyMotion::BigWordEnd),
            CopyAction::Move(CopyMotion::PreviousPrompt),
            CopyAction::Move(CopyMotion::NextPrompt),
        ];
        for action in new {
            assert_eq!(action.clone().for_holder(7), None, "{action:?}");
            assert_eq!(action.clone().for_holder(8), Some(action));
        }
        let down = CopyAction::SearchDown("needle".to_owned());
        assert_eq!(
            down.clone().for_holder(7),
            Some(CopyAction::Search("needle".to_owned())),
            "the older search goes up"
        );
        assert_eq!(down.clone().for_holder(MINOR), Some(down));
        for old in [
            CopyAction::Enter,
            CopyAction::Move(CopyMotion::PageUp),
            CopyAction::SelectLine,
            CopyAction::Search("needle".to_owned()),
            CopyAction::Next,
            CopyAction::Scroll(-3),
        ] {
            assert_eq!(old.clone().for_holder(1), Some(old));
        }
    }

    #[test]
    fn copy_actions_from_before_minor_8_keep_their_bytes() {
        // The enums only grow at their end, so an older holder reads what
        // it knows as it always did.
        let bytes = |action: &CopyAction| postcard::to_stdvec(action).expect("encode");
        assert_eq!(bytes(&CopyAction::Enter), [0]);
        assert_eq!(bytes(&CopyAction::Move(CopyMotion::HalfPageDown)), [2, 13]);
        assert_eq!(bytes(&CopyAction::Scroll(1)), [9, 2]);
        assert_eq!(bytes(&CopyAction::SearchDown(String::new())), [10, 0]);
        assert_eq!(bytes(&CopyAction::Move(CopyMotion::NextPrompt)), [2, 19]);
    }
}
