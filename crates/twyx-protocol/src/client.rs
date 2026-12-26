//! The client protocol: one socket, the daemon on the listening end.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use twyx_core::agent::{AgentState, Need, Source};
use twyx_core::inbox::Reason;
use twyx_core::keys::Command;
use twyx_core::landing;
use twyx_core::layout::{Axis, Content, Drop, Fractions, Layout, Leaf, LeafId, Side};
use twyx_core::runs::{Run, RunDir, RunPlace};
use twyx_core::task::Item;
use twyx_core::theme::AgentState as Mark;

use crate::holder::{CopyAction, SelectAction};
use crate::input::InputEvent;

/// A field added to a struct that is sent, or a variant that is not the
/// last of its enum, needs a new major: a peer of another build reads the
/// bytes by position.
pub const MAJOR: u16 = 4;
/// New messages and new last variants need a new minor, which goes on
/// counting when the major changes.
pub const MINOR: u16 = 28;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientHello {
    pub major: u16,
    pub minor: u16,
    pub build: String,
    /// The client's tab area, in cells.
    pub cols: u16,
    pub rows: u16,
    /// A TUI or desktop client. A CLI command is not interactive: it never
    /// takes a size lease and gets no frames.
    pub interactive: bool,
    /// The workspace to show, when it still exists.
    pub workspace: Option<u64>,
}

/// What a pane's process is doing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum PaneState {
    Running,
    Exited {
        code: u32,
    },
    Killed {
        signal: String,
    },
    /// The holder is gone; the pane's process state is unknown.
    Lost,
}

/// What a pane was started with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Launch {
    /// The user's shell. The pane closes when the shell exits.
    Shell,
    /// An explicit command. The pane stays after it ends and can run again.
    Command(Vec<String>),
    /// A holder the daemon adopted with no record of its start.
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaneInfo {
    pub pane: u64,
    pub cols: u16,
    pub rows: u16,
    pub state: PaneState,
    pub launch: Launch,
    pub cwd: String,
    /// The title of the pane's agent session, empty without one.
    pub title: String,
    /// What a frame, a tab, the sidebar and the palette call the pane. The
    /// daemon makes it, and no two panes of a workspace share one. Since
    /// minor 19.
    pub name: String,
    /// The agent session in the pane, if one runs. Since minor 1.
    pub agent: Option<AgentInfo>,
    /// The agent kind an ended pane can resume. Since minor 2.
    pub resume: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentInfo {
    pub kind: String,
    pub state: AgentState,
    pub source: Source,
    /// When the state was observed, in milliseconds since the Unix epoch.
    pub observed_ms: u64,
    /// The agent's own reference to its session, for resume.
    pub session: Option<String>,
    /// What it waits for, while it awaits approval.
    pub need: Option<Need>,
    /// The agent's own words for its state, one line of plain text.
    pub message: Option<String>,
}

/// What an agent's integration reports through `twyx notify`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AgentEvent {
    Working,
    AwaitingApproval,
    AwaitingPrompt,
    TurnFinished,
    Error,
    /// Only the native session reference, with no change of state.
    Session,
    /// A tool ran, as a post-tool hook says. It means an approval the
    /// agent waited for was granted, so it moves only a pane awaiting
    /// approval to working; a late one, such as from a subagent or after
    /// the turn ended, changes nothing. Since minor 19.
    ToolFinished,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TabInfo {
    pub tab: u64,
    /// Empty until the user names the tab.
    pub name: String,
    pub layout: Layout,
    /// The leaf that was last focused, which an unnamed tab is called after.
    /// Since minor 19.
    pub focus: Option<LeafId>,
    /// The client that sets the pane sizes, if any.
    pub lease: Option<u64>,
    /// The tab area the pane sizes follow: the leaseholder's.
    pub cols: u16,
    pub rows: u16,
}

/// A client's workspace: the tabs for one worktree or plain directory.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkspaceInfo {
    pub workspace: u64,
    pub name: String,
    pub directory: String,
    /// `None` for a plain directory and for the default workspace.
    pub worktree: Option<WorktreeInfo>,
    pub tabs: Vec<TabInfo>,
}

/// A worktree's branch and dirty state, as Git last reported them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitState {
    /// `None` when HEAD is detached.
    pub branch: Option<String>,
    pub upstream: Option<String>,
    pub ahead: u32,
    pub behind: u32,
    /// Changed, staged and untracked paths that are not ignored.
    pub changed: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeInfo {
    pub worktree: u64,
    pub project: u64,
    /// The Git admin name, and `main` for the main worktree.
    pub name: String,
    pub path: String,
    /// The branch from the last worktree listing; `None` when detached.
    pub branch: Option<String>,
    /// `None` until twyx has read it.
    pub git: Option<GitState>,
    /// The last Git error for this worktree, with its command.
    pub error: Option<String>,
    /// The worktree's workspace, once it has one.
    pub workspace: Option<u64>,
    /// Where its landing is, when twyx has a word for it.
    pub landing: Option<landing::State>,
    /// The first of its ten ports, `TWYX_PORT` in its panes.
    pub port: Option<u16>,
}

impl WorktreeInfo {
    /// Its ports, as the user reads them.
    pub fn ports(&self) -> Option<String> {
        let first = self.port?;
        Some(format!(
            "ports {first}-{}",
            first + twyx_core::tuning::PORTS - 1
        ))
    }
}

/// The GitHub item a task starts from: a number or a URL.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum TaskItem {
    /// The task's pull request closes this issue.
    Issue(String),
    /// The task gets this pull request's branch, and twyx watches it.
    Pull(String),
}

/// What a frame, a tab and the palette call a leaf: its pane's name, or what
/// the view shows.
pub fn leaf_name(
    leaf: &Leaf,
    panes: &HashMap<u64, PaneInfo>,
    overview: Option<&Overview>,
) -> String {
    match &leaf.content {
        Content::Pane(pane) => panes
            .get(&pane.raw())
            .map(|pane| pane.name.clone())
            .unwrap_or_default(),
        Content::Document(path) => std::path::Path::new(path)
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default(),
        Content::Review(worktree) => {
            let name = overview
                .into_iter()
                .flat_map(|overview| &overview.projects)
                .flat_map(|project| &project.worktrees)
                .find(|each| each.worktree == *worktree)
                .map_or("worktree", |each| each.name.as_str());
            format!("review · {name}")
        }
    }
}

impl TabInfo {
    /// The tab's name, else the name of its focused leaf.
    pub fn label(&self, leaf_title: impl Fn(&Leaf) -> String) -> String {
        if self.name.is_empty() {
            let leaves = self.layout.leaves();
            leaves
                .iter()
                .find(|leaf| Some(leaf.id) == self.focus)
                .or(leaves.first())
                .map(leaf_title)
                .unwrap_or_default()
        } else {
            self.name.clone()
        }
    }
}

/// Where a status bar says the client is.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Location {
    /// The worktree's name, or a plain directory's own name.
    pub name: String,
    /// Empty for a plain directory, and when the worktree has its name.
    pub branch: String,
    pub dirty: bool,
}

impl WorkspaceInfo {
    pub fn location(&self) -> Location {
        let Some(worktree) = &self.worktree else {
            return Location {
                name: self
                    .directory
                    .rsplit('/')
                    .next()
                    .unwrap_or_default()
                    .to_owned(),
                ..Location::default()
            };
        };
        let git = worktree.git.as_ref();
        Location {
            name: worktree.name.clone(),
            branch: git
                .map_or(worktree.branch.as_deref(), |git| git.branch.as_deref())
                .or(Some("detached"))
                .filter(|branch| *branch != worktree.name)
                .unwrap_or_default()
                .to_owned(),
            dirty: git.is_some_and(|git| git.changed > 0),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectInfo {
    pub project: u64,
    pub name: String,
    /// The common Git dir of a repository, or the directory.
    pub path: String,
    pub git: bool,
    pub worktrees: Vec<WorktreeInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceSummary {
    pub workspace: u64,
    pub name: String,
    pub directory: String,
    pub project: Option<u64>,
    pub worktree: Option<u64>,
    pub tabs: u32,
    /// The panes its tabs show, tab by tab.
    pub panes: Vec<PaneRef>,
    /// Interactive clients that show it.
    pub clients: u32,
}

/// One pane where a workspace shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaneRef {
    pub pane: u64,
    pub tab: u64,
    pub leaf: LeafId,
    /// The pane's status mark; a plain running pane has none. Since minor 3.
    pub mark: Option<Mark>,
    /// The kind of the agent session in the pane. Since minor 3.
    pub agent: Option<String>,
    /// The pane's loop: steps started and steps the cap grants. Since
    /// minor 17.
    pub looped: Option<(u32, u32)>,
    /// The pane's name. Since minor 27.
    pub name: String,
}

/// A worktree's review: its base and each changed file's state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewInfo {
    pub worktree: u64,
    /// The base branch's full ref, and the merge-base commit.
    pub base_ref: String,
    pub base: String,
    /// Files with unreviewed changes first, then the reviewed ones.
    pub files: Vec<ReviewFile>,
    /// Why there is no review, such as a missing base branch.
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Reviewed {
    No,
    /// Some of its changes are reviewed.
    Partly,
    Yes,
    /// A new file over the size cap: it cannot be reviewed.
    TooLarge,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewFile {
    pub path: String,
    pub reviewed: Reviewed,
    /// The unreviewed changes.
    pub diff: Option<twyx_core::diff::FileDiff>,
    /// Where its changes are against the main index. Since minor 10.
    pub index: IndexState,
}

/// Where a file's changes since the base are against the main index.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum IndexState {
    /// All in commits.
    Committed,
    /// Some in the working tree, none staged.
    Unstaged,
    /// Some staged, none left in the working tree.
    Staged,
    /// Some staged, some not.
    Partly,
}

/// What one shipping step ran and printed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShipReport {
    pub worktree: u64,
    /// The Git or `gh` command, as the user would type it.
    pub command: String,
    pub output: String,
    /// `None` while it runs in `pane`.
    pub result: Option<Result<(), String>>,
    pub pane: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum NoteState {
    Open,
    Sent,
    /// The lines it was on changed.
    Outdated,
    /// An agent's finding that the user has not decided on. Since minor 26.
    Proposed,
    /// A finding the user dismissed, which no client gets.
    Dismissed,
}

/// The agent that wrote a note.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NoteAgent {
    pub kind: String,
    /// The agent's own name for its session, when twyx knew it.
    pub session: Option<String>,
}

/// What an inbox item shows of a review an agent made.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewItem {
    pub worktree: u64,
    pub agent: String,
    pub findings: usize,
    /// The worktree's source changed while the agent reviewed.
    pub changed: bool,
}

/// What the user does with an agent's proposed note.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum NoteDecision {
    Keep,
    /// Keep it with this text.
    Edit(String),
    Dismiss,
}

/// A review note, anchored to lines of a file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NoteInfo {
    pub note: u64,
    pub path: String,
    /// The first and last line, from 1, in the file as it is now.
    pub lines: (u32, u32),
    pub body: String,
    pub state: NoteState,
    /// The agent that wrote it; `None` for the user.
    pub agent: Option<NoteAgent>,
}

/// One inbox item: an agent session, a pane or a landing that needs the
/// user.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboxItem {
    pub item: u64,
    /// `None` for a landing.
    pub pane: Option<u64>,
    pub reason: Reason,
    /// The pane's agent state and its source now, if an agent runs there.
    pub agent: Option<(AgentState, Source)>,
    pub mark: Option<Mark>,
    /// When the item appeared, in milliseconds since the Unix epoch.
    pub created_ms: u64,
    pub read: bool,
    /// `None` for a landing whose worktree has no workspace.
    pub workspace: Option<u64>,
    pub project: Option<String>,
    pub worktree: Option<String>,
    pub title: String,
    /// What the pane's agent or program says now, one line of plain text.
    pub message: Option<String>,
    /// The loop the pane runs, when the item is the loop's. Since minor 17.
    pub looped: Option<LoopItem>,
    /// The landing, when the item is a worktree's.
    pub landing: Option<LandingItem>,
    /// The review, when the item is a reviewer's end.
    pub review: Option<ReviewItem>,
    /// The machine the item is on, as the client that shows it knows it;
    /// `None` is the client's own.
    #[serde(skip)]
    pub machine: Option<String>,
    /// Whether that machine is out of reach, so the item may be old.
    #[serde(skip)]
    pub offline: bool,
}

/// What an inbox item says of a worktree's landing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LandingItem {
    pub worktree: u64,
    pub state: landing::State,
}

/// A worktree's landing: what stands between its branch and its base.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LandingInfo {
    pub worktree: u64,
    pub branch: Option<String>,
    /// The base branch's name; `None` on the base itself.
    pub base: Option<String>,
    /// HEAD's commit.
    pub head: String,
    pub state: Option<landing::State>,
    pub method: landing::Method,
    /// The commits the base does not have.
    pub commits: u32,
    /// Uncommitted paths.
    pub dirty: u32,
    /// Hunks not marked reviewed; `None` when they could not be read.
    pub unreviewed: Option<u32>,
    /// The paths in conflict with the base.
    pub conflicts: Vec<String>,
    /// Why a landing without a pull request cannot move the base.
    pub fixed: Option<String>,
    pub checks: Vec<LandCheck>,
    pub pull: Option<landing::PullRequest>,
    /// The pull request's threads, reviews and comments: text of strangers.
    pub threads: Vec<landing::Thread>,
    /// Whether twyx reads the pull request by itself.
    pub watching: bool,
    /// The worktree's commits that the pull request does not have.
    pub unpushed: u32,
    /// What a running local landing does now.
    pub doing: Option<String>,
    /// The loop that fixes the branch until it is ready: steps started and
    /// granted.
    pub fixing: Option<(u32, u32)>,
    /// How HEAD landed, if it did.
    pub merged: Option<landing::Merged>,
    /// The base's remote, and how many commits of the base it lacks.
    pub push_base: Option<(String, u32)>,
    /// What an agent gets to fix the failure, if there is one.
    pub failure: Option<String>,
    /// The last read or landing that failed.
    pub error: Option<String>,
}

/// A check as the landing sees it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LandCheck {
    pub name: String,
    /// Whether the landing needs it.
    pub land: bool,
    pub running: bool,
    /// The last result, and whether the source changed since.
    pub outcome: Option<(twyx_core::check::Outcome, bool)>,
}

/// The agent that fixes a branch until it is ready to land, and the most
/// steps it may take.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fix {
    pub agent: String,
    pub cap: u32,
}

/// What an inbox item says of its pane's loop.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoopItem {
    pub id: u64,
    pub state: twyx_core::loops::State,
    /// The question, the check result, or why the loop stopped.
    pub detail: String,
    /// Whether an answer can go into the next step's prompt: the session
    /// is not there to answer in.
    pub answers: bool,
}

/// What a loop runs: its step cap and its gate checks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoopSpec {
    pub cap: u32,
    pub checks: Vec<String>,
}

/// One loop. Since minor 17.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoopInfo {
    pub id: u64,
    pub agent: String,
    /// The prompt each step gets unless a step names the next one.
    pub prompt: String,
    pub cap: u32,
    /// The steps started, and the steps granted: the cap, and the cap again
    /// for each grant after it was reached.
    pub steps: u32,
    pub granted: u32,
    pub checks: Vec<String>,
    pub state: twyx_core::loops::State,
    /// Steps run the agent's print mode: no trusted turn end.
    pub headless: bool,
    /// The worktree the loop's steps run in now.
    pub worktree: String,
    pub pane: Option<u64>,
    /// The question, the check result, or why the loop stopped.
    pub detail: Option<String>,
    pub last: Option<StepInfo>,
}

/// One step of a loop.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepInfo {
    pub number: u32,
    pub worktree: String,
    pub prompt: String,
    /// What the agent reported, the last report when it reported twice.
    pub report: Option<twyx_core::loops::Report>,
    /// Why the step ended without acting on a report.
    pub ending: Option<String>,
    /// The worktree's source key the gate checks ran on.
    pub key: Option<String>,
    pub gates: Vec<(String, twyx_core::check::Outcome)>,
    pub started_ms: u64,
    pub ended_ms: Option<u64>,
}

/// Every project, worktree and workspace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Overview {
    pub projects: Vec<ProjectInfo>,
    pub workspaces: Vec<WorkspaceSummary>,
}

/// What removing a worktree would lose, for the user to confirm.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemovalPlan {
    /// Confirms this plan, and only this plan.
    pub plan: u64,
    pub worktree: WorktreeInfo,
    /// Changed and untracked paths, with their two-letter status.
    pub dirty: Vec<(String, String)>,
    /// Commits no remote-tracking branch has.
    pub unpushed: Vec<CommitInfo>,
    /// All unpushed commits, of which `unpushed` lists the newest.
    pub unpushed_total: u32,
    /// Commits the base branch does not have, and the base.
    pub unmerged: Vec<CommitInfo>,
    pub base: Option<String>,
    /// How the branch landed, if it did: neither list has the commits that
    /// landed.
    pub landed: Option<landing::Merged>,
    /// The branch a confirmation may delete; `None` when HEAD is detached.
    pub branch: Option<String>,
    /// Live panes that the removal kills: those spawned in the worktree and
    /// those in its workspace.
    pub panes: Vec<PaneInfo>,
}

/// A worktree's `.twyx/worktree.toml`, as the trust prompt shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetupInfo {
    pub worktree: u64,
    /// Relative to the worktree.
    pub path: String,
    /// The SHA-256 of the content shown here.
    pub hash: String,
    pub trusted: bool,
    /// Paths linked from the main worktree.
    pub shared: Vec<String>,
    pub commands: Vec<String>,
    /// Why the file could not be read; it does not run.
    pub error: Option<String>,
}

/// What setting up a worktree did.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetupReport {
    /// Gitignored paths copied from the main worktree.
    pub copied: Vec<String>,
    /// Shared paths linked from the main worktree.
    pub linked: Vec<String>,
    /// The pane that runs the setup commands.
    pub pane: Option<u64>,
    /// The setup file is not trusted in its content, so nothing of it ran.
    pub untrusted: bool,
    pub errors: Vec<String>,
}

/// Where a recipe comes from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum RecipeSource {
    BuiltIn,
    /// A file in the user's config; it needs no trust.
    User {
        path: String,
    },
    /// A file in the workspace's `.twyx/recipes`; it runs only while its
    /// content is trusted.
    Repository {
        path: String,
        /// The SHA-256 of the content shown here.
        hash: String,
        trusted: bool,
    },
}

/// One pane of a recipe, as the trust prompt lists it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecipePaneInfo {
    pub name: String,
    /// `None` runs the shell.
    pub command: Option<String>,
    pub dir: Option<String>,
    pub env: Vec<(String, String)>,
    pub agent: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecipeInfo {
    pub name: String,
    pub description: String,
    pub source: RecipeSource,
    /// Why the file could not be read; such a recipe cannot run.
    pub error: Option<String>,
    pub tabs: u32,
    pub panes: Vec<RecipePaneInfo>,
    /// Whether it opens in a new worktree.
    pub new_worktree: bool,
    /// A recipe of the same name in a source that wins over this one.
    pub shadowed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommitInfo {
    pub oid: String,
    pub subject: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerHello {
    pub major: u16,
    pub minor: u16,
    pub build: String,
    /// The daemon's process id.
    pub pid: u32,
    /// The identity of this client for the rest of the connection.
    pub client: u64,
    pub panes: Vec<PaneInfo>,
    /// Interactive clients attached before this one.
    pub clients: u32,
    /// Holders this daemon found but cannot adopt.
    pub legacy: Vec<LegacyHolder>,
    /// Whether the user last opened or closed the TUI's sidebar, once they
    /// did. Since minor 19.
    pub sidebar: Option<bool>,
}

/// A holder that speaks a protocol major this daemon cannot adopt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LegacyHolder {
    pub socket: String,
    pub major: u16,
    pub pid: Option<u32>,
}

/// Where a new pane goes, relative to the client's focus.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Place {
    Split(Axis),
    Stack,
    Floating,
    NewTab,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ToDaemon {
    Hello(ClientHello),
    /// The client's tab area changed.
    Resize {
        cols: u16,
        rows: u16,
    },
    /// An input event for the focused pane.
    Input(InputEvent),
    TakeLease,
    /// Ask for a full screen instead of the next frame.
    Snapshot {
        pane: u64,
    },
    NewPane {
        launch: Launch,
        cwd: String,
        place: Place,
        /// Whether the pane keeps a history on disk; config can still turn
        /// history off for every pane.
        history: bool,
    },
    /// Ends a pane's process. Its leaf stays and shows the exit.
    KillPane {
        pane: u64,
    },
    /// Ends the focused pane's process and removes its leaf.
    ClosePane,
    /// Starts an ended pane's command again in a new holder, in its leaf.
    RunAgain {
        pane: u64,
    },
    Focus {
        side: Side,
    },
    FocusLeaf {
        leaf: LeafId,
    },
    ResizePane {
        side: Side,
    },
    SwapPane {
        side: Side,
    },
    ToggleZoom,
    ToggleFloating,
    MoveFloating {
        leaf: LeafId,
        geometry: Fractions,
    },
    /// Moves a leaf where a drag dropped it. Since minor 12.
    DropLeaf {
        leaf: LeafId,
        drop: Drop,
    },
    /// Moves the rule on `side` of a tiled leaf by whole cells.
    DragRule {
        leaf: LeafId,
        side: Side,
        cells: i32,
    },
    SelectTab {
        tab: u64,
    },
    /// The next or previous tab, wrapping at the ends.
    CycleTab {
        forward: bool,
    },
    /// The tab at a zero-based position.
    SelectTabAt {
        index: usize,
    },
    /// Moves the focused floating pane one step.
    NudgeFloating {
        side: Side,
    },
    RenameTab {
        tab: u64,
        name: String,
    },
    /// Ends every pane in the tab and removes it.
    CloseTab {
        tab: u64,
    },
    /// Closes the tab this client shows.
    CloseFocusedTab,
    /// A copy mode action for the focused pane. The actions a holder reads
    /// since holder protocol minor 8 are read since minor 20; a daemon
    /// gives a holder before minor 8 the nearest action it has, or refuses.
    Copy(CopyAction),
    /// Ends every legacy holder and forgets its socket.
    KillLegacy,
    /// Deletes every pane's history. Running panes start a new one.
    PurgeHistory,
    /// Opens the project a path is in, and the workspace of its worktree or
    /// directory. An interactive client switches to it; a command switches
    /// the interactive client that last sent input when `switch` is set.
    Open {
        path: String,
        switch: bool,
    },
    /// Shows a workspace: in this client, or for a command in the
    /// interactive client that last sent input.
    SwitchWorkspace {
        workspace: u64,
    },
    /// Every project, worktree and workspace; with `refresh`, after Git
    /// has been read again.
    Overview {
        refresh: bool,
    },
    /// Creates a worktree of a project on a branch, new from `start` (the
    /// base branch when `None`) or existing, and its workspace.
    NewWorktree {
        project: u64,
        branch: String,
        start: Option<String>,
    },
    /// Asks what removing a worktree would lose.
    PlanRemoval {
        worktree: u64,
    },
    /// Removes a worktree as the plan listed it: its panes are killed
    /// first, and its changes are discarded only when the plan listed them.
    /// With `delete_branch`, the branch goes too: with `git branch -d`, or
    /// `-D` when the plan listed its unmerged commits.
    RemoveWorktree {
        plan: u64,
        delete_branch: bool,
    },
    /// A worktree's setup file, for the trust prompt.
    Setup {
        worktree: u64,
    },
    /// Trusts a worktree's setup file whose content has this hash.
    TrustSetup {
        worktree: u64,
        hash: String,
    },
    /// Sets a worktree up again: copies, links and, when trusted, the
    /// setup commands in a pane.
    RunSetup {
        worktree: u64,
    },
    /// The recipes a workspace can run: built in, the user's, and its
    /// repository's.
    Recipes {
        workspace: u64,
    },
    /// Opens a recipe's tabs in a workspace, or in a new worktree on
    /// `branch`. `switch` works as for `Open`.
    RunRecipe {
        workspace: u64,
        name: String,
        branch: Option<String>,
        switch: bool,
    },
    /// Trusts a repository recipe whose content has this hash.
    TrustRecipe {
        workspace: u64,
        name: String,
        hash: String,
    },
    /// Ask the daemon to exit. Panes keep running.
    Shutdown,
    /// Sends an `Overview` and the `Inbox` now and after every change to
    /// them, for a sidebar.
    WatchOverview,
    /// Whether this client shows its sidebar: the daemon then keeps every
    /// worktree's branch and dirty state current, not only the shown one's.
    ShowSidebar {
        shown: bool,
    },
    /// An agent integration's event for a pane. Since minor 1.
    Notify {
        pane: u64,
        /// The agent kind, when the integration names it.
        agent: Option<String>,
        event: AgentEvent,
        session: Option<String>,
    },
    /// Resumes the agent sessions of ended panes, each in a new holder in
    /// its leaf. The client asked the user first. Since minor 2.
    Resume {
        panes: Vec<u64>,
    },
    /// Sends the `Inbox` once. Since minor 3.
    Inbox,
    /// Sets an inbox item unread again. Since minor 3.
    MarkUnread {
        item: u64,
    },
    /// Removes an inbox item. Since minor 3.
    Dismiss {
        item: u64,
    },
    /// Starts a task in the project of `workspace`: one new worktree per
    /// entry of `agents`, each with that agent kind (`None` for a shell)
    /// and the prompt. An empty name gets one made from the prompt; empty
    /// `agents` is one default agent. Since minor 5.
    NewTask {
        workspace: u64,
        name: String,
        start: Option<String>,
        agents: Vec<Option<String>>,
        prompt: Option<String>,
        /// Run each agent as a loop with the prompt. Since minor 17.
        looping: Option<LoopSpec>,
        /// Since minor 25.
        item: Option<TaskItem>,
    },
    /// Sends the worktree's `Review`. Since minor 6.
    Review {
        worktree: u64,
    },
    /// Marks hunks of a file reviewed, or the whole file without `hunks`,
    /// then sends the `Review`. Since minor 6.
    MarkReviewed {
        worktree: u64,
        path: String,
        hunks: Option<Vec<u64>>,
    },
    /// Shows a worktree's review leaf, or opens one in a new tab; the
    /// worktree of the client's workspace when `None`. Since minor 7.
    OpenReview {
        worktree: Option<u64>,
    },
    /// Sends the worktree's `Notes`. Since minor 8.
    Notes {
        worktree: u64,
    },
    /// Adds a note on lines of a file as the working tree has it now.
    /// Since minor 8.
    AddNote {
        worktree: u64,
        path: String,
        lines: (u32, u32),
        body: String,
    },
    /// Sends the worktree's open notes to an agent pane under Invariant 5,
    /// else to the clipboard, and marks them sent. Since minor 8.
    SendNotes {
        worktree: u64,
        pane: u64,
    },
    /// Sends the worktree's `Checks`. Since minor 9.
    Checks {
        worktree: u64,
    },
    /// Starts a run of a check in the worktree, as a pane without a leaf.
    /// Since minor 9.
    RunCheck {
        worktree: u64,
        name: String,
    },
    /// Stops a running check; its result is `cancelled`. Since minor 9.
    CancelCheck {
        worktree: u64,
        name: String,
    },
    /// Trusts the worktree's repository check file at the hash the user
    /// saw, then sends the `Checks`. Since minor 9.
    TrustChecks {
        worktree: u64,
        hash: String,
    },
    /// Shows a pane in a leaf: its own, or a new tab's for a pane without
    /// one, such as a check run. Since minor 9.
    ShowPane {
        pane: u64,
    },
    /// Stages or unstages on the main index: the changes under review
    /// hunks of a file, a whole file without `hunks`, or every change
    /// without `path`. Sends `Shipped`, then the `Review`. Since minor 10.
    Stage {
        worktree: u64,
        path: Option<String>,
        hunks: Option<Vec<u64>>,
        unstage: bool,
    },
    /// Stages the files whose changes are all reviewed. Since minor 10.
    StageReviewed {
        worktree: u64,
    },
    /// Commits the staged changes in a pane, where the hooks run.
    /// Since minor 10.
    Commit {
        worktree: u64,
        message: String,
    },
    /// Pushes the worktree's branch in a pane, setting the upstream on the
    /// first push. Since minor 10.
    Push {
        worktree: u64,
    },
    /// Runs `gh pr create` for the worktree's branch in a pane, then
    /// watches the pull request, and with `fix` starts a loop that fixes it
    /// until it is ready. Since minor 10.
    OpenPullRequest {
        worktree: u64,
        title: String,
        body: String,
        fix: Option<Fix>,
    },
    /// Answered with `Synced` once every request before it is handled, so a
    /// request with no answer of its own can tell it was not refused.
    /// Since minor 11.
    Sync {
        token: u64,
    },
    /// Input for one pane, through the same queue as a client's keys and
    /// pastes. Since minor 11.
    SendToPane {
        pane: u64,
        input: Vec<InputEvent>,
    },
    /// Sends `Workspace` for any workspace. Since minor 11.
    WorkspaceInfo {
        workspace: u64,
    },
    /// Shows a tab in the interactive client that last had input, or in
    /// this one. Since minor 11.
    ShowTab {
        tab: u64,
    },
    /// Sends the `Files` of a workspace's directory. Since minor 14.
    Files {
        workspace: u64,
    },
    /// Finds text in the files of a workspace's directory; sends `Found`.
    /// Since minor 14.
    FindInFiles {
        workspace: u64,
        query: String,
    },
    /// Opens a file in the Neovim of a pane in this client's workspace, at
    /// a line; starts Neovim in a new pane when none runs. Since minor 14.
    OpenInEditor {
        path: String,
        line: Option<u32>,
    },
    /// The paper and ink this client shows panes on; the panes of the
    /// tabs whose size it leases report them. Since minor 15.
    Colours(crate::holder::PaneColours),
    /// Shows the document leaf of a file, or opens one in a new tab of
    /// the workspace whose directory holds it. A relative path is relative
    /// to this client's workspace. A command client only records it, or
    /// with `switch` shows it in the interactive client that last had
    /// input. Since minor 16.
    OpenDocument {
        path: String,
        switch: bool,
    },
    /// Sends the `Document` of a document leaf, unless the file is still
    /// as it was at `since`, its modification time in milliseconds.
    /// Since minor 16.
    Document {
        leaf: LeafId,
        since: Option<i64>,
    },
    /// Starts a loop of `agent` in a new tab of the worktree's workspace.
    /// Since minor 17.
    StartLoop {
        worktree: u64,
        agent: String,
        prompt: String,
        spec: LoopSpec,
    },
    /// A step's report, from the pane it runs in. Since minor 17.
    ReportStep {
        pane: u64,
        report: twyx_core::loops::Report,
    },
    /// Sends `Loops`. Since minor 17.
    Loops,
    /// Sends `LoopSteps` for one loop. Since minor 17.
    LoopSteps {
        id: u64,
    },
    /// Ends a loop after its running step, or with `now` at once with the
    /// agent's process. Since minor 17.
    StopLoop {
        id: u64,
        now: bool,
    },
    /// The inbox's continue key: runs the approved step, or a fresh step
    /// after a block or the cap, with the answer in its prompt.
    /// Since minor 17.
    ContinueLoop {
        id: u64,
        answer: Option<String>,
    },
    /// Scrolls a pane's viewport through its history by lines, up when
    /// negative, as the wheel does, without copy mode. The pane need not
    /// have the focus. A pane whose holder is older than holder protocol
    /// minor 7 does not scroll. Since minor 18.
    Scroll {
        pane: u64,
        lines: i32,
    },
    /// An input event for one pane of the tab this client shows, which
    /// need not have the focus, as the wheel sends one to the pane under
    /// the pointer. Since minor 18.
    InputTo {
        pane: u64,
        event: InputEvent,
    },
    /// A new pane placed by `place` beside pane `pane`, in that pane's tab
    /// and workspace, rather than at the client's focus. Without `cwd` it
    /// starts in the directory `pane` is in now: the one its foreground
    /// process last reported with OSC 7, else the one the system reports
    /// for that process, else the one `pane` started in. A client that
    /// shows `pane`'s tab moves its focus to the new pane, and to a new
    /// tab; no other client changes tab. Since minor 19.
    NewPaneBeside {
        pane: u64,
        launch: Launch,
        cwd: Option<String>,
        place: Place,
        history: bool,
    },
    /// Changes the mouse selection of a pane of the tab this client
    /// shows; the holder keeps it, so its text is the engine's. A `Copy`
    /// is answered with `Selected`. Only for a pane whose frames say it
    /// selects ([`crate::grid::Frame::selects`]). Since minor 20.
    Select {
        pane: u64,
        action: SelectAction,
    },
    /// Asks for the line of text at a cell of a pane of the tab this
    /// client shows, soft wraps joined, as the pane's holder has it; it
    /// is answered with `LineAt`. Only for a pane whose frames say it
    /// selects ([`crate::grid::Frame::selects`]). Since minor 20.
    LineAt {
        pane: u64,
        col: u16,
        row: u16,
    },
    /// Opens a file a pane printed the path of, in the Neovim of that
    /// pane's workspace as `OpenInEditor` does. A relative path is
    /// relative to the directory the pane is in now, else to its
    /// workspace's directory; `~/` is the home directory. A path that
    /// names no file is refused. Since minor 20.
    OpenPathFrom {
        pane: u64,
        path: String,
        line: Option<u32>,
    },
    /// Moves a tab to a zero-based position among its workspace's tabs,
    /// as a drag in the tab bar does; past the end is the end. Since
    /// minor 21.
    MoveTab {
        tab: u64,
        to: usize,
    },
    /// Moves the tab this client shows one place, wrapping at the ends.
    /// Since minor 21.
    ShiftTab {
        forward: bool,
    },
    /// Closes a pane or a tab as `ClosePane`, `CloseTab` and
    /// `CloseFocusedTab` do, unless `ask` is set and a pane in it runs a
    /// program: then nothing closes, and the daemon answers this client
    /// with `ConfirmClose`. Since minor 21.
    Close {
        what: Closing,
        ask: bool,
    },
    /// Reads a pane's text, as its holder's engine has it: the live screen
    /// when `lines` is `None`, else the last `lines` lines of its history
    /// and screen. `ansi` keeps colours and styles as escape sequences. A
    /// pane whose process ended gives the last lines it showed, as plain
    /// text. Answered with `PaneText` for `token`. Since minor 21.
    ReadPane {
        token: u64,
        pane: u64,
        lines: Option<u32>,
        ansi: bool,
    },
    /// Waits until a line of the last `lines` lines of a pane matches
    /// `pattern`, a regular expression, at once if one does already, or
    /// until `timeout_ms` passes. Answered with `PaneText` for `token`,
    /// with the line that matched. Since minor 21.
    WaitPane {
        token: u64,
        pane: u64,
        pattern: String,
        lines: u32,
        timeout_ms: u64,
    },
    /// The user opened or closed the TUI's sidebar: every later TUI starts
    /// that way. Since minor 22.
    KeepSidebar {
        open: bool,
    },
    /// Waits until the agent in a pane, or another program there that
    /// reports its own state, is in `state`, at once if it is, or until
    /// `timeout_ms` passes. Answered with `PaneText` for `token`, with the
    /// state's name. Since minor 23.
    WaitState {
        token: u64,
        pane: u64,
        state: AgentState,
        timeout_ms: u64,
    },
    /// Answered with `Landing`. With `read`, a watched pull request and its
    /// comments are read again. Since minor 24.
    Landing {
        worktree: u64,
        read: bool,
    },
    /// Starts or stops watching the pull request of the worktree's branch.
    /// Since minor 24.
    WatchPull {
        worktree: u64,
        watch: bool,
    },
    /// Lands the branch while it is at `head`, the commit the user saw:
    /// merges pull request `pull` in a pane, or without one moves the base
    /// once the checks passed. Since minor 24.
    Land {
        worktree: u64,
        head: String,
        pull: Option<u64>,
    },
    /// Pushes the base branch in a pane. Since minor 24.
    PushBase {
        worktree: u64,
    },
    /// Starts a loop that fixes the branch until it is ready to land.
    /// Answered with `LoopStarted`. Since minor 24.
    FixUntilReady {
        worktree: u64,
        fix: Fix,
    },
    /// Pastes text the user chose into an agent's prompt, or gives it back
    /// for the clipboard. Answered with `Delivered`. Since minor 24.
    SendText {
        pane: u64,
        text: String,
    },
    /// Reads the open issues and pull requests of the workspace's project.
    /// Answered with `TaskItems`. Since minor 25.
    TaskItems {
        workspace: u64,
    },
    /// Reads one issue or pull request, by number or URL. Answered with
    /// `TaskItem`. Since minor 25.
    TaskItem {
        workspace: u64,
        reference: String,
    },
    /// Starts an agent that reviews the worktree's changes, in a tab of its
    /// own; `line` ends its prompt. Answered with `ReviewerStarted`. Since
    /// minor 26.
    StartReviewer {
        worktree: u64,
        agent: String,
        line: String,
    },
    /// Decides on an agent's proposed note, then sends the worktree's
    /// `Notes`. Refused for an agent. Since minor 26.
    DecideNote {
        note: u64,
        decision: NoteDecision,
    },
    /// This client runs in `pane`, by its own word. Since minor 26.
    RunsIn {
        pane: u64,
    },
    /// The user looks at another machine in this client: it gets the
    /// overview, the inbox and notifications, and no screens, sizes no tab
    /// and shows no workspace, until `Attend`. Since minor 27.
    Rest,
    /// The user looks at this machine again, or for the first time on a
    /// connection that greeted as a command. Answered as a greeting is,
    /// with `Welcome` and what the client shows. Since minor 27.
    Attend {
        cols: u16,
        rows: u16,
        workspace: Option<u64>,
    },
    /// As `Resize`, from a client too narrow for two panes: the pane with
    /// its focus gets the whole area, and the others keep their sizes, until
    /// the next `Resize`. Since minor 28.
    OnePane {
        cols: u16,
        rows: u16,
    },
    /// The user gave the client input this long ago, there or on another
    /// machine. Since minor 28.
    Present {
        ago_ms: u64,
    },
}

/// What a `Close` closes. Since minor 21.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Closing {
    /// The pane that has this client's focus.
    FocusedPane,
    /// The tab this client shows.
    FocusedTab,
    /// One leaf and its pane.
    Leaf(LeafId),
    Tab(u64),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum FromDaemon {
    /// Greets a client this build cannot serve. Every build keeps this
    /// first variant and its fields as they are, so any client can read it
    /// and stop the daemon.
    Unsupported {
        major: u16,
        minor: u16,
        pid: u32,
    },
    Welcome(ServerHello),
    /// A frame body, as the holder published it.
    Frame {
        pane: u64,
        seq: u64,
        body: Vec<u8>,
    },
    /// A snapshot body, as the holder published it.
    Snapshot {
        pane: u64,
        seq: u64,
        body: Vec<u8>,
    },
    /// The workspace's tabs and layouts, after any change.
    Workspace(WorkspaceInfo),
    /// This client's tab and focused leaf.
    Focus {
        tab: Option<u64>,
        leaf: Option<LeafId>,
    },
    Pane(PaneInfo),
    /// A pane is gone: its leaf was closed.
    PaneClosed {
        pane: u64,
    },
    /// The daemon could not do what this client asked.
    Refused {
        reason: String,
    },
    /// A pane asked to put text in the user's clipboard.
    Clipboard {
        pane: u64,
        text: String,
    },
    /// A path opened: its workspace, and the client that now shows it.
    Opened {
        workspace: u64,
        client: Option<u64>,
    },
    /// A workspace switch: the client that now shows it, if any.
    Switched {
        workspace: u64,
        client: Option<u64>,
    },
    Overview(Overview),
    WorktreeAdded {
        worktree: WorktreeInfo,
        workspace: u64,
        setup: SetupReport,
    },
    RemovalPlan(RemovalPlan),
    /// A worktree is gone. `branch` says what became of its branch when
    /// the confirmation asked to delete it.
    WorktreeRemoved {
        worktree: u64,
        branch: Option<Result<String, String>>,
    },
    /// `None` when the worktree has no setup file.
    SetupFile(Option<SetupInfo>),
    SetupTrusted {
        worktree: u64,
    },
    SetupDone {
        worktree: u64,
        report: SetupReport,
    },
    Recipes(Vec<RecipeInfo>),
    /// A recipe opened its tabs in a workspace, shown in `client`.
    RecipeOpened {
        workspace: u64,
        tabs: Vec<u64>,
        client: Option<u64>,
    },
    RecipeTrusted {
        name: String,
    },
    /// The inbox, newest first. Since minor 3.
    Inbox(Vec<InboxItem>),
    /// A task's agent started in its worktree's workspace. `note` says
    /// what the user must do, such as paste a prompt. Since minor 5.
    TaskStarted {
        workspace: u64,
        branch: String,
        note: Option<String>,
    },
    /// Show a notification for an inbox item: the daemon chose this client.
    /// The text is plain and short. Since minor 4.
    Notify {
        title: String,
        body: String,
        sound: bool,
        /// The pane the item is for, to show on a click; `None` for a
        /// landing. Since minor 13.
        pane: Option<u64>,
    },
    /// A worktree's review. Since minor 6.
    Review(ReviewInfo),
    /// What became of text twyx typed into a pane for the user: `Err`
    /// says why it went to the clipboard instead. Since minor 8.
    Delivered {
        pane: u64,
        result: Result<(), String>,
    },
    /// A worktree's review notes, oldest first. Since minor 8.
    Notes {
        worktree: u64,
        notes: Vec<NoteInfo>,
    },
    /// A worktree's checks and their last runs. Since minor 9.
    Checks(ChecksInfo),
    /// A check run started in `pane`. Since minor 9.
    CheckStarted {
        worktree: u64,
        name: String,
        pane: u64,
    },
    /// A check run ended; every client gets it. Since minor 9.
    CheckEnded(CheckRun),
    /// A shipping step started in a pane, or ended. Since minor 10.
    Shipped(ShipReport),
    /// Every request before the `Sync` with this token is handled.
    /// Since minor 11.
    Synced {
        token: u64,
    },
    /// The files of a workspace's directory. Since minor 14.
    Files(FileList),
    /// Text found in a workspace's files. Since minor 14.
    Found(FoundText),
    /// The text of a document leaf's file. Since minor 16.
    Document(DocumentText),
    /// A loop started; `note` says when its steps run headless. A loop that
    /// waits for CI first has no pane yet. Since minor 17.
    LoopStarted {
        id: u64,
        pane: Option<u64>,
        note: Option<String>,
    },
    /// Every loop, newest first. Since minor 17.
    Loops(Vec<LoopInfo>),
    /// One loop and its steps, oldest first. Since minor 17.
    LoopSteps {
        info: LoopInfo,
        steps: Vec<StepInfo>,
    },
    /// A loop changed; every client gets it. Since minor 17.
    Loop(LoopInfo),
    /// The text of a pane's mouse selection, for this client's `Select`
    /// `Copy` only. Since minor 20.
    Selected {
        pane: u64,
        text: String,
    },
    /// The line of text a `LineAt` asked for, for this client only: soft
    /// wraps joined, without the blanks at its end, and the index in
    /// chars of the character on the cell. Since minor 20.
    LineAt {
        pane: u64,
        text: String,
        at: u32,
    },
    /// A `Close` with `ask` found programs running, for this client only:
    /// `what` names the leaf or the tab, and `programs` what runs in its
    /// panes, such as `nvim` or an agent kind. Since minor 21.
    ConfirmClose {
        what: Closing,
        programs: Vec<String>,
    },
    /// A pane rang its bell: the client rings the outer terminal's. The
    /// daemon sends it to the clients that show the pane's workspace, else
    /// to the one used last, at most once a second each, and not at all
    /// with `[bell] audible = false`. Since minor 21.
    Bell {
        pane: u64,
    },
    /// The panes that rang their bell or sent a notification while they
    /// were not in view in a focused client, until they come into view.
    /// Sent to every interactive client whenever it changes. Since minor
    /// 21.
    Bells {
        panes: Vec<u64>,
    },
    /// The answer to this client's `ReadPane` or `WaitPane` with `token`:
    /// the text, and whether it kept only its end; or why there is none.
    /// Since minor 21.
    PaneText {
        token: u64,
        pane: u64,
        result: Result<(String, bool), String>,
    },
    /// A worktree's landing, for this client. Since minor 24.
    Landing(Box<LandingInfo>),
    /// A worktree's landing changed: a client that shows it asks again.
    /// Since minor 24.
    LandingMoved {
        worktree: u64,
    },
    /// A landing without a pull request moved the base to `commit`. `push`
    /// names the base's remote, if any. For the client that asked. Since
    /// minor 24.
    Landed {
        worktree: u64,
        base: String,
        commit: String,
        push: Option<String>,
    },
    /// The open issues and pull requests of a workspace's project, newest
    /// first. Since minor 25.
    TaskItems {
        workspace: u64,
        items: Result<Vec<Item>, String>,
    },
    /// One issue or pull request, with its text. Since minor 25.
    TaskItem {
        reference: String,
        item: Result<Box<Item>, String>,
    },
    /// The answer to `StartReviewer`. Since minor 26.
    ReviewerStarted {
        worktree: u64,
        agent: String,
        pane: u64,
    },
}

/// A document leaf's file as the daemon read it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocumentText {
    pub leaf: LeafId,
    pub path: String,
    /// The directory of the leaf's workspace: local images and links stay
    /// inside it.
    pub root: String,
    /// Empty when the file could not be read.
    pub text: String,
    /// The file's modification time in milliseconds.
    pub modified: Option<i64>,
    /// The file is longer than the text holds.
    pub truncated: bool,
    pub error: Option<String>,
}

/// The files of a workspace's directory: the tracked and the untracked
/// files that are not ignored, or for a plain directory every file its
/// ignore files do not hide.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileList {
    pub workspace: u64,
    /// The directory the paths are relative to.
    pub root: String,
    /// Sorted, with `/` between parts.
    pub paths: Vec<String>,
    /// More files exist than the list holds.
    pub truncated: bool,
    pub error: Option<String>,
}

/// The lines of a workspace's files that hold a query.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FoundText {
    pub workspace: u64,
    pub query: String,
    pub root: String,
    pub hits: Vec<Hit>,
    /// More lines hold the query than the list holds.
    pub truncated: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hit {
    /// Relative to the root.
    pub path: String,
    /// From 1.
    pub line: u32,
    /// The line, cut to a length.
    pub text: String,
}

/// A worktree's checks: the user's, then the repository's.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChecksInfo {
    pub worktree: u64,
    /// The worktree's source key now; `None` when Git could not make it.
    pub key: Option<String>,
    pub checks: Vec<CheckInfo>,
    /// The repository check file, when the worktree has one.
    pub file: Option<CheckFile>,
    /// Why the source key could not be made.
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckInfo {
    pub check: twyx_core::check::Check,
    /// From the repository check file, not the user's config.
    pub repository: bool,
    /// The last run, running or ended.
    pub run: Option<CheckRun>,
}

/// The repository check file, for the trust prompt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckFile {
    /// Relative to the worktree.
    pub path: String,
    /// The SHA-256 of the content shown here.
    pub hash: String,
    pub trusted: bool,
    /// Why the file could not be read; its checks do not run.
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckRun {
    pub worktree: u64,
    pub name: String,
    pub command: String,
    /// The run's pane, while twyx keeps it.
    pub pane: Option<u64>,
    /// `None` while it runs.
    pub outcome: Option<twyx_core::check::Outcome>,
    /// `None` for a signal, or while it runs.
    pub exit: Option<u32>,
    pub key_before: String,
    pub key_after: Option<String>,
    /// The last lines of its output.
    pub tail: String,
    pub started_ms: u64,
    pub ended_ms: Option<u64>,
    /// The worktree's source key moved on from the one it ran on.
    pub stale: bool,
}

/// The first minor that reads the copy actions of holder protocol minor 8.
pub const COPY_MINOR: u16 = 20;

/// The first minor that moves tabs: `MoveTab` and `ShiftTab`.
pub const TABS_MINOR: u16 = 21;

/// The first minor that asks before it closes a busy pane: `Close`.
pub const CLOSE_MINOR: u16 = 21;

/// What the client tells the user when a daemon of client protocol minor
/// `minor` cannot do `command`, which [`request`] then leaves unsent.
pub fn too_old(command: Command, minor: u16) -> Option<&'static str> {
    match command {
        Command::MoveTabLeft | Command::MoveTabRight if minor < TABS_MINOR => Some(TOO_OLD_TO_MOVE),
        _ => None,
    }
}

/// The note for a tab move the daemon cannot make.
pub const TOO_OLD_TO_MOVE: &str = "this daemon is too old to move tabs; `twyx daemon stop` ends it and the next twyx starts the new one";

/// The client protocol minor that brings `Bell` and `Bells`.
pub const BELL_MINOR: u16 = 21;

/// The first minor whose daemon can rest a client that looks at another
/// machine.
pub const MACHINES_MINOR: u16 = 27;

/// The first minor whose daemon sizes one pane for a narrow client, and
/// hears that a user is there.
pub const AWAY_MINOR: u16 = 28;

/// The request a keymap command makes of the daemon, for a client whose
/// focused pane is `focused`, of a daemon that speaks client protocol
/// minor `minor`. `None` for a command the client handles alone.
pub fn request(command: Command, focused: Option<&PaneInfo>, minor: u16) -> Option<ToDaemon> {
    // A new pane starts where the focused pane's shell is now; a daemon
    // before minor 19 knows only where it started.
    let new_pane = |place| match focused {
        Some(pane) if minor >= 19 => ToDaemon::NewPaneBeside {
            pane: pane.pane,
            launch: Launch::Shell,
            cwd: None,
            place,
            history: true,
        },
        _ => ToDaemon::NewPane {
            launch: Launch::Shell,
            cwd: focused.map(|pane| pane.cwd.clone()).unwrap_or_default(),
            place,
            history: true,
        },
    };
    Some(match command {
        Command::SplitRight => new_pane(Place::Split(Axis::Row)),
        Command::SplitDown => new_pane(Place::Split(Axis::Column)),
        Command::NewStacked => new_pane(Place::Stack),
        Command::NewFloating => new_pane(Place::Floating),
        Command::NewTab => new_pane(Place::NewTab),
        // Since minor 21 the daemon asks first when the pane runs a
        // program.
        Command::ClosePane if minor >= CLOSE_MINOR => ToDaemon::Close {
            what: Closing::FocusedPane,
            ask: true,
        },
        Command::ClosePane => ToDaemon::ClosePane,
        Command::RunAgain => ToDaemon::RunAgain {
            pane: focused?.pane,
        },
        Command::Review => ToDaemon::OpenReview { worktree: None },
        Command::Focus(side) => ToDaemon::Focus { side },
        Command::Resize(side) => ToDaemon::ResizePane { side },
        Command::Swap(side) => ToDaemon::SwapPane { side },
        Command::MoveFloating(side) => ToDaemon::NudgeFloating { side },
        Command::ToggleZoom => ToDaemon::ToggleZoom,
        Command::ToggleFloating => ToDaemon::ToggleFloating,
        Command::NextTab => ToDaemon::CycleTab { forward: true },
        Command::PreviousTab => ToDaemon::CycleTab { forward: false },
        Command::GoToTab(number) => ToDaemon::SelectTabAt {
            index: usize::from(number.saturating_sub(1)),
        },
        Command::CloseTab if minor >= CLOSE_MINOR => ToDaemon::Close {
            what: Closing::FocusedTab,
            ask: true,
        },
        Command::CloseTab => ToDaemon::CloseFocusedTab,
        Command::MoveTabLeft | Command::MoveTabRight if minor < TABS_MINOR => return None,
        Command::MoveTabLeft | Command::MoveTabRight => ToDaemon::ShiftTab {
            forward: command == Command::MoveTabRight,
        },
        // A daemon before minor 20 cannot read the motions added since.
        Command::CopyMove(motion) if minor < COPY_MINOR && motion.holder_minor() > 1 => {
            return None;
        }
        Command::CopyMove(motion) => ToDaemon::Copy(CopyAction::Move(motion)),
        Command::CopySelect => ToDaemon::Copy(CopyAction::Select),
        Command::CopySelectLine => ToDaemon::Copy(CopyAction::SelectLine),
        Command::CopyYank => ToDaemon::Copy(CopyAction::Yank),
        Command::CopyNext => ToDaemon::Copy(CopyAction::Next),
        Command::CopyPrevious => ToDaemon::Copy(CopyAction::Previous),
        Command::Detach
        | Command::Resume
        | Command::Integrations
        | Command::Inbox
        | Command::Checks
        | Command::OpenFile
        | Command::FindInFiles
        | Command::Files
        | Command::NewTask
        | Command::NewLoop
        | Command::Landing
        | Command::ToggleSidebar
        | Command::Switcher
        | Command::SidebarUp
        | Command::SidebarDown
        | Command::SidebarOpen
        | Command::NextWorkspace
        | Command::PreviousWorkspace
        | Command::NewWorktree
        | Command::RemoveWorktree
        | Command::SetupWorktree
        | Command::OpenProject
        | Command::Enter(_)
        | Command::Palette
        | Command::Help
        | Command::RenameTab
        | Command::CopySearch
        | Command::CopySearchBack => {
            return None;
        }
        // The client keeps the history and the sidebar order these need,
        // and the program a key runs is in its keymap: see
        // `Workspaces::command` and [`run_request`].
        Command::LastPane
        | Command::LastTab
        | Command::LastWorkspace
        | Command::GoToWorkspace(_)
        | Command::Run(_) => return None,
    })
}

/// The request that runs a key's program in a new pane, for a client whose
/// focused pane is `focused`, of a daemon that speaks client protocol minor
/// `minor`.
pub fn run_request(run: &Run, focused: Option<&PaneInfo>, minor: u16) -> ToDaemon {
    let launch = Launch::Command(run.argv.clone());
    let place = match run.place {
        RunPlace::Float => Place::Floating,
        RunPlace::Right => Place::Split(Axis::Row),
        RunPlace::Down => Place::Split(Axis::Column),
        RunPlace::Tab => Place::NewTab,
    };
    match (run.dir, focused) {
        // Where the focused pane's shell is now; a daemon before minor 19
        // knows only where it started.
        (RunDir::Pane, Some(pane)) if minor >= 19 => ToDaemon::NewPaneBeside {
            pane: pane.pane,
            launch,
            cwd: None,
            place,
            history: true,
        },
        (RunDir::Pane, Some(pane)) => ToDaemon::NewPane {
            launch,
            cwd: pane.cwd.clone(),
            place,
            history: true,
        },
        // With no directory the daemon starts it in the workspace's.
        (RunDir::Workspace, _) | (RunDir::Pane, None) => ToDaemon::NewPane {
            launch,
            cwd: String::new(),
            place,
            history: true,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_daemon_before_minor_20_gets_no_copy_motion_added_since() {
        use twyx_core::keys::CopyMotion;
        let motion = |motion, minor| request(Command::CopyMove(motion), None, minor);
        assert_eq!(motion(CopyMotion::WordEnd, 19), None);
        assert_eq!(motion(CopyMotion::NextPrompt, 19), None);
        assert_eq!(
            motion(CopyMotion::WordEnd, COPY_MINOR),
            Some(ToDaemon::Copy(CopyAction::Move(CopyMotion::WordEnd)))
        );
        assert_eq!(
            motion(CopyMotion::PageUp, 1),
            Some(ToDaemon::Copy(CopyAction::Move(CopyMotion::PageUp)))
        );
        const { assert!(COPY_MINOR <= MINOR) };
    }

    #[test]
    fn a_daemon_before_minor_21_is_never_asked_to_move_a_tab_or_to_ask_before_closing() {
        for command in [Command::MoveTabLeft, Command::MoveTabRight] {
            assert_eq!(request(command, None, 20), None);
            assert_eq!(too_old(command, 20), Some(TOO_OLD_TO_MOVE));
            assert_eq!(too_old(command, TABS_MINOR), None);
        }
        assert_eq!(
            request(Command::MoveTabRight, None, TABS_MINOR),
            Some(ToDaemon::ShiftTab { forward: true })
        );
        assert_eq!(
            request(Command::MoveTabLeft, None, TABS_MINOR),
            Some(ToDaemon::ShiftTab { forward: false })
        );
        // An older daemon closes at once, as it always did.
        assert_eq!(
            request(Command::ClosePane, None, 20),
            Some(ToDaemon::ClosePane)
        );
        assert_eq!(
            request(Command::CloseTab, None, 20),
            Some(ToDaemon::CloseFocusedTab)
        );
        assert_eq!(
            request(Command::ClosePane, None, CLOSE_MINOR),
            Some(ToDaemon::Close {
                what: Closing::FocusedPane,
                ask: true
            })
        );
        assert_eq!(
            request(Command::CloseTab, None, CLOSE_MINOR),
            Some(ToDaemon::Close {
                what: Closing::FocusedTab,
                ask: true
            })
        );
        assert_eq!(too_old(Command::ClosePane, 20), None);
        const { assert!(TABS_MINOR <= MINOR && CLOSE_MINOR <= MINOR) };
    }

    fn shell_in(cwd: &str) -> PaneInfo {
        PaneInfo {
            pane: 7,
            cols: 80,
            rows: 24,
            state: PaneState::Running,
            launch: Launch::Shell,
            cwd: cwd.to_owned(),
            title: String::new(),
            name: String::new(),
            agent: None,
            resume: None,
        }
    }

    #[test]
    fn a_new_pane_goes_beside_the_focused_pane_where_the_daemon_knows_how() {
        let focused = shell_in("/src");
        assert_eq!(
            request(Command::SplitRight, Some(&focused), 19),
            Some(ToDaemon::NewPaneBeside {
                pane: 7,
                launch: Launch::Shell,
                cwd: None,
                place: Place::Split(Axis::Row),
                history: true,
            })
        );
        // A daemon before minor 19 knows only where the pane started.
        assert_eq!(
            request(Command::NewTab, Some(&focused), 18),
            Some(ToDaemon::NewPane {
                launch: Launch::Shell,
                cwd: "/src".to_owned(),
                place: Place::NewTab,
                history: true,
            })
        );
        // With no pane focused, the daemon picks the workspace's directory.
        assert_eq!(
            request(Command::NewFloating, None, 19),
            Some(ToDaemon::NewPane {
                launch: Launch::Shell,
                cwd: String::new(),
                place: Place::Floating,
                history: true,
            })
        );
    }

    #[test]
    fn a_keys_program_starts_beside_the_focused_pane_or_in_the_workspace() {
        let focused = shell_in("/src");
        let mut run = Run {
            argv: vec!["lazygit".to_owned()],
            place: RunPlace::Float,
            dir: RunDir::Pane,
        };
        let launch = Launch::Command(vec!["lazygit".to_owned()]);
        assert_eq!(
            run_request(&run, Some(&focused), 19),
            ToDaemon::NewPaneBeside {
                pane: 7,
                launch: launch.clone(),
                cwd: None,
                place: Place::Floating,
                history: true,
            }
        );
        run.place = RunPlace::Down;
        assert_eq!(
            run_request(&run, Some(&focused), 18),
            ToDaemon::NewPane {
                launch: launch.clone(),
                cwd: "/src".to_owned(),
                place: Place::Split(Axis::Column),
                history: true,
            }
        );
        run.place = RunPlace::Tab;
        run.dir = RunDir::Workspace;
        assert_eq!(
            run_request(&run, Some(&focused), MINOR),
            ToDaemon::NewPane {
                launch,
                cwd: String::new(),
                place: Place::NewTab,
                history: true,
            }
        );
        assert_eq!(request(Command::Run(0), Some(&focused), MINOR), None);
    }
}
