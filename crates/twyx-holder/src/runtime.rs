//! The holder process: one pane, from spawn until its exit is acknowledged.
//!
//! Threads: the reader pulls PTY output, the waiter collects the exit status,
//! the acceptor serves the daemon's socket, and this thread owns the engine.
//!
//! Output and commands travel apart. The reader hands output to a short
//! bounded queue, so a pane that writes faster than the engine parses waits
//! in `write`, as it would on a slow terminal. Commands, the exit status and
//! daemons that attach come on a queue of their own, and this thread serves
//! them before each share of output, so keys and kills reach a pane that
//! floods, and frames keep coming while it does.

use std::collections::BTreeMap;
use std::io::{BufReader, BufWriter, Read};
use std::net::Shutdown;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender, TryRecvError};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use portable_pty::{Child, ChildKiller};

use twyx_core::agent::AgentKind;
use twyx_core::pane::PaneId;
use twyx_core::tuning;
use twyx_protocol::holder::{
    AgentRules, ClientAct, CopyAction, ExitState, FromHolder, Hello, MAJOR, MINOR, ProgramStatus,
    PromptMark, ScreenMatch, Signal, ToHolder, Welcome,
};
use twyx_protocol::input::{InputEvent, KeyKind};
use twyx_protocol::wire;

use crate::encode;
use crate::engine::{Engine, EngineSignal, Sight, View};
use crate::frame::FrameBuilder;
use crate::history::History;
use crate::program::{self, Records};
use crate::pty::{Master, Pty, Spawn};
use crate::queue::{InputQueue, QueueWriter};
use crate::signals::{PaneSignal, Scanner};

#[derive(Debug, Clone)]
pub struct Config {
    pub socket: PathBuf,
    pub pane: PaneId,
    pub build: String,
    pub spawn: Spawn,
    pub scrollback_lines: u32,
    /// The most scrollback in bytes, when the lines would take more than
    /// what all panes together may keep.
    pub scrollback_bytes: Option<usize>,
    pub exit_grace: Duration,
    /// Where the pane's history goes; `None` writes none.
    pub history: Option<PathBuf>,
}

/// What wakes the engine thread.
enum Event {
    /// Output waits in the output queue.
    Output,
    Exit(ExitState),
    Attach(Hello, Outbox),
    Command(ToHolder, Outbox),
    /// A daemon's link closed.
    Detached(Outbox),
}

/// What the reader hands the engine thread, in the order the PTY gave it.
enum Chunk {
    Output(Vec<u8>),
    /// The pty has no more output.
    Closed,
}

/// Wakes the engine thread for output, once until it looks at the queue.
#[derive(Clone)]
struct Waker {
    events: Sender<Event>,
    pending: Arc<AtomicBool>,
}

impl Waker {
    fn wake(&self) {
        if !self.pending.swap(true, Ordering::AcqRel) {
            let _ = self.events.send(Event::Output);
        }
    }
}

/// A frame count that marks a link whose writer stopped.
const LINK_CLOSED: usize = usize::MAX / 2;

/// The holder's end of one daemon's link: messages for its writer thread,
/// and how many frames the writer has not written yet.
#[derive(Clone)]
struct Outbox {
    sender: Sender<FromHolder>,
    frames: Arc<AtomicUsize>,
}

impl Outbox {
    fn new(sender: Sender<FromHolder>) -> Self {
        Self {
            sender,
            frames: Arc::default(),
        }
    }

    /// Whether the writer has room for another frame; `None` once it
    /// stopped.
    fn frame_room(&self) -> Option<bool> {
        let frames = self.frames.load(Ordering::Acquire);
        (frames < LINK_CLOSED).then_some(frames < tuning::FRAMES_IN_FLIGHT)
    }
}

pub fn run(
    config: Config,
    make_engine: impl FnOnce(Box<dyn std::io::Write + Send>) -> Result<Engine>,
) -> Result<()> {
    let listener = listen(&config.socket)?;
    let (events, inbound) = mpsc::channel::<Event>();
    let (chunks, output) = mpsc::sync_channel::<Chunk>(tuning::OUTPUT_QUEUE_CHUNKS);
    let waker = Waker {
        events: events.clone(),
        pending: Arc::default(),
    };
    let woken = Arc::clone(&waker.pending);

    let pty = Pty::spawn(&config.spawn)?;
    let (master, child) = pty.split();
    let killer = crate::pty::killer(child.as_ref());
    // The child leads its own session, so its pid is its process group.
    let group = child.process_id();

    let input = InputQueue::start(master.writer()?)?;
    let mut engine = make_engine(Box::new(QueueWriter::new(input.clone())))?;
    if let Some(bytes) = config.scrollback_bytes {
        engine.limit(bytes);
    }

    spawn_reader(master.reader()?, chunks, waker)?;
    spawn_waiter(child, events.clone())?;
    spawn_acceptor(listener, events)?;

    let history = match &config.history {
        Some(dir) => Some(History::start(dir.clone())?),
        None => None,
    };

    Core {
        config: &config,
        engine,
        history,
        master: &master,
        input: &input,
        killer,
        group,
        builder: FrameBuilder::new(config.spawn.cols, config.spawn.rows),
        scanner: Scanner::default(),
        watch: Watch::new(),
        output,
        woken,
        out: None,
        separate: false,
        programs: false,
        own: BTreeMap::new(),
        dirty: true,
        last_frame: Instant::now(),
        held: None,
        sync: SyncSplitter::default(),
        exited: None,
        ending: None,
        closed: false,
        deadline: None,
    }
    .run(&inbound)
}

struct Core<'a> {
    config: &'a Config,
    engine: Engine,
    history: Option<History>,
    master: &'a Master,
    input: &'a InputQueue,
    killer: Box<dyn ChildKiller + Send + Sync>,
    group: Option<u32>,
    builder: FrameBuilder,
    scanner: Scanner,
    watch: Watch,
    output: Receiver<Chunk>,
    /// Cleared before the output queue is read, so the reader wakes this
    /// thread again for output that comes after.
    woken: Arc<AtomicBool>,
    /// The daemon that attached last.
    out: Option<Outbox>,
    /// The daemon keeps a view for each client. For one before minor 9 the
    /// engine's viewport, selection and copy mode are every client's.
    separate: bool,
    /// The daemon reads what the pane's program says of itself, since
    /// minor 10.
    programs: bool,
    /// The clients that see something else than the live screen.
    own: BTreeMap<u64, Own>,
    /// The screen changed since the last frame.
    dirty: bool,
    /// When a frame was last sent, or last held back for a daemon that is
    /// behind.
    last_frame: Instant,
    /// When the pane's hold on its screen began, as this thread first saw it.
    held: Option<Instant>,
    /// Finds each end of a hold in the output, also one split across reads.
    sync: SyncSplitter,
    exited: Option<ExitState>,
    /// The child's exit, held until the pty has given its last output.
    ending: Option<(ExitState, Instant)>,
    closed: bool,
    /// When a finished pane stops waiting for the daemon's acknowledgement.
    deadline: Option<Instant>,
}

/// One client's own view of the pane, and what it was last sent.
struct Own {
    sight: Sight,
    builder: FrameBuilder,
    /// The view may have changed since its last frame.
    dirty: bool,
    /// The earliest its next frame goes.
    next_frame: Instant,
}

impl Own {
    /// When its next frame is due, if it has one to send. A view that
    /// follows the live screen is sent with it.
    fn due(&self) -> Option<Instant> {
        (self.dirty && !self.sight.follows()).then_some(self.next_frame)
    }
}

/// What the holder watches for the daemon's agent state: the foreground
/// process, and the visible screen against the agent kind's rules.
struct Watch {
    foreground: Option<(u32, String)>,
    /// The foreground process is a shell at its prompt.
    at_prompt: bool,
    /// What the pane's program says of itself, and when it last did.
    programs: Records,
    reported: Instant,
    /// The status last sent, and whether a daemon took it.
    program: Option<ProgramStatus>,
    program_told: bool,
    polled: Instant,
    agent: Option<AgentKind>,
    /// The match last reported.
    screen: Option<ScreenMatch>,
    /// The screen changed since it was last read.
    changed: bool,
    output: Instant,
    read: Instant,
}

impl Watch {
    fn new() -> Self {
        let long_ago = Instant::now()
            .checked_sub(tuning::FOREGROUND_POLL)
            .unwrap_or_else(Instant::now);
        Self {
            foreground: None,
            at_prompt: false,
            programs: Records::default(),
            reported: long_ago,
            program: None,
            program_told: true,
            polled: long_ago,
            agent: None,
            screen: None,
            changed: false,
            output: Instant::now(),
            read: Instant::now(),
        }
    }

    /// When the screen is next read: once output pauses, or at the latest
    /// a while after the last read while it keeps changing.
    fn next_read(&self) -> Option<Instant> {
        (self.agent.is_some() && self.changed)
            .then(|| (self.output + tuning::SCREEN_SETTLE).min(self.read + tuning::SCREEN_READ_MAX))
    }
}

/// The end of synchronized output.
const SYNC_END: &[u8] = b"\x1b[?2026l";

impl Core<'_> {
    fn run(mut self, inbound: &Receiver<Event>) -> Result<()> {
        // Output was left in the queue when the last share ran out.
        let mut more = false;
        loop {
            // A pane that ended writes no more history; its log has it all.
            if self.exited.is_none() {
                self.checkpoint();
            }

            // Commands first: every one that waits is served before more
            // output is parsed.
            let wait = if more {
                Duration::ZERO
            } else {
                self.until_next(Instant::now())
            };
            match inbound.recv_timeout(wait) {
                Ok(event) => {
                    if let Some(result) = self.event(event) {
                        return result;
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
            while let Ok(event) = inbound.try_recv() {
                if let Some(result) = self.event(event) {
                    return result;
                }
            }

            more = self.parse_output();

            // Output still in the pty when the child exits belongs to its
            // final screen.
            if self
                .ending
                .as_ref()
                .is_some_and(|(_, drain)| self.closed || Instant::now() >= *drain)
                && let Some((state, _)) = self.ending.take()
            {
                // The final screen is the live one: nothing scrolls an
                // ended pane's viewport back, or closes its copy mode.
                if self.engine.in_copy_mode() || self.engine.scrolled() {
                    self.engine.release();
                }
                for own in self.own.values_mut() {
                    own.sight = Sight::default();
                }
                // The final screen goes before the exit, also when frames
                // still wait: the acknowledgement may end this holder.
                self.send_frame();
                self.dirty = false;
                self.send(FromHolder::Exited(state.clone()));
                self.exited = Some(state);
                self.deadline = Some(Instant::now() + self.config.exit_grace);
            }

            if self.exited.is_none() {
                self.poll_foreground();
                self.read_screen();
            }

            self.publish_due(Instant::now());

            if self
                .deadline
                .is_some_and(|deadline| Instant::now() >= deadline)
            {
                return Ok(());
            }
        }

        Ok(())
    }

    fn event(&mut self, event: Event) -> Option<Result<()>> {
        match event {
            Event::Output => {}
            Event::Exit(state) => {
                if self.exited.is_none() && self.ending.is_none() {
                    self.ending = Some((state, Instant::now() + tuning::EXIT_DRAIN));
                }
            }
            Event::Attach(hello, out) => return self.attach(&hello, out).err().map(Err),
            Event::Command(command, sender) => {
                if self.out.is_none() {
                    self.out = Some(sender);
                }
                return self.command(command);
            }
            Event::Detached(out) => self.detached(&out),
        }
        None
    }

    /// The daemon went away, and with it every client that could see the
    /// pane: copy mode closes and the viewport goes back to the live screen,
    /// so no client that attaches later finds the pane stuck in either.
    fn detached(&mut self, gone: &Outbox) {
        if self
            .out
            .as_ref()
            .is_some_and(|out| !Arc::ptr_eq(&out.frames, &gone.frames))
        {
            return;
        }
        self.own.clear();
        if self.engine.in_copy_mode() || self.engine.scrolled() {
            self.engine.release();
            self.dirty = true;
            self.watch.changed = true;
        }
    }

    fn attach(&mut self, hello: &Hello, out: Outbox) -> Result<()> {
        if hello.major != MAJOR {
            let _ = out.sender.send(FromHolder::Unsupported {
                major: MAJOR,
                minor: MINOR,
            });
            return Ok(());
        }
        self.own.clear();
        self.separate = hello.minor >= 9;
        self.programs = hello.minor >= 10;
        if self.separate {
            self.engine.release();
            self.engine.mouse_clear();
        }
        self.builder.reset_consumer();
        let view = self.engine.view();
        let snapshot = self.builder.snapshot(&view);
        let welcome = Welcome {
            major: MAJOR,
            minor: MINOR,
            pane: self.config.pane.raw(),
            build: self.config.build.clone(),
            snapshot: wire::encode_body(&snapshot)?,
        };
        let _ = out.sender.send(FromHolder::Welcome(welcome));
        self.out = Some(out);
        self.send(FromHolder::Budget {
            bytes: self
                .config
                .scrollback_bytes
                .unwrap_or_else(|| crate::session::budget(self.config.scrollback_lines))
                as u64,
        });
        // A pane that ended before the daemon attached still owes it the
        // exit status.
        if let Some(state) = self.exited.clone() {
            self.send(FromHolder::Exited(state));
        }
        self.resend_watch();
        self.dirty = true;
        self.last_frame = Instant::now()
            .checked_sub(tuning::FRAME_INTERVAL)
            .unwrap_or_else(Instant::now);
        Ok(())
    }

    /// Parses the output that waits, up to one share. Returns whether more
    /// may be waiting.
    fn parse_output(&mut self) -> bool {
        self.woken.store(false, Ordering::Release);
        let started = Instant::now();
        let mut parsed = 0;
        while parsed < tuning::OUTPUT_BUDGET_BYTES && started.elapsed() < tuning::OUTPUT_BUDGET_TIME
        {
            match self.output.try_recv() {
                Ok(Chunk::Output(bytes)) => {
                    parsed += bytes.len();
                    // The output of a pane that ended is not its screen.
                    if self.exited.is_none() {
                        self.parse(&bytes);
                    }
                }
                Ok(Chunk::Closed) | Err(TryRecvError::Disconnected) => {
                    self.closed = true;
                    return false;
                }
                Err(TryRecvError::Empty) => return false,
            }
        }
        true
    }

    /// Feeds output to the engine a piece at a time, each ending where the
    /// pane ended a hold on its screen, so a finished frame can go out
    /// between two held redraws in one read. History takes the read whole,
    /// as one record.
    fn parse(&mut self, bytes: &[u8]) {
        if let Some(history) = &mut self.history {
            history.output(bytes);
        }
        let mut rest = bytes;
        while !rest.is_empty() {
            let end = self.sync.next_end(rest);
            let (piece, after) = rest.split_at(end);
            rest = after;
            self.output(piece);
            self.touch();
            self.publish_due(Instant::now());
        }
    }

    /// Publishes a frame when one is due: a frame interval after the last,
    /// or at once when the pane ends a hold. No frame goes out while the pane
    /// holds its screen (synchronized output), for at most `SYNC_HOLD_MAX`;
    /// copy mode and a viewport scrolled into history show what is there.
    fn publish_due(&mut self, now: Instant) {
        self.publish_own(now);
        let mut at_once = false;
        if self.engine.holding() && !self.engine.in_copy_mode() && !self.engine.scrolled() {
            let since = *self.held.get_or_insert(now);
            if now.saturating_duration_since(since) < tuning::SYNC_HOLD_MAX {
                return;
            }
            // A pane that never ends its hold is shown anyway.
            self.engine.end_hold();
            self.held = None;
            at_once = true;
        } else if self.held.take().is_some() {
            at_once = true;
        }
        if !self.dirty
            || (!at_once && now.saturating_duration_since(self.last_frame) < tuning::FRAME_INTERVAL)
        {
            return;
        }
        self.last_frame = now;
        if self.publish_frame() {
            self.dirty = false;
        }
    }

    /// How long this thread may sleep: until the next frame, hold limit,
    /// foreground poll, screen read, checkpoint or exit step is due. Output
    /// and commands wake it sooner.
    fn until_next(&self, now: Instant) -> Duration {
        let mut next = now + tuning::HOLDER_IDLE_WAKE;
        let mut due = |when: Instant| next = next.min(when);
        if self.dirty {
            match self.held {
                Some(since) => due(since + tuning::SYNC_HOLD_MAX),
                None => due(self.last_frame + tuning::FRAME_INTERVAL),
            }
        }
        for when in self.own.values().filter_map(Own::due) {
            due(when);
        }
        if self.exited.is_none() {
            due(self.watch.polled + tuning::FOREGROUND_POLL);
            if self.screen_readable()
                && let Some(when) = self.watch.next_read()
            {
                due(when);
            }
            if let Some(when) = self.history.as_ref().and_then(History::next_due) {
                due(when);
            }
        }
        if let Some((_, drain)) = &self.ending {
            due(*drain);
        }
        if let Some(deadline) = self.deadline {
            due(deadline);
        }
        next.saturating_duration_since(now)
    }

    /// Writes a checkpoint when one is due. Encoding happens here, on the
    /// engine's thread; the disk is the writer's.
    fn checkpoint(&mut self) {
        let Some(history) = &mut self.history else {
            return;
        };
        if !history.due() {
            return;
        }
        match self.engine.encode_snapshot() {
            Some(snapshot) => history.checkpoint(snapshot),
            None => history.postpone(),
        }
    }

    /// A daemon that attaches learns what an earlier one was told.
    fn resend_watch(&mut self) {
        if let Some((pid, name)) = self.watch.foreground.clone() {
            self.send(FromHolder::Signal(Signal::Foreground { pid, name }));
        }
        if self.watch.screen.is_some() {
            self.send(FromHolder::Signal(Signal::Screen(
                self.watch.screen.clone(),
            )));
        }
        if self.watch.program.is_some() || !self.watch.program_told {
            self.send_program();
        }
    }

    /// Tells the daemon what the pane's program says of itself.
    fn send_program(&mut self) {
        if !self.programs || self.out.is_none() {
            return;
        }
        let told = std::mem::replace(&mut self.watch.program_told, true);
        self.send(FromHolder::Signal(Signal::Program {
            status: self.watch.program.clone(),
            told,
        }));
    }

    /// The records changed: the daemon hears it when that changes what the
    /// pane says as a whole.
    fn program_changed(&mut self) {
        let status = self.watch.programs.status();
        if status == self.watch.program.as_ref() {
            return;
        }
        self.watch.program = status.cloned();
        self.watch.program_told = false;
        self.send_program();
    }

    fn program(&mut self, report: program::Report) {
        match report {
            program::Report::Query => {
                self.input.send(program::REPLY.to_vec());
                return;
            }
            program::Report::Set { id, status } => {
                self.watch.programs.set(id, status);
                self.watch.reported = Instant::now();
            }
            program::Report::Clear { id } => self.watch.programs.clear(&id),
        }
        if self.watch.programs.status() == self.watch.program.as_ref() {
            return;
        }
        // The daemon hears which program runs before what it says.
        if self.watch.polled.elapsed() >= tuning::REPORT_LOOK_GAP {
            self.look_at_foreground();
        }
        self.program_changed();
    }

    /// The program that reported ended, or the shell shows its prompt.
    fn program_ended(&mut self) {
        self.watch.programs.process_ended();
        self.program_changed();
    }

    fn poll_foreground(&mut self) {
        if self.watch.polled.elapsed() < tuning::FOREGROUND_POLL {
            return;
        }
        let before = self.watch.foreground.as_ref().map(|(pid, _)| *pid);
        self.look_at_foreground();
        if !self.watch.programs.runs() {
            return;
        }
        let Some((now, name)) = &self.watch.foreground else {
            return;
        };
        // A shell that runs a program gives it the foreground, so a shell
        // in the foreground a while after the report waits for a command.
        // A pane's own command that is not a shell twyx knows has the
        // foreground again once what it ran ended.
        let shell_waits =
            self.watch.at_prompt && self.watch.reported.elapsed() >= tuning::FOREGROUND_POLL;
        let returned = before != Some(*now)
            && Some(*now) == self.group
            && !self
                .watch
                .agent
                .as_ref()
                .is_some_and(|agent| agent.processes.contains(name));
        if shell_waits || returned {
            self.program_ended();
        }
    }

    fn look_at_foreground(&mut self) {
        let wrote = self.watch.output > self.watch.polled;
        self.watch.polled = Instant::now();
        let Some(pid) = self.master.foreground() else {
            return;
        };
        let seen = self
            .watch
            .foreground
            .as_ref()
            .filter(|(seen, _)| *seen == pid);
        // `exec` keeps the pid and changes the program; the new program
        // draws, so the name is read again only after output.
        if seen.is_some() && !wrote {
            return;
        }
        let Some((name, at_prompt)) = crate::process::look(pid) else {
            return;
        };
        self.watch.at_prompt = at_prompt;
        if seen.is_some_and(|(_, known)| *known == name) {
            return;
        }
        self.watch.foreground = Some((pid, name.clone()));
        self.send(FromHolder::Signal(Signal::Foreground { pid, name }));
    }

    /// Whether the screen is worth reading for the agent's rules: not in
    /// copy mode, and not halfway through a redraw the pane holds.
    fn screen_readable(&self) -> bool {
        !self.engine.in_copy_mode() && !self.engine.holding()
    }

    /// Reads the screen once output pauses, or at least every so often while
    /// it keeps changing.
    fn read_screen(&mut self) {
        if !self
            .watch
            .next_read()
            .is_some_and(|when| Instant::now() >= when)
            || !self.screen_readable()
        {
            return;
        }
        let Some(agent) = &self.watch.agent else {
            return;
        };
        let rows = screen_rows(&mut self.engine);
        let found = agent.read_screen(&rows).map(|rule| ScreenMatch {
            state: rule.state,
            rule: rule.name.clone(),
        });
        self.watch.changed = false;
        self.watch.read = Instant::now();
        if found != self.watch.screen {
            self.watch.screen = found.clone();
            self.send(FromHolder::Signal(Signal::Screen(found)));
        }
    }

    fn agent(&mut self, rules: Option<AgentRules>) {
        self.watch.agent = rules.and_then(|rules| {
            AgentKind::from_source(&rules.kind, &rules.rules)
                .inspect_err(|error| eprintln!("twyx holder: agent rules: {error}"))
                .ok()
        });
        self.watch.changed = true;
        if self.watch.agent.is_none() && self.watch.screen.take().is_some() {
            self.send(FromHolder::Signal(Signal::Screen(None)));
        }
    }

    fn output(&mut self, bytes: &[u8]) {
        self.watch.changed = true;
        self.watch.output = Instant::now();
        for signal in self.scanner.scan(bytes) {
            let signal = match signal {
                PaneSignal::Notification { title, body } => Signal::Notification {
                    title: trim_to(&title, tuning::NOTIFICATION_CHARS),
                    body: trim_to(&body, tuning::NOTIFICATION_CHARS),
                },
                PaneSignal::PromptMark(mark) => {
                    if mark == PromptMark::PromptStart {
                        self.program_ended();
                    }
                    Signal::PromptMark(mark)
                }
                PaneSignal::Program(report) => {
                    self.program(report);
                    continue;
                }
                PaneSignal::Reset => {
                    self.watch.programs.clear("");
                    self.program_changed();
                    continue;
                }
                PaneSignal::WorkingDirectory(directory) => Signal::WorkingDirectory(directory),
                PaneSignal::Link(target) => Signal::Link(target),
            };
            self.send(FromHolder::Signal(signal));
        }

        for signal in self.engine.advance(bytes) {
            let signal = match signal {
                EngineSignal::Title(title) => Signal::Title(trim(&title)),
                EngineSignal::Bell => Signal::Bell,
                EngineSignal::ClipboardWrite(text) => {
                    Signal::ClipboardWrite(trim_to(&text, tuning::CLIPBOARD_CHARS))
                }
            };
            self.send(FromHolder::Signal(signal));
        }
    }

    fn command(&mut self, command: ToHolder) -> Option<Result<()>> {
        match command {
            ToHolder::Hello(hello) => {
                if hello.major != MAJOR {
                    self.send(FromHolder::Unsupported {
                        major: MAJOR,
                        minor: MINOR,
                    });
                }
            }
            ToHolder::Input(event) => self.input(&event, true),
            ToHolder::Scripted(event) => self.input(&event, false),
            ToHolder::Resize { cols, rows } => {
                self.engine.resize(cols, rows);
                if let Err(error) = self.master.resize(cols, rows) {
                    return Some(Err(error));
                }
                self.touch();
                self.watch.changed = true;
            }
            ToHolder::Snapshot => {
                if let Err(error) = self.snapshot() {
                    return Some(Err(error));
                }
            }
            ToHolder::AckExit => {
                if self.exited.is_some() {
                    return Some(Ok(()));
                }
            }
            ToHolder::Kill => {
                let _ = self.killer.kill();
            }
            ToHolder::KillGroup => match self
                .group
                .and_then(|pid| rustix::process::Pid::from_raw(i32::try_from(pid).ok()?))
            {
                Some(group) => {
                    let _ =
                        rustix::process::kill_process_group(group, rustix::process::Signal::KILL);
                }
                None => {
                    let _ = self.killer.kill();
                }
            },
            ToHolder::Tail { lines } => {
                let rows = screen_rows(&mut self.engine);
                let mut rows: Vec<&str> = rows
                    .iter()
                    .map(|row| row.trim_end())
                    .rev()
                    .skip_while(|row| row.is_empty())
                    .take(usize::from(lines))
                    .collect();
                rows.reverse();
                self.send(FromHolder::Tail(rows.join("\n")));
            }
            ToHolder::Ping => self.send(FromHolder::Pong),
            ToHolder::Colours(colours) => {
                let rgb = |[r, g, b]: [u8; 3]| twyx_core::theme::Rgb { r, g, b };
                self.engine
                    .set_colours(rgb(colours.paper), rgb(colours.ink));
            }
            ToHolder::Copy(action) => {
                if let Some(text) = self.copy(action) {
                    self.send(FromHolder::Copied(text));
                }
            }
            ToHolder::Scroll { lines } => self.scroll(lines),
            ToHolder::Select { client, action } => {
                let text = self.as_client(client, |core| {
                    core.dirty = true;
                    core.engine.mouse_select(action)
                });
                if let Some(text) = text {
                    self.send(FromHolder::Selected { client, text });
                }
            }
            ToHolder::LineAt { client, col, row } => {
                let (text, at) = self
                    .as_client(client, |core| core.engine.line_at(col, row))
                    .unwrap_or_default();
                self.send(FromHolder::LineAt { client, text, at });
            }
            ToHolder::From { client, act } => {
                if let Err(error) = self.client_act(client, act) {
                    return Some(Err(error));
                }
            }
            ToHolder::Read { id, lines, ansi } => {
                let (text, truncated) = self.engine.read(lines, ansi);
                self.send(FromHolder::Read {
                    id,
                    text,
                    truncated,
                });
            }
            ToHolder::Agent(rules) => self.agent(rules),
            ToHolder::Inject { id, text } => {
                let result = match self.exited {
                    Some(_) => Err("the pane ended".to_owned()),
                    None => self.inject(&text),
                };
                self.send(FromHolder::Injected { id, result });
            }
        }
        None
    }

    fn client_act(&mut self, client: u64, act: ClientAct) -> Result<()> {
        match act {
            // A client at the live screen has nothing to go back from.
            ClientAct::Input(event) if !self.own.contains_key(&client) => {
                self.input(&event, true);
            }
            ClientAct::Input(event) => self.as_client(client, |core| core.input(&event, true)),
            ClientAct::Scroll { lines } => self.as_client(client, |core| core.scroll(lines)),
            ClientAct::Copy(action) => {
                if let Some(text) = self.as_client(client, |core| core.copy(action)) {
                    self.send(FromHolder::OwnCopied { client, text });
                }
            }
            ClientAct::Snapshot => match self.own.remove(&client) {
                Some(mut own) => {
                    let view = self.sight_view(&mut own.sight);
                    own.builder.reset_consumer();
                    let snapshot = own.builder.snapshot(&view);
                    self.own.insert(client, own);
                    self.send(FromHolder::OwnSnapshot {
                        client,
                        seq: snapshot.seq,
                        body: wire::encode_body(&snapshot)?,
                    });
                }
                None => self.snapshot()?,
            },
            ClientAct::Leave => {
                self.own.remove(&client);
            }
        }
        Ok(())
    }

    /// Does something in one client's view: its viewport, selection and copy
    /// mode are the engine's meanwhile. A client gets a view of its own here
    /// once it sees something else than the live screen.
    fn as_client<T>(&mut self, client: u64, act: impl FnOnce(&mut Self) -> T) -> T {
        if !self.separate {
            return act(self);
        }
        let known = self.own.remove(&client);
        let new = known.is_none();
        let mut own = known.unwrap_or_else(|| Own {
            sight: Sight::default(),
            builder: FrameBuilder::new(self.config.spawn.cols, self.config.spawn.rows),
            dirty: false,
            next_frame: Instant::now(),
        });
        let dirty = std::mem::take(&mut self.dirty);
        self.engine.swap(&mut own.sight);
        let result = act(self);
        self.engine.swap(&mut own.sight);
        own.dirty |= self.dirty;
        self.dirty = dirty;
        if new && own.sight.plain() {
            return result;
        }
        if new {
            self.send(FromHolder::Own { client, own: true });
        }
        // It goes with the live screen's next frame.
        self.dirty |= own.dirty && own.sight.follows();
        self.own.insert(client, own);
        result
    }

    /// Carries out a copy mode action, which takes the engine's selection.
    fn copy(&mut self, action: CopyAction) -> Option<String> {
        self.engine.mouse_clear();
        self.dirty = true;
        self.watch.changed = true;
        self.engine.copy(action)
    }

    fn scroll(&mut self, lines: i32) {
        self.dirty |= self.engine.scroll(lines);
    }

    /// The pane's own screen changed, and maybe every view of it.
    fn touch(&mut self) {
        self.dirty = true;
        for own in self.own.values_mut() {
            own.dirty = true;
        }
    }

    /// Writes an input event to the pane. What the user types or pastes
    /// goes to the live screen, so a viewport scrolled into history comes
    /// back to it; focus reports, key releases, the mouse and input a
    /// script sends do not move it.
    fn input(&mut self, event: &InputEvent, user: bool) {
        if self.exited.is_some() {
            return;
        }
        let typed = match event {
            InputEvent::Key(key) => key.kind != KeyKind::Release,
            InputEvent::Paste(_) => true,
            InputEvent::Mouse(_) | InputEvent::Focus(_) => false,
        };
        if user && typed && self.engine.snap() {
            self.dirty = true;
        }
        // What the user types or pastes ends the mouse selection, which
        // has been copied already.
        if user && typed && self.engine.mouse_clear() {
            self.dirty = true;
        }
        let mut bytes = Vec::new();
        encode::encode(event, &self.engine.modes(), &mut bytes);
        self.input.send(bytes);
    }

    /// Invariant 5, for the holder's part: bracketed paste on, no approval
    /// rule on the screen, one paste, no line break at its end.
    fn inject(&mut self, text: &str) -> Result<(), String> {
        if !self.engine.modes().bracketed_paste {
            return Err("the pane has bracketed paste off".to_owned());
        }
        if let Some(agent) = &self.watch.agent {
            let rows = screen_rows(&mut self.engine);
            if let Some(rule) = agent
                .read_screen(&rows)
                .filter(|rule| rule.state == twyx_core::agent::AgentState::AwaitingApproval)
            {
                return Err(format!("the agent shows {}", rule.name));
            }
        }
        let text = twyx_core::agent::paste_body(text);
        let mut bytes = b"\x1b[200~".to_vec();
        bytes.extend_from_slice(text.as_bytes());
        bytes.extend_from_slice(b"\x1b[201~");
        self.input.send(bytes);
        Ok(())
    }

    /// Sends the live screen whole.
    fn snapshot(&mut self) -> Result<()> {
        self.builder.reset_consumer();
        let view = self.engine.view();
        let snapshot = self.builder.snapshot(&view);
        let body = wire::encode_body(&snapshot)?;
        self.send(FromHolder::Snapshot {
            seq: snapshot.seq,
            body,
        });
        Ok(())
    }

    /// Sends the views that are due and do not follow the live screen: text
    /// in the history, which a pane that holds its screen does not change.
    fn publish_own(&mut self, now: Instant) {
        let due: Vec<u64> = self
            .own
            .iter()
            .filter(|(_, own)| own.due().is_some_and(|when| when <= now))
            .map(|(client, _)| *client)
            .collect();
        for client in due {
            let Some(mut own) = self.own.remove(&client) else {
                continue;
            };
            own.next_frame = now + tuning::FRAME_INTERVAL;
            if self.out.as_ref().and_then(Outbox::frame_room) == Some(true) {
                let view = self.sight_view(&mut own.sight);
                self.send_own(client, &mut own, &view);
                // Its place in the history may be gone.
                self.dirty |= own.sight.follows();
            }
            self.own.insert(client, own);
        }
    }

    /// Sends the views that follow the live screen, after its frame. One
    /// with nothing selected any more is the live screen, and its client
    /// takes the pane's own frames from here on.
    fn publish_following(&mut self, live: &View) {
        let following: Vec<u64> = self
            .own
            .iter()
            .filter(|(_, own)| own.sight.follows())
            .map(|(client, _)| *client)
            .collect();
        for client in following {
            let Some(mut own) = self.own.remove(&client) else {
                continue;
            };
            if !own.sight.plain() {
                let view = self.sight_view(&mut own.sight);
                if !own.sight.plain() {
                    self.send_own(client, &mut own, &view);
                    self.own.insert(client, own);
                    continue;
                }
            }
            self.send_own(client, &mut own, live);
            self.send(FromHolder::Own { client, own: false });
            // It missed the links the pane's frames named meanwhile.
            self.builder.forget_links();
        }
    }

    fn sight_view(&mut self, sight: &mut Sight) -> View {
        self.engine.swap(sight);
        let view = self.engine.view();
        self.engine.swap(sight);
        view
    }

    fn send_own(&mut self, client: u64, own: &mut Own, view: &View) {
        own.dirty = false;
        let frame = own.builder.frame(view);
        let Ok(body) = wire::encode_body(&frame) else {
            return;
        };
        if let Some(out) = &self.out {
            out.frames.fetch_add(1, Ordering::AcqRel);
        }
        self.send(FromHolder::OwnFrame {
            client,
            seq: frame.seq,
            body,
        });
    }

    /// Sends a frame with every change since the last one. Returns false
    /// when the daemon has not read the frames before it; the change then
    /// goes in a later frame.
    fn publish_frame(&mut self) -> bool {
        let Some(out) = &self.out else {
            // A daemon that attaches gets a snapshot.
            return true;
        };
        match out.frame_room() {
            Some(true) => {}
            Some(false) => return false,
            None => {
                self.out = None;
                return true;
            }
        }
        self.send_frame();
        true
    }

    fn send_frame(&mut self) {
        let view = self.engine.view();
        let frame = self.builder.frame(&view);
        let Ok(body) = wire::encode_body(&frame) else {
            return;
        };
        if let Some(out) = &self.out {
            out.frames.fetch_add(1, Ordering::AcqRel);
        }
        self.send(FromHolder::Frame {
            seq: frame.seq,
            body,
        });
        self.publish_following(&view);
    }

    /// Sends a message to the daemon, and forgets a daemon that is gone.
    fn send(&mut self, message: FromHolder) {
        if let Some(out) = &self.out
            && out.sender.send(message).is_err()
        {
            self.out = None;
        }
    }
}

/// A build stamp, so a client can tell a stale holder from a fresh one.
pub fn build_id() -> String {
    twyx_protocol::BUILD_ID.to_owned()
}

/// Finds where output is split: just after each end of synchronized
/// output, also one that a read cut in two.
#[derive(Debug, Default)]
struct SyncSplitter {
    /// How much of `SYNC_END` the output seen so far ends with.
    matched: usize,
}

impl SyncSplitter {
    /// The length of the next piece of `bytes`: up to and including the
    /// next end of synchronized output, or all of it when none ends there.
    fn next_end(&mut self, bytes: &[u8]) -> usize {
        let rest = &SYNC_END[self.matched..];
        if self.matched > 0 {
            if bytes.starts_with(rest) {
                self.matched = 0;
                return rest.len();
            }
            if rest.starts_with(bytes) {
                self.matched += bytes.len();
                return bytes.len();
            }
        }
        if let Some(at) = find(bytes, SYNC_END) {
            self.matched = 0;
            return at + SYNC_END.len();
        }
        self.matched = (1..SYNC_END.len())
            .rev()
            .find(|len| bytes.ends_with(&SYNC_END[..*len]))
            .unwrap_or(0);
        bytes.len()
    }
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    let first = *needle.first()?;
    let mut from = 0;
    while let Some(at) = haystack.get(from..)?.iter().position(|byte| *byte == first) {
        let at = from + at;
        if haystack[at..].starts_with(needle) {
            return Some(at);
        }
        from = at + 1;
    }
    None
}

fn trim(text: &str) -> String {
    trim_to(text, tuning::TITLE_CHARS)
}

fn trim_to(text: &str, limit: usize) -> String {
    text.chars().take(limit).collect()
}

fn listen(path: &Path) -> Result<UnixListener> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).with_context(|| format!("create {}", parent.display()))?;
    }
    match std::fs::remove_file(path) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(error)
                .with_context(|| format!("remove the stale socket {}", path.display()));
        }
    }
    UnixListener::bind(path).with_context(|| format!("bind {}", path.display()))
}

/// The live screen's rows as text, wherever the viewport is.
fn screen_rows(engine: &mut Engine) -> Vec<String> {
    engine
        .live_view()
        .rows
        .iter()
        .map(|row| row.cells.iter().map(|cell| cell.text.as_str()).collect())
        .collect()
}

fn spawn_reader(
    mut reader: Box<dyn Read + Send>,
    chunks: SyncSender<Chunk>,
    waker: Waker,
) -> Result<()> {
    thread::Builder::new()
        .name("twyx-pty-reader".to_owned())
        .spawn(move || {
            let mut buffer = vec![0_u8; tuning::OUTPUT_CHUNK_BYTES];
            loop {
                match reader.read(&mut buffer) {
                    Ok(0) => break,
                    Ok(count) => {
                        // A full queue waits here, and the pane waits in
                        // `write` until the engine catches up.
                        if chunks
                            .send(Chunk::Output(buffer[..count].to_vec()))
                            .is_err()
                        {
                            break;
                        }
                        waker.wake();
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                    // EIO once the child's side of the pty is gone.
                    Err(_) => break,
                }
            }
            let _ = chunks.send(Chunk::Closed);
            waker.wake();
        })
        .context("start the pty reader")?;
    Ok(())
}

fn spawn_waiter(mut child: Box<dyn Child + Send + Sync>, events: Sender<Event>) -> Result<()> {
    thread::Builder::new()
        .name("twyx-pty-waiter".to_owned())
        .spawn(move || {
            let state = match child.wait() {
                Ok(status) => match status.signal() {
                    Some(signal) => ExitState::Killed {
                        signal: signal.to_owned(),
                    },
                    None => ExitState::Exited {
                        code: status.exit_code(),
                    },
                },
                Err(error) => ExitState::Killed {
                    signal: format!("wait failed: {error}"),
                },
            };
            let _ = events.send(Event::Exit(state));
        })
        .context("start the pty waiter")?;
    Ok(())
}

fn spawn_acceptor(listener: UnixListener, events: Sender<Event>) -> Result<()> {
    thread::Builder::new()
        .name("twyx-holder-socket".to_owned())
        .spawn(move || {
            // A daemon whose thread cannot start is dropped; it dials again,
            // and the holder goes on accepting.
            twyx_protocol::peer::serve_each(
                &listener,
                "twyx-holder-daemon",
                "twyx holder",
                move |stream| serve_daemon(stream, events.clone()),
            );
        })
        .context("start the holder socket")?;
    Ok(())
}

fn serve_daemon(stream: UnixStream, events: Sender<Event>) {
    let Ok(reader_stream) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(reader_stream);
    let hello = match wire::read::<ToHolder>(&mut reader) {
        Ok(Some(ToHolder::Hello(hello))) => hello,
        _ => return,
    };
    if hello.major != MAJOR {
        let mut writer = BufWriter::new(stream);
        let _ = wire::write(
            &mut writer,
            &FromHolder::Unsupported {
                major: MAJOR,
                minor: MINOR,
            },
        );
        return;
    }
    let Ok(closer) = stream.try_clone() else {
        return;
    };

    let (sender, queued) = mpsc::channel::<FromHolder>();
    let out = Outbox::new(sender);
    let frames = Arc::clone(&out.frames);
    let mut writer = BufWriter::new(stream);
    let writing = thread::Builder::new()
        .name("twyx-holder-writer".to_owned())
        .spawn(move || {
            for message in queued {
                let frame = matches!(
                    message,
                    FromHolder::Frame { .. } | FromHolder::OwnFrame { .. }
                );
                let written = wire::write(&mut writer, &message).is_ok();
                if frame {
                    frames.fetch_sub(1, Ordering::AcqRel);
                }
                if !written {
                    break;
                }
            }
            frames.store(LINK_CLOSED, Ordering::Release);
            // A daemon that cannot be written to is gone. Closing the socket
            // both ways ends the reader below too, instead of a link that reads
            // and never writes.
            let _ = closer.shutdown(Shutdown::Both);
        });
    // Without a writer the link is no use: drop it, and the daemon dials
    // again.
    if let Err(error) = writing {
        eprintln!("twyx holder: start a thread for the daemon link, so it is dropped: {error}");
        return;
    }

    if events.send(Event::Attach(hello, out.clone())).is_err() {
        return;
    }

    // A daemon that goes away leaves the pane running.
    while let Ok(Some(command)) = wire::read::<ToHolder>(&mut reader) {
        if events.send(Event::Command(command, out.clone())).is_err() {
            return;
        }
    }
    let _ = events.send(Event::Detached(out));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The pieces each read is split into, in order.
    fn pieces<'a>(splitter: &mut SyncSplitter, reads: &[&'a [u8]]) -> Vec<&'a [u8]> {
        let mut pieces = Vec::new();
        for read in reads {
            let mut rest = *read;
            while !rest.is_empty() {
                let (piece, after) = rest.split_at(splitter.next_end(rest));
                pieces.push(piece);
                rest = after;
            }
        }
        pieces
    }

    #[test]
    fn output_splits_just_after_each_end_of_synchronized_output() {
        let mut splitter = SyncSplitter::default();
        let bytes = b"a\x1b[?2026hb\x1b[?2026lc\x1b[?2026hd\x1b[?2026l";
        assert_eq!(
            pieces(&mut splitter, &[bytes]),
            [
                &b"a\x1b[?2026hb\x1b[?2026l"[..],
                &b"c\x1b[?2026hd\x1b[?2026l"[..],
            ]
        );
        assert_eq!(
            pieces(&mut splitter, &[b"\x1b[1mno hold"]),
            [&b"\x1b[1mno hold"[..]]
        );
        assert!(pieces(&mut splitter, &[b""]).is_empty());
    }

    #[test]
    fn an_end_of_synchronized_output_cut_by_a_read_still_splits() {
        let mut splitter = SyncSplitter::default();
        assert_eq!(
            pieces(
                &mut splitter,
                &[b"a\x1b[?2026hb\x1b[?20", b"26l\x1b[?2026hc"]
            ),
            [
                &b"a\x1b[?2026hb\x1b[?20"[..],
                &b"26l"[..],
                &b"\x1b[?2026hc"[..],
            ]
        );

        // Cut more than once, down to a byte a read.
        let mut splitter = SyncSplitter::default();
        assert_eq!(
            pieces(&mut splitter, &[b"x\x1b", b"[?", b"2", b"026", b"ly"]),
            [
                &b"x\x1b"[..],
                &b"[?"[..],
                &b"2"[..],
                &b"026"[..],
                &b"l"[..],
                &b"y"[..],
            ]
        );

        // A start of the sequence that the next read does not finish is
        // forgotten.
        let mut splitter = SyncSplitter::default();
        assert_eq!(
            pieces(&mut splitter, &[b"x\x1b[?20", b"25lz"]),
            [&b"x\x1b[?20"[..], &b"25lz"[..]]
        );
        assert_eq!(splitter.matched, 0);
    }
}
