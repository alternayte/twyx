//! Reads the outer terminal: bytes off the tty, framed into whole sequences,
//! parsed into key, mouse, paste and focus events.
//!
//! The reader polls the tty level-triggered and reads until nothing is left,
//! so a burst larger than one read never waits in the kernel for the next
//! key. The framer decides where each sequence ends. A lone ESC waits a few
//! milliseconds for the rest of its sequence before it is the Escape key, and
//! bytes already inside a sequence wait longer before they are dropped, so a
//! sequence split across reads never turns into an Escape and literal text.
//!
//! Terminal answers (OSC, DCS and APC strings, device attributes, mode and
//! keyboard reports) are never keys: the framer drops them wherever they
//! arrive, so a late answer to the startup probe cannot type into a pane.
//! An answer whose rest comes after its wait ran out is dropped too, as far
//! as its rest looks like one. The few the client acts on while it runs,
//! colour answers and colour scheme reports, come out as [`Report`]s.

use std::io::Read;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyEventKind, KeyEventState, KeyModifiers, MouseButton, MouseEvent,
    MouseEventKind,
};

use twyx_core::theme::Rgb;

const ESC: u8 = 0x1b;
const PASTE_START: &[u8] = b"\x1b[200~";
const PASTE_END: &[u8] = b"\x1b[201~";

/// The most bytes of one paste the framer keeps. A paste past
/// [`PASTE_LIMIT`] is cut there by the client, which says so; the few bytes
/// over let it see that the paste was longer.
const PASTE_KEEP: usize = PASTE_LIMIT + 4;

/// The longest paste the client sends to a pane, well under the wire's
/// message limit so the connection never refuses one.
pub const PASTE_LIMIT: usize = 8 << 20;

/// How long after the reader starts a late answer to the startup probe may
/// still arrive, split anywhere.
const ANSWERS_EXPECTED: Duration = Duration::from_secs(5);

/// How long after an unfinished answer is dropped the rest of it is
/// dropped too, when it comes.
const TAIL: Duration = Duration::from_secs(1);

/// An unfinished sequence longer than this is not one a terminal sends;
/// it is dropped rather than held.
const MAX_SEQUENCE: usize = 64 << 10;

/// How long unfinished input waits for the rest of its bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timings {
    /// A lone ESC, before it is the Escape key.
    pub escape: Duration,
    /// ESC and one introducer byte, such as `ESC [`, before they are Alt
    /// with that key.
    pub introducer: Duration,
    /// ESC and the introducer of a string a terminal answers with, such as
    /// `ESC ]`, before they are Alt with that key. While answers are
    /// expected (see [`Framer::expect_answers_until`]) they wait as long as
    /// a sequence.
    pub answer: Duration,
    /// Bytes inside a sequence, before they are dropped.
    pub sequence: Duration,
    /// A bracketed paste that has stopped arriving without its end, before
    /// what arrived is pasted.
    pub paste: Duration,
}

impl Timings {
    /// The waits for a terminal. With the kitty keyboard protocol the Escape
    /// key and every Alt chord arrive as `CSI u`, so a lone ESC is nearly
    /// always a split sequence and can wait longer at no cost, and `ESC ]`
    /// is never Alt with `]`.
    pub fn for_terminal(kitty: bool) -> Self {
        let sequence = Duration::from_millis(500);
        let (escape, introducer, answer) = if kitty {
            (
                Duration::from_millis(100),
                Duration::from_millis(100),
                sequence,
            )
        } else {
            let introducer = Duration::from_millis(50);
            (Duration::from_millis(25), introducer, introducer)
        };
        Self {
            escape,
            introducer,
            answer,
            sequence,
            paste: Duration::from_secs(10),
        }
    }
}

/// One event read off the terminal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Incoming {
    pub event: Event,
    /// For a key a kitty keyboard terminal reported, the key in the base
    /// layout (US) on the same physical key, when the terminal said and it
    /// is another: `ф` on a Russian layout is on the base layout's `a`.
    /// twyx matches a Ctrl or Alt chord by it, and a pane that asked for
    /// alternate keys gets it with the key.
    pub base: Option<char>,
}

impl From<Event> for Incoming {
    fn from(event: Event) -> Self {
        Self { event, base: None }
    }
}

/// An event read with no base layout key is that event, so tests compare
/// what the framer gives with plain events.
#[cfg(test)]
impl PartialEq<Event> for Incoming {
    fn eq(&self, other: &Event) -> bool {
        self.base.is_none() && self.event == *other
    }
}

/// What the reader thread reports.
#[derive(Debug)]
pub enum Input {
    /// An event, and when the read that completed it was made: every event
    /// of one read has the same instant.
    Event(Incoming, Instant),
    /// A terminal answer or report the client acts on.
    Report(Report),
    /// The terminal is gone: end of file, or a read error other than an
    /// interruption.
    Ended(std::io::Error),
}

/// An answer or report from the terminal that is not input but that the
/// client acts on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Report {
    /// `CSI ? 997 ; 1 n` or `CSI ? 997 ; 2 n`: with mode 2031 on, the
    /// terminal says its colour scheme changed to dark or light.
    Scheme { dark: bool },
    /// `OSC 10 ; rgb:… ST`: the default foreground.
    Ink(Rgb),
    /// `OSC 11 ; rgb:… ST`: the default background.
    Paper(Rgb),
}

/// Tells the reader, from another thread, that answers to queries the
/// client just wrote may come, so `ESC ]` and the like wait as long as a
/// sequence before they are Alt chords.
#[derive(Debug, Clone, Default)]
pub struct Expect(Arc<Mutex<Option<Instant>>>);

impl Expect {
    /// Answers may come until `until`.
    pub fn until(&self, until: Instant) {
        let mut expected = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *expected = Some(expected.map_or(until, |current| current.max(until)));
    }

    fn take(&self) -> Option<Instant> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
    }
}

/// Reads `tty` on a thread of its own, handing each event to `sink` until
/// `sink` returns false or the terminal ends. `read` is what the probe took
/// from the terminal before: its answers are known, and anything else in it
/// was typed meanwhile.
pub fn spawn(
    tty: std::fs::File,
    read: Vec<u8>,
    timings: Timings,
    expect: Expect,
    mut sink: impl FnMut(Input) -> bool + Send + 'static,
) -> std::io::Result<std::thread::JoinHandle<()>> {
    std::thread::Builder::new()
        .name("twyx-tty-reader".to_owned())
        .spawn(move || {
            let ended = read_loop(tty, &read, timings, &expect, &mut sink);
            let _ = sink(Input::Ended(ended));
        })
}

/// Polls and reads until the terminal ends or the sink stops; returns why it
/// ended.
fn read_loop(
    mut tty: std::fs::File,
    read: &[u8],
    timings: Timings,
    expect: &Expect,
    sink: &mut impl FnMut(Input) -> bool,
) -> std::io::Error {
    use rustix::event::{PollFd, PollFlags, Timespec};

    let mut framer = Framer::new(timings);
    framer.expect_answers_until(Instant::now() + ANSWERS_EXPECTED);
    let now = Instant::now();
    for event in framer.push(read, now) {
        if !sink(Input::Event(event, now)) {
            return std::io::Error::other("the client stopped reading");
        }
    }
    framer.take_reports();
    let mut buffer = vec![0_u8; 64 << 10];
    loop {
        if let Some(until) = expect.take() {
            framer.expect_answers_until(until);
        }
        let now = Instant::now();
        let timeout = framer.deadline().map(|deadline| {
            let left = deadline.saturating_duration_since(now);
            Timespec::try_from(left).unwrap_or(Timespec {
                tv_sec: 0,
                tv_nsec: 0,
            })
        });
        let ready = {
            let mut fds = [PollFd::new(&tty, PollFlags::IN)];
            match rustix::event::poll(&mut fds, timeout.as_ref()) {
                Ok(count) => count > 0,
                Err(rustix::io::Errno::INTR | rustix::io::Errno::AGAIN) => continue,
                Err(error) => return error.into(),
            }
        };
        let events = if ready {
            match tty.read(&mut buffer) {
                Ok(0) => {
                    let read = Instant::now();
                    for event in framer.expire(read + timings.paste) {
                        let _ = sink(Input::Event(event, read));
                    }
                    return std::io::Error::new(
                        std::io::ErrorKind::UnexpectedEof,
                        "the terminal closed",
                    );
                }
                Ok(count) => framer.push(&buffer[..count], Instant::now()),
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::Interrupted | std::io::ErrorKind::WouldBlock
                    ) =>
                {
                    continue;
                }
                Err(error) => return error,
            }
        } else {
            framer.expire(Instant::now())
        };
        // Every event of one read or one wait shares its instant.
        let read = Instant::now();
        let reports = framer.take_reports().into_iter().map(Input::Report);
        for input in events
            .into_iter()
            .map(|event| Input::Event(event, read))
            .chain(reports)
        {
            if !sink(input) {
                return std::io::Error::other("the client stopped reading");
            }
        }
    }
}

/// What the input in hand is waiting for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Wait {
    /// A lone ESC.
    Escape,
    /// ESC and a key that can begin a sequence.
    Introducer,
    /// ESC and a key that can begin a terminal's answer string.
    Answer,
    /// Bytes inside a sequence or a character.
    Sequence,
}

/// One step of the parser over the bytes in hand.
#[derive(Debug, PartialEq)]
enum Step {
    /// A whole unit of `usize` bytes, which is an event or is dropped.
    Done(Option<Event>, usize),
    /// The start of a bracketed paste, of `usize` bytes.
    Paste(usize),
    /// A whole answer or report of `usize` bytes the client acts on.
    Report(Report, usize),
    /// The bytes end before the unit does.
    Partial(Wait),
}

/// Splits the byte stream into events, holding unfinished input until its
/// rest arrives or its wait runs out.
#[derive(Debug)]
pub struct Framer {
    timings: Timings,
    /// Bytes not yet framed.
    pending: Vec<u8>,
    /// When the last bytes arrived.
    last: Option<Instant>,
    /// The paste being read, once its start has arrived.
    paste: Option<Vec<u8>>,
    /// Until when a terminal's answer may still arrive split.
    answers_until: Option<Instant>,
    /// The rest of an answer whose wait ran out, while it is dropped.
    tail: Option<(Tail, Instant)>,
    /// Reports framed and not yet taken.
    reports: Vec<Report>,
}

impl Framer {
    pub fn new(timings: Timings) -> Self {
        Self {
            timings,
            pending: Vec::new(),
            last: None,
            paste: None,
            answers_until: None,
            tail: None,
            reports: Vec::new(),
        }
    }

    /// Says that answers to the startup probe may still come until `until`:
    /// till then `ESC ]` and the like wait as long as a sequence before they
    /// are Alt chords.
    pub fn expect_answers_until(&mut self, until: Instant) {
        self.answers_until = Some(
            self.answers_until
                .map_or(until, |current| current.max(until)),
        );
    }

    /// The reports framed since the last call.
    pub fn take_reports(&mut self) -> Vec<Report> {
        std::mem::take(&mut self.reports)
    }

    /// Frames newly read bytes; returns the events they complete.
    pub fn push(&mut self, bytes: &[u8], now: Instant) -> Vec<Incoming> {
        self.pending.extend_from_slice(bytes);
        self.last = Some(now);
        let mut events = Vec::new();
        self.frame(false, now, &mut events);
        events
    }

    /// When the input in hand stops waiting, if any waits.
    pub fn deadline(&self) -> Option<Instant> {
        let last = self.last?;
        if self.pending.is_empty() && self.paste.is_none() {
            return None;
        }
        if self.paste.is_some() {
            return Some(last + self.timings.paste);
        }
        let wait = match parse(&self.pending) {
            Step::Partial(Wait::Escape) => self.timings.escape,
            Step::Partial(Wait::Introducer) => self.timings.introducer,
            Step::Partial(Wait::Answer) if self.answers_until.is_some_and(|until| last < until) => {
                self.timings.sequence
            }
            Step::Partial(Wait::Answer) => self.timings.answer,
            Step::Partial(Wait::Sequence) => self.timings.sequence,
            Step::Done(..) | Step::Paste(_) | Step::Report(..) => return None,
        };
        Some(last + wait)
    }

    /// Settles input whose wait ran out by `now`: a lone ESC is the Escape
    /// key, ESC with one key is Alt with that key, a paste that stopped is
    /// pasted, and the bytes of an unfinished sequence are dropped, with the
    /// rest of it if it was an answer.
    pub fn expire(&mut self, now: Instant) -> Vec<Incoming> {
        let mut events = Vec::new();
        if self.deadline().is_some_and(|deadline| now >= deadline) {
            self.frame(true, now, &mut events);
        }
        events
    }

    fn frame(&mut self, settle: bool, now: Instant, events: &mut Vec<Incoming>) {
        loop {
            if self.paste.is_some() {
                if !self.read_paste(settle, events) {
                    break;
                }
                continue;
            }
            if self.pending.is_empty() {
                break;
            }
            match self.drop_tail(settle, now) {
                Some(Dropped::Some) => continue,
                Some(Dropped::Waiting) => break,
                None => {}
            }
            match parse(&self.pending) {
                Step::Done(event, used) => {
                    events.extend(event.map(|event| Incoming {
                        base: base_key(&self.pending[..used], &event),
                        event,
                    }));
                    self.pending.drain(..used);
                }
                Step::Paste(used) => {
                    self.pending.drain(..used);
                    self.paste = Some(Vec::new());
                }
                Step::Report(report, used) => {
                    self.reports.push(report);
                    self.pending.drain(..used);
                }
                Step::Partial(wait) if settle => {
                    self.tail = Tail::of(&self.pending).map(|tail| (tail, now + TAIL));
                    events.extend(settled(&self.pending, wait).map(Incoming::from));
                    self.pending.clear();
                }
                Step::Partial(_) if self.pending.len() > MAX_SEQUENCE => self.pending.clear(),
                Step::Partial(_) => break,
            }
        }
        if self.pending.is_empty() && self.paste.is_none() {
            self.last = None;
        }
    }

    /// Drops the bytes in hand that continue an answer dropped unfinished;
    /// `None` once no such answer is being dropped.
    fn drop_tail(&mut self, settle: bool, now: Instant) -> Option<Dropped> {
        let (tail, until) = self.tail?;
        if now > until {
            self.tail = None;
            return None;
        }
        let (used, open) = tail.over(&self.pending);
        self.pending.drain(..used);
        if !open {
            self.tail = None;
        } else if !self.pending.is_empty() {
            // ESC, which may begin the string terminator.
            if !settle {
                return Some(Dropped::Waiting);
            }
            self.tail = None;
        }
        Some(Dropped::Some)
    }

    /// Moves pasted bytes out of `pending`; returns whether the paste ended
    /// and framing goes on.
    fn read_paste(&mut self, settle: bool, events: &mut Vec<Incoming>) -> bool {
        let Some(paste) = self.paste.as_mut() else {
            return true;
        };
        let (body, rest, ended) = match find(&self.pending, PASTE_END) {
            Some(at) => (at, at + PASTE_END.len(), true),
            // Up to the last few bytes, which may begin the end marker.
            None if settle => (self.pending.len(), self.pending.len(), true),
            None => {
                let safe = self.pending.len().saturating_sub(PASTE_END.len() - 1);
                (safe, safe, false)
            }
        };
        let room = PASTE_KEEP.saturating_sub(paste.len());
        paste.extend_from_slice(&self.pending[..body.min(room)]);
        self.pending.drain(..rest);
        if ended {
            let text = String::from_utf8_lossy(paste).into_owned();
            self.paste = None;
            events.push(Event::Paste(text).into());
        }
        ended
    }
}

/// What [`Framer::drop_tail`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Dropped {
    /// Dropped what it could; framing goes on.
    Some,
    /// The bytes left may still end the answer.
    Waiting,
}

/// The kind of terminal answer whose rest is being dropped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tail {
    /// A control sequence with a private marker, such as `CSI ? 62 ; 22 c`.
    Report,
    /// An OSC colour answer, such as `OSC 11 ; rgb:1111/2222/3333 ST`.
    Colour,
    /// A DCS or APC string, such as `DCS >| kitty(0.40.0) ST`.
    String,
}

impl Tail {
    /// The answer that unfinished `bytes` begin, if they begin one.
    fn of(bytes: &[u8]) -> Option<Tail> {
        match bytes {
            [ESC, b'[', b'?' | b'>' | b'=', ..] => Some(Tail::Report),
            [ESC, b']', _, ..] => Some(Tail::Colour),
            [ESC, b'P' | b'_', _, ..] => Some(Tail::String),
            _ => None,
        }
    }

    /// How many bytes at the start of `bytes` continue the answer, and
    /// whether it may go on past them.
    fn over(self, bytes: &[u8]) -> (usize, bool) {
        let mut index = 0;
        while let Some(&byte) = bytes.get(index) {
            match self {
                Tail::Report => match byte {
                    0x20..=0x3f => index += 1,
                    // The final bytes of the answers twyx asks for.
                    b'c' | b'u' | b'y' | b'n' | b'R' => return (index + 1, false),
                    _ => return (index, false),
                },
                Tail::Colour | Tail::String => match byte {
                    0x07 => return (index + 1, false),
                    ESC => {
                        return match bytes.get(index + 1) {
                            Some(b'\\') => (index + 2, false),
                            Some(_) => (index, false),
                            None => (index, true),
                        };
                    }
                    byte if self.fits(byte) => index += 1,
                    _ => return (index, false),
                },
            }
        }
        (index, true)
    }

    /// Whether `byte` can be part of the string.
    fn fits(self, byte: u8) -> bool {
        match self {
            Tail::Colour => {
                byte.is_ascii_hexdigit() || matches!(byte, b';' | b':' | b'/' | b'r' | b'g' | b'?')
            }
            _ => (0x20..=0x7e).contains(&byte),
        }
    }
}

/// What unfinished input is once its wait runs out.
fn settled(bytes: &[u8], wait: Wait) -> Option<Event> {
    match (wait, bytes) {
        (Wait::Escape, _) => Some(key(KeyCode::Esc, KeyModifiers::NONE)),
        (_, [ESC, byte]) => match parse(&[*byte]) {
            Step::Done(Some(Event::Key(key)), _) => Some(alt(key)),
            _ => None,
        },
        _ => None,
    }
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn key(code: KeyCode, modifiers: KeyModifiers) -> Event {
    Event::Key(KeyEvent::new(code, modifiers))
}

fn alt(mut key: KeyEvent) -> Event {
    key.modifiers |= KeyModifiers::ALT;
    Event::Key(key)
}

/// Parses the unit at the start of `bytes`, which is not empty.
fn parse(bytes: &[u8]) -> Step {
    match bytes {
        [] => Step::Partial(Wait::Sequence),
        [ESC] => Step::Partial(Wait::Escape),
        [ESC, rest @ ..] => escape(rest),
        [byte, ..] => match control(*byte) {
            Some(event) => Step::Done(Some(event), 1),
            None => text(bytes),
        },
    }
}

/// A C0 control byte as the key that sends it.
fn control(byte: u8) -> Option<Event> {
    Some(match byte {
        b'\r' => key(KeyCode::Enter, KeyModifiers::NONE),
        b'\t' => key(KeyCode::Tab, KeyModifiers::NONE),
        0x7f => key(KeyCode::Backspace, KeyModifiers::NONE),
        0 => key(KeyCode::Char(' '), KeyModifiers::CONTROL),
        0x01..=0x1a => key(
            KeyCode::Char(char::from(byte - 1 + b'a')),
            KeyModifiers::CONTROL,
        ),
        // The keys xterm, Neovim and the kitty protocol name these bytes
        // by: a pane that asked for the kitty protocol must get `ctrl-\`,
        // not `ctrl-4`, or Neovim's `ctrl-\ ctrl-n` leaves no terminal.
        0x1c => key(KeyCode::Char('\\'), KeyModifiers::CONTROL),
        0x1d => key(KeyCode::Char(']'), KeyModifiers::CONTROL),
        0x1e => key(KeyCode::Char('^'), KeyModifiers::CONTROL),
        0x1f => key(KeyCode::Char('_'), KeyModifiers::CONTROL),
        _ => return None,
    })
}

/// One UTF-8 character as a key; an invalid byte is dropped.
fn text(bytes: &[u8]) -> Step {
    let width = match bytes[0] {
        0x00..=0x7f => 1,
        0xc2..=0xdf => 2,
        0xe0..=0xef => 3,
        0xf0..=0xf4 => 4,
        _ => return Step::Done(None, 1),
    };
    if bytes.len() < width {
        // A continuation byte that does not fit ends a broken character.
        return match bytes[1..].iter().all(|byte| byte & 0xc0 == 0x80) {
            true => Step::Partial(Wait::Sequence),
            false => Step::Done(None, 1),
        };
    }
    match std::str::from_utf8(&bytes[..width]) {
        Ok(text) => {
            let ch = text.chars().next().unwrap_or(' ');
            let modifiers = if ch.is_uppercase() {
                KeyModifiers::SHIFT
            } else {
                KeyModifiers::NONE
            };
            Step::Done(Some(key(KeyCode::Char(ch), modifiers)), width)
        }
        Err(_) => Step::Done(None, 1),
    }
}

/// What follows an ESC.
fn escape(rest: &[u8]) -> Step {
    match rest[0] {
        b'[' => csi(rest).shifted(1),
        b'O' => ss3(rest).shifted(1),
        b']' | b'P' | b'_' => string(rest).shifted(1),
        // ESC ESC: the first is the Escape key; the second starts afresh.
        ESC => Step::Done(Some(key(KeyCode::Esc, KeyModifiers::NONE)), 1),
        _ => match parse(rest) {
            Step::Done(Some(Event::Key(key)), used) => Step::Done(Some(alt(key)), used + 1),
            Step::Done(None, used) => Step::Done(None, used + 1),
            Step::Partial(_) => Step::Partial(Wait::Sequence),
            step => step,
        },
    }
}

impl Step {
    /// The same step with `by` more bytes before it.
    fn shifted(self, by: usize) -> Step {
        match self {
            Step::Done(event, used) => Step::Done(event, used + by),
            Step::Paste(used) => Step::Paste(used + by),
            Step::Report(report, used) => Step::Report(report, used + by),
            partial @ Step::Partial(_) => partial,
        }
    }
}

/// An OSC, DCS or APC string, from its introducer: dropped once it ends
/// with BEL or ST.
///
/// In a terminal without the kitty keyboard protocol the same bytes are
/// Alt with `]`, `P` or `_`, so a string counts as an answer only while it
/// looks like one of the answers twyx asks for: OSC begins with a number,
/// DCS with `>`, `|`, `+`, `$` or a number, APC with `G`, and none holds a
/// control byte. Anything else is the Alt chord, and the bytes after it are
/// keys of their own. Terminals do not answer with PM or SOS, so `ESC ^`
/// and `ESC X` are always Alt chords.
fn string(rest: &[u8]) -> Step {
    let introducer = rest[0];
    let Some(&first) = rest.get(1) else {
        return Step::Partial(Wait::Answer);
    };
    let answer = match introducer {
        b']' => first.is_ascii_digit(),
        b'P' => first.is_ascii_digit() || matches!(first, b'>' | b'|' | b'+' | b'$'),
        _ => first == b'G',
    };
    let chord = || match parse(&[introducer]) {
        Step::Done(Some(Event::Key(key)), _) => Step::Done(Some(alt(key)), 1),
        _ => Step::Done(None, 1),
    };
    if !answer {
        return chord();
    }
    let ended = |used: usize, end: usize| match colour_report(introducer, &rest[1..end]) {
        Some(report) => Step::Report(report, used),
        None => Step::Done(None, used),
    };
    let mut index = 1;
    while index < rest.len() {
        match rest[index] {
            0x07 => return ended(index + 1, index),
            ESC => {
                return match rest.get(index + 1) {
                    Some(b'\\') => ended(index + 2, index),
                    // Another sequence cut this one short.
                    Some(_) => Step::Done(None, index),
                    None => Step::Partial(Wait::Sequence),
                };
            }
            // Typing after an Alt chord, not an answer.
            0x00..=0x1f | 0x7f => return chord(),
            _ => index += 1,
        }
    }
    Step::Partial(Wait::Sequence)
}

/// An OSC 10 or OSC 11 answer, from its payload: `11;rgb:1a1a/1b1b/1e1e`.
fn colour_report(introducer: u8, payload: &[u8]) -> Option<Report> {
    if introducer != b']' {
        return None;
    }
    let payload = std::str::from_utf8(payload).ok()?;
    let (number, _) = payload.split_once(';')?;
    let text = format!("\x1b]{payload}\x07");
    let rgb = crate::probe::colour_answer(&text, &format!("\x1b]{number};"))?;
    match number {
        "10" => Some(Report::Ink(rgb)),
        "11" => Some(Report::Paper(rgb)),
        _ => None,
    }
}

/// `CSI ? 997 ; 1 n` or `; 2 n`, the colour scheme report of mode 2031.
fn scheme_report(body: &[u8], last: u8) -> Option<Report> {
    match (body, last) {
        (b"?997;1", b'n') => Some(Report::Scheme { dark: true }),
        (b"?997;2", b'n') => Some(Report::Scheme { dark: false }),
        _ => None,
    }
}

/// An SS3 key, from the `O`.
fn ss3(rest: &[u8]) -> Step {
    let Some(&last) = rest.get(1) else {
        return Step::Partial(Wait::Introducer);
    };
    let code = match last {
        b'A' => KeyCode::Up,
        b'B' => KeyCode::Down,
        b'C' => KeyCode::Right,
        b'D' => KeyCode::Left,
        b'H' => KeyCode::Home,
        b'F' => KeyCode::End,
        b'M' => KeyCode::Enter,
        b'P'..=b'S' => KeyCode::F(1 + last - b'P'),
        // No key a terminal sends: the Escape key, then `O` and the next
        // key typed fast after it, as in vim's `esc O`.
        0x40..=0x7e => return Step::Done(Some(key(KeyCode::Esc, KeyModifiers::NONE)), 0),
        // Not an SS3 key: ESC O was Alt with O.
        _ => {
            return Step::Done(
                Some(key(
                    KeyCode::Char('O'),
                    KeyModifiers::ALT | KeyModifiers::SHIFT,
                )),
                1,
            );
        }
    };
    Step::Done(Some(key(code, KeyModifiers::NONE)), 2)
}

/// A control sequence, from the `[`.
fn csi(rest: &[u8]) -> Step {
    if rest.len() == 1 {
        return Step::Partial(Wait::Introducer);
    }
    // A final byte straight after `[` that ends no key a terminal sends:
    // the Escape key, then `[` and the next key typed fast after it.
    if matches!(rest[1], 0x40..=0x7e) && !b"ABCDEFGHIMOPQRSZ[".contains(&rest[1]) {
        return Step::Done(Some(key(KeyCode::Esc, KeyModifiers::NONE)), 0);
    }
    // The old X10 mouse: `CSI M` and three bytes of button and cell.
    if rest[1] == b'M' {
        return match rest.get(2..5) {
            Some(&[button, col, row]) => {
                let event = mouse(
                    u16::from(button.saturating_sub(32)),
                    u16::from(col.saturating_sub(32)),
                    u16::from(row.saturating_sub(32)),
                    true,
                );
                Step::Done(event, 5)
            }
            _ => Step::Partial(Wait::Sequence),
        };
    }
    let mut index = 1;
    while index < rest.len() {
        match rest[index] {
            0x20..=0x3f => index += 1,
            0x40..=0x7e => {
                let body = &rest[1..index];
                let used = index + 1;
                if rest[1..=index] == PASTE_START[2..] {
                    return Step::Paste(used);
                }
                if let Some(report) = scheme_report(body, rest[index]) {
                    return Step::Report(report, used);
                }
                return Step::Done(control_sequence(body, rest[index]), used);
            }
            // A control byte or ESC cut the sequence short: drop what came.
            _ => return Step::Done(None, index),
        }
    }
    Step::Partial(Wait::Sequence)
}

/// The parameters of a control sequence: numbers split by `;`, each with
/// optional `:` parts.
fn parameters(body: &str) -> Vec<Vec<Option<u32>>> {
    body.split(';')
        .map(|param| param.split(':').map(|part| part.parse().ok()).collect())
        .collect()
}

/// The first part of parameter `index`, or `default`.
fn number(params: &[Vec<Option<u32>>], index: usize, default: u32) -> u32 {
    params
        .get(index)
        .and_then(|parts| parts.first().copied().flatten())
        .unwrap_or(default)
}

/// A complete control sequence as an event, or `None` for an answer or a
/// sequence that means nothing here.
fn control_sequence(body: &[u8], last: u8) -> Option<Event> {
    let body = std::str::from_utf8(body).ok()?;
    if let Some(sgr) = body.strip_prefix('<') {
        return sgr_mouse(sgr, last);
    }
    // Private and intermediate forms are terminal answers: device
    // attributes, keyboard flags, mode reports.
    if body.starts_with(['?', '>', '=']) || body.bytes().any(|byte| (0x20..=0x2f).contains(&byte)) {
        return None;
    }
    let params = parameters(body);
    match last {
        b'u' => kitty_key(&params),
        b'~' => tilde_key(&params),
        b'I' if body.is_empty() => Some(Event::FocusGained),
        b'O' if body.is_empty() => Some(Event::FocusLost),
        b'Z' => Some(Event::Key(KeyEvent::new(
            KeyCode::BackTab,
            KeyModifiers::SHIFT,
        ))),
        b'M' | b'm' if params.len() == 3 => {
            // urxvt's mouse: the button number is offset by 32.
            mouse(
                u16::try_from(number(&params, 0, 32).saturating_sub(32)).ok()?,
                u16::try_from(number(&params, 1, 1)).ok()?,
                u16::try_from(number(&params, 2, 1)).ok()?,
                true,
            )
        }
        // `CSI row ; col R` answers a cursor position request; only `CSI 1 ;
        // mods R` (or none) is F3.
        b'R' if number(&params, 0, 1) != 1 => None,
        b'A' | b'B' | b'C' | b'D' | b'H' | b'F' | b'P' | b'Q' | b'R' | b'S' => {
            let code = match last {
                b'A' => KeyCode::Up,
                b'B' => KeyCode::Down,
                b'C' => KeyCode::Right,
                b'D' => KeyCode::Left,
                b'H' => KeyCode::Home,
                b'F' => KeyCode::End,
                _ => KeyCode::F(1 + last - b'P'),
            };
            Some(modified(code, &params, 1))
        }
        _ => None,
    }
}

/// A key with the modifiers and event type in parameter `at`.
fn modified(code: KeyCode, params: &[Vec<Option<u32>>], at: usize) -> Event {
    let (modifiers, kind) = modifiers_and_kind(params.get(at));
    Event::Key(KeyEvent::new_with_kind(code, modifiers, kind))
}

/// `mods:event`, where mods is one more than the modifier bits.
fn modifiers_and_kind(param: Option<&Vec<Option<u32>>>) -> (KeyModifiers, KeyEventKind) {
    let mask = param
        .and_then(|parts| parts.first().copied().flatten())
        .unwrap_or(1)
        .saturating_sub(1);
    let mut modifiers = KeyModifiers::empty();
    for (bit, modifier) in [
        (1, KeyModifiers::SHIFT),
        (2, KeyModifiers::ALT),
        (4, KeyModifiers::CONTROL),
        (8, KeyModifiers::SUPER),
        (16, KeyModifiers::HYPER),
        (32, KeyModifiers::META),
    ] {
        if mask & bit != 0 {
            modifiers |= modifier;
        }
    }
    let kind = match param.and_then(|parts| parts.get(1).copied().flatten()) {
        Some(2) => KeyEventKind::Repeat,
        Some(3) => KeyEventKind::Release,
        _ => KeyEventKind::Press,
    };
    (modifiers, kind)
}

/// `CSI code[:shifted[:base]] ; mods[:event] [; text] u`: the kitty
/// keyboard protocol.
fn kitty_key(params: &[Vec<Option<u32>>]) -> Option<Event> {
    let codepoint = params.first()?.first().copied().flatten()?;
    let (mut modifiers, kind) = modifiers_and_kind(params.get(1));
    let (mut code, state) = kitty_code(codepoint)?;
    if let (KeyCode::Char(base), true) = (code, modifiers.contains(KeyModifiers::SHIFT)) {
        // A shifted key is the character it types, as a legacy terminal
        // sends it, so alt with shift and `.` reaches a shell as `ESC >`:
        // the shifted key the terminal reports, else a letter's capital.
        // Shift stays only on a capital, as it does for typed text.
        let shifted = params[0]
            .get(1)
            .copied()
            .flatten()
            .and_then(char::from_u32)
            .or_else(|| capital(base));
        if let Some(shifted) = shifted {
            code = KeyCode::Char(shifted);
            if !shifted.is_uppercase() {
                modifiers.remove(KeyModifiers::SHIFT);
            }
        }
    }
    if code == KeyCode::Tab && modifiers.contains(KeyModifiers::SHIFT) {
        code = KeyCode::BackTab;
    }
    Some(Event::Key(KeyEvent {
        code,
        modifiers,
        kind,
        state,
    }))
}

/// The base layout key of a kitty keyboard key, `CSI code:shifted:base ;
/// mods u`, when it is another key than the one reported.
fn base_key(bytes: &[u8], event: &Event) -> Option<char> {
    let Event::Key(key) = event else {
        return None;
    };
    let body = bytes.strip_prefix(b"\x1b[")?.strip_suffix(b"u")?;
    let params = parameters(std::str::from_utf8(body).ok()?);
    let base = char::from_u32(params.first()?.get(2).copied().flatten()?)?;
    let reported = char::from_u32(params[0].first().copied().flatten()?)?;
    (base != reported && key.code != KeyCode::Char(base)).then_some(base)
}

/// A letter's one capital, if it has one.
fn capital(c: char) -> Option<char> {
    if !c.is_lowercase() {
        return None;
    }
    let mut upper = c.to_uppercase();
    match (upper.next(), upper.next()) {
        (Some(upper), None) => Some(upper),
        _ => None,
    }
}

/// A kitty key number as a key. Modifier, lock and media keys have none a
/// pane uses.
fn kitty_code(codepoint: u32) -> Option<(KeyCode, KeyEventState)> {
    let keypad = |code| Some((code, KeyEventState::KEYPAD));
    match codepoint {
        9 => Some((KeyCode::Tab, KeyEventState::NONE)),
        13 => Some((KeyCode::Enter, KeyEventState::NONE)),
        27 => Some((KeyCode::Esc, KeyEventState::NONE)),
        8 | 127 => Some((KeyCode::Backspace, KeyEventState::NONE)),
        // The keypad's digits.
        57399..=57408 => keypad(KeyCode::Char(char::from_digit(codepoint - 57399, 10)?)),
        57409 => keypad(KeyCode::Char('.')),
        57410 => keypad(KeyCode::Char('/')),
        57411 => keypad(KeyCode::Char('*')),
        57412 => keypad(KeyCode::Char('-')),
        57413 => keypad(KeyCode::Char('+')),
        57414 => keypad(KeyCode::Enter),
        57415 => keypad(KeyCode::Char('=')),
        57416 => keypad(KeyCode::Char(',')),
        57417 => keypad(KeyCode::Left),
        57418 => keypad(KeyCode::Right),
        57419 => keypad(KeyCode::Up),
        57420 => keypad(KeyCode::Down),
        57421 => keypad(KeyCode::PageUp),
        57422 => keypad(KeyCode::PageDown),
        57423 => keypad(KeyCode::Home),
        57424 => keypad(KeyCode::End),
        57425 => keypad(KeyCode::Insert),
        57426 => keypad(KeyCode::Delete),
        // F13 to F35.
        57376..=57398 => Some((
            KeyCode::F(u8::try_from(codepoint - 57376 + 13).ok()?),
            KeyEventState::NONE,
        )),
        // The rest of the private use area: locks, media and modifiers.
        57344..=63743 => None,
        _ => Some((
            KeyCode::Char(char::from_u32(codepoint)?),
            KeyEventState::NONE,
        )),
    }
}

/// `CSI number ; mods[:event] ~`, and xterm's `CSI 27 ; mods ; code ~`.
fn tilde_key(params: &[Vec<Option<u32>>]) -> Option<Event> {
    let code = match number(params, 0, 0) {
        // modifyOtherKeys: the key's code is the third parameter.
        27 => {
            let codepoint = number(params, 2, 0);
            let (code, _) = kitty_code(codepoint)?;
            return Some(modified(code, params, 1));
        }
        1 | 7 => KeyCode::Home,
        2 => KeyCode::Insert,
        3 => KeyCode::Delete,
        4 | 8 => KeyCode::End,
        5 => KeyCode::PageUp,
        6 => KeyCode::PageDown,
        number @ 11..=15 => KeyCode::F(u8::try_from(number - 10).ok()?),
        number @ 17..=21 => KeyCode::F(u8::try_from(number - 11).ok()?),
        23 => KeyCode::F(11),
        24 => KeyCode::F(12),
        25 => KeyCode::F(13),
        26 => KeyCode::F(14),
        28 => KeyCode::F(15),
        29 => KeyCode::F(16),
        number @ 31..=34 => KeyCode::F(u8::try_from(number - 14).ok()?),
        // A paste's end with no start, and anything else, mean nothing.
        _ => return None,
    };
    Some(modified(code, params, 1))
}

/// `CSI < button ; col ; row M|m`: SGR mouse reporting.
fn sgr_mouse(body: &str, last: u8) -> Option<Event> {
    if !matches!(last, b'M' | b'm') {
        return None;
    }
    let params = parameters(body);
    if params.len() != 3 {
        return None;
    }
    let button = u16::try_from(number(&params, 0, 0)).ok()?;
    let col = u16::try_from(number(&params, 1, 1)).ok()?;
    let row = u16::try_from(number(&params, 2, 1)).ok()?;
    mouse(button, col, row, last == b'M')
}

/// A mouse report: the button code, the one-based cell, and whether it is
/// a press. X10 and urxvt reports say a release with button 3.
fn mouse(code: u16, col: u16, row: u16, press: bool) -> Option<Event> {
    let mut modifiers = KeyModifiers::empty();
    if code & 4 != 0 {
        modifiers |= KeyModifiers::SHIFT;
    }
    if code & 8 != 0 {
        modifiers |= KeyModifiers::ALT;
    }
    if code & 16 != 0 {
        modifiers |= KeyModifiers::CONTROL;
    }
    let motion = code & 32 != 0;
    let button = match code & 3 {
        0 => Some(MouseButton::Left),
        1 => Some(MouseButton::Middle),
        2 => Some(MouseButton::Right),
        _ => None,
    };
    let kind = if code & 128 != 0 {
        // Buttons 8 to 11 have no meaning here.
        return None;
    } else if code & 64 != 0 {
        match code & 3 {
            0 => MouseEventKind::ScrollUp,
            1 => MouseEventKind::ScrollDown,
            2 => MouseEventKind::ScrollLeft,
            _ => MouseEventKind::ScrollRight,
        }
    } else if motion {
        match button {
            Some(button) => MouseEventKind::Drag(button),
            None => MouseEventKind::Moved,
        }
    } else {
        match (button, press) {
            (Some(button), true) => MouseEventKind::Down(button),
            (Some(button), false) => MouseEventKind::Up(button),
            // X10's release names no button; say the left one.
            (None, _) => MouseEventKind::Up(MouseButton::Left),
        }
    };
    Some(Event::Mouse(MouseEvent {
        kind,
        column: col.saturating_sub(1),
        row: row.saturating_sub(1),
        modifiers,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn timings() -> Timings {
        Timings::for_terminal(false)
    }

    /// Every event `bytes` makes, with any wait run out at the end.
    fn events(bytes: &[u8]) -> Vec<Event> {
        incoming(bytes)
            .into_iter()
            .map(|incoming| incoming.event)
            .collect()
    }

    /// Every event `bytes` makes, with its base layout key.
    fn incoming(bytes: &[u8]) -> Vec<Incoming> {
        let mut framer = Framer::new(timings());
        let start = Instant::now();
        let mut events = framer.push(bytes, start);
        events.extend(framer.expire(start + Duration::from_secs(60)));
        events
    }

    /// The events when `bytes` arrive in pieces at every split point, with
    /// no time between the pieces.
    fn split_everywhere(bytes: &[u8]) -> Vec<Vec<Event>> {
        (1..bytes.len())
            .map(|at| {
                let mut framer = Framer::new(timings());
                let start = Instant::now();
                let mut events = framer.push(&bytes[..at], start);
                events.extend(framer.expire(start + Duration::from_millis(1)));
                events.extend(framer.push(&bytes[at..], start + Duration::from_millis(2)));
                events.extend(framer.expire(start + Duration::from_secs(60)));
                events.into_iter().map(|incoming| incoming.event).collect()
            })
            .collect()
    }

    fn press(code: KeyCode, modifiers: KeyModifiers) -> Event {
        Event::Key(KeyEvent::new(code, modifiers))
    }

    fn char(ch: char) -> Event {
        press(KeyCode::Char(ch), KeyModifiers::NONE)
    }

    #[test]
    fn plain_text_is_one_key_per_character() {
        assert_eq!(
            events("aé€😀".as_bytes()),
            vec![char('a'), char('é'), char('€'), char('😀')]
        );
        assert_eq!(
            events(b"J"),
            vec![press(KeyCode::Char('J'), KeyModifiers::SHIFT)]
        );
    }

    #[test]
    fn control_bytes_are_their_keys() {
        assert_eq!(
            events(b"\r\t\x7f\x07\x00\x1c\x1d\x1e\x1f"),
            vec![
                press(KeyCode::Enter, KeyModifiers::NONE),
                press(KeyCode::Tab, KeyModifiers::NONE),
                press(KeyCode::Backspace, KeyModifiers::NONE),
                press(KeyCode::Char('g'), KeyModifiers::CONTROL),
                press(KeyCode::Char(' '), KeyModifiers::CONTROL),
                press(KeyCode::Char('\\'), KeyModifiers::CONTROL),
                press(KeyCode::Char(']'), KeyModifiers::CONTROL),
                press(KeyCode::Char('^'), KeyModifiers::CONTROL),
                press(KeyCode::Char('_'), KeyModifiers::CONTROL),
            ]
        );
    }

    #[test]
    fn a_lone_escape_waits_before_it_is_the_escape_key() {
        let mut framer = Framer::new(timings());
        let start = Instant::now();
        assert!(framer.push(b"\x1b", start).is_empty());
        assert_eq!(framer.deadline(), Some(start + timings().escape));
        assert!(framer.expire(start + Duration::from_millis(5)).is_empty());
        assert_eq!(
            framer.expire(start + timings().escape),
            vec![press(KeyCode::Esc, KeyModifiers::NONE)]
        );
        assert_eq!(framer.deadline(), None);
    }

    #[test]
    fn an_escape_whose_sequence_follows_in_time_is_no_key() {
        let mut framer = Framer::new(timings());
        let start = Instant::now();
        assert!(framer.push(b"\x1b", start).is_empty());
        let events = framer.push(b"[106;5u", start + Duration::from_millis(10));
        assert_eq!(
            events,
            vec![press(KeyCode::Char('j'), KeyModifiers::CONTROL)]
        );
    }

    #[test]
    fn escape_typed_fast_before_o_or_a_bracket_is_never_lost() {
        // `esc O h` or `esc [ a` in vim, typed fast or sent by a remapped
        // key: no key a terminal sends, so the Escape key and the keys.
        let shift = |ch| press(KeyCode::Char(ch), KeyModifiers::SHIFT);
        let esc = press(KeyCode::Esc, KeyModifiers::NONE);
        for (bytes, keys) in [
            (&b"\x1bOh"[..], vec![esc.clone(), shift('O'), char('h')]),
            (b"\x1bOhello", {
                let mut keys = vec![esc.clone(), shift('O')];
                keys.extend("hello".chars().map(char));
                keys
            }),
            (b"\x1b[a", vec![esc.clone(), char('['), char('a')]),
            (
                b"\x1b[x:",
                vec![esc.clone(), char('['), char('x'), char(':')],
            ),
        ] {
            assert_eq!(events(bytes), keys, "{bytes:?}");
            for (at, split) in split_everywhere(bytes).into_iter().enumerate() {
                assert_eq!(split, keys, "{bytes:?} split at {}", at + 1);
            }
        }
        // The keys terminals do send still are.
        assert_eq!(
            events(b"\x1bOA\x1b[B"),
            vec![
                press(KeyCode::Up, KeyModifiers::NONE),
                press(KeyCode::Down, KeyModifiers::NONE)
            ]
        );
    }

    #[test]
    fn escape_and_a_key_together_are_alt_with_the_key() {
        assert_eq!(
            events(b"\x1bx"),
            vec![press(KeyCode::Char('x'), KeyModifiers::ALT)]
        );
        assert_eq!(
            events(b"\x1b\r"),
            vec![press(KeyCode::Enter, KeyModifiers::ALT)]
        );
        assert_eq!(
            events(b"\x1b\x01"),
            vec![press(
                KeyCode::Char('a'),
                KeyModifiers::ALT | KeyModifiers::CONTROL
            )]
        );
        // A legacy Alt with `[` once nothing more comes.
        assert_eq!(
            events(b"\x1b["),
            vec![press(KeyCode::Char('['), KeyModifiers::ALT)]
        );
    }

    #[test]
    fn two_escapes_are_two_escape_keys() {
        assert_eq!(
            events(b"\x1b\x1b"),
            vec![
                press(KeyCode::Esc, KeyModifiers::NONE),
                press(KeyCode::Esc, KeyModifiers::NONE)
            ]
        );
    }

    #[test]
    fn kitty_keys_carry_modifiers_and_event_types() {
        assert_eq!(
            events(b"\x1b[106;5u"),
            vec![press(KeyCode::Char('j'), KeyModifiers::CONTROL)]
        );
        assert_eq!(
            events(b"\x1b[27u"),
            vec![press(KeyCode::Esc, KeyModifiers::NONE)]
        );
        assert_eq!(
            events(b"\x1b[103;5:2u\x1b[103;5:3u"),
            vec![
                Event::Key(KeyEvent::new_with_kind(
                    KeyCode::Char('g'),
                    KeyModifiers::CONTROL,
                    KeyEventKind::Repeat
                )),
                Event::Key(KeyEvent::new_with_kind(
                    KeyCode::Char('g'),
                    KeyModifiers::CONTROL,
                    KeyEventKind::Release
                )),
            ]
        );
        assert_eq!(
            events(b"\x1b[9;2u"),
            vec![press(KeyCode::BackTab, KeyModifiers::SHIFT)]
        );
        assert_eq!(
            events(b"\x1b[97:65;2u"),
            vec![press(KeyCode::Char('A'), KeyModifiers::SHIFT)]
        );
        assert_eq!(
            events(b"\x1b[57441u\x1b[57428u"),
            vec![],
            "modifier and media keys mean nothing to a pane"
        );
        assert_eq!(
            events(b"\x1b[57400u"),
            vec![Event::Key(KeyEvent {
                code: KeyCode::Char('1'),
                modifiers: KeyModifiers::NONE,
                kind: KeyEventKind::Press,
                state: KeyEventState::KEYPAD,
            })]
        );
    }

    #[test]
    fn a_shifted_kitty_key_is_the_character_it_types() {
        let alt_shift = KeyModifiers::ALT | KeyModifiers::SHIFT;
        // With the shifted key reported, as twyx asks for.
        assert_eq!(
            events(b"\x1b[97:65;4u\x1b[46:62;4u\x1b[44:60;4u\x1b[47:63;4u"),
            vec![
                press(KeyCode::Char('A'), alt_shift),
                press(KeyCode::Char('>'), KeyModifiers::ALT),
                press(KeyCode::Char('<'), KeyModifiers::ALT),
                press(KeyCode::Char('?'), KeyModifiers::ALT),
            ]
        );
        // A terminal that does not report it: a letter is still its
        // capital; other keys keep shift on the key they are on.
        assert_eq!(
            events(b"\x1b[97;4u\x1b[97;6u\x1b[46;4u"),
            vec![
                press(KeyCode::Char('A'), alt_shift),
                press(
                    KeyCode::Char('A'),
                    KeyModifiers::CONTROL | KeyModifiers::SHIFT
                ),
                press(KeyCode::Char('.'), alt_shift),
            ]
        );
    }

    #[test]
    fn a_kitty_key_keeps_its_base_layout_key() {
        // Ctrl with `ф`, on the base layout's `a` key: the key typed stays
        // the layout's, and the base layout key comes with it.
        assert_eq!(
            incoming(b"\x1b[1092::97;5u\x1b[1092::97;3u"),
            vec![
                Incoming {
                    event: press(KeyCode::Char('ф'), KeyModifiers::CONTROL),
                    base: Some('a'),
                },
                Incoming {
                    event: press(KeyCode::Char('ф'), KeyModifiers::ALT),
                    base: Some('a'),
                },
            ]
        );
        // With shift, the shifted key and the base key both.
        assert_eq!(
            incoming(b"\x1b[1092:1060:97;6u"),
            vec![Incoming {
                event: press(
                    KeyCode::Char('Ф'),
                    KeyModifiers::CONTROL | KeyModifiers::SHIFT
                ),
                base: Some('a'),
            }]
        );
        // A base key that is the key itself says nothing new, and plain
        // typing on the layout is its own character.
        assert_eq!(
            incoming("\x1b[97::97;5uф".as_bytes()),
            vec![
                Incoming::from(press(KeyCode::Char('a'), KeyModifiers::CONTROL)),
                Incoming::from(char('ф')),
            ]
        );
    }

    #[test]
    fn legacy_and_tilde_keys_are_named() {
        assert_eq!(
            events(b"\x1b[A\x1b[1;5D\x1bOP\x1b[3~\x1b[5;3~\x1b[15~\x1b[Z\x1b[1;2:3H"),
            vec![
                press(KeyCode::Up, KeyModifiers::NONE),
                press(KeyCode::Left, KeyModifiers::CONTROL),
                press(KeyCode::F(1), KeyModifiers::NONE),
                press(KeyCode::Delete, KeyModifiers::NONE),
                press(KeyCode::PageUp, KeyModifiers::ALT),
                press(KeyCode::F(5), KeyModifiers::NONE),
                press(KeyCode::BackTab, KeyModifiers::SHIFT),
                Event::Key(KeyEvent::new_with_kind(
                    KeyCode::Home,
                    KeyModifiers::SHIFT,
                    KeyEventKind::Release
                )),
            ]
        );
        // xterm's modifyOtherKeys.
        assert_eq!(
            events(b"\x1b[27;5;105~"),
            vec![press(KeyCode::Char('i'), KeyModifiers::CONTROL)]
        );
    }

    #[test]
    fn mouse_reports_become_mouse_events() {
        let at = |kind, column, row, modifiers| {
            Event::Mouse(MouseEvent {
                kind,
                column,
                row,
                modifiers,
            })
        };
        assert_eq!(
            events(b"\x1b[<0;5;7M\x1b[<0;5;7m\x1b[<64;1;1M\x1b[<65;2;2M\x1b[<35;9;9M\x1b[<48;3;3M"),
            vec![
                at(
                    MouseEventKind::Down(MouseButton::Left),
                    4,
                    6,
                    KeyModifiers::NONE
                ),
                at(
                    MouseEventKind::Up(MouseButton::Left),
                    4,
                    6,
                    KeyModifiers::NONE
                ),
                at(MouseEventKind::ScrollUp, 0, 0, KeyModifiers::NONE),
                at(MouseEventKind::ScrollDown, 1, 1, KeyModifiers::NONE),
                at(MouseEventKind::Moved, 8, 8, KeyModifiers::NONE),
                at(
                    MouseEventKind::Drag(MouseButton::Left),
                    2,
                    2,
                    KeyModifiers::CONTROL
                ),
            ]
        );
        assert_eq!(
            events(b"\x1b[M !!"),
            vec![at(
                MouseEventKind::Down(MouseButton::Left),
                0,
                0,
                KeyModifiers::NONE
            )]
        );
    }

    #[test]
    fn focus_changes_are_reported() {
        assert_eq!(
            events(b"\x1b[I\x1b[O"),
            vec![Event::FocusGained, Event::FocusLost]
        );
    }

    #[test]
    fn terminal_answers_are_never_keys() {
        let answers: &[&[u8]] = &[
            b"\x1b]11;rgb:1111/1111/1111\x1b\\",
            b"\x1b]10;rgb:dddd/dddd/dddd\x07",
            b"\x1bP>|kitty(0.40.0)\x1b\\",
            b"\x1b_Gi=1;OK\x1b\\",
            b"\x1bP1$r0m\x1b\\",
            b"\x1b[?62;22c",
            b"\x1b[>1;10;0c",
            b"\x1b[?1u",
            b"\x1b[?2026;2$y",
            b"\x1b[2026;1$y",
            b"\x1b[12;40R",
            b"\x1b[?997;1n",
            b"\x1b[0n",
            b"\x1b[201~",
        ];
        for answer in answers {
            assert_eq!(
                events(answer),
                vec![],
                "{:?}",
                String::from_utf8_lossy(answer)
            );
            for (at, split) in split_everywhere(answer).into_iter().enumerate() {
                assert_eq!(
                    split,
                    vec![],
                    "{:?} split at {}",
                    String::from_utf8_lossy(answer),
                    at + 1
                );
            }
        }
        // Keys around an answer still arrive.
        assert_eq!(
            events(b"a\x1b[?1u\x1bP>|ghostty 1.2\x1b\\b"),
            vec![char('a'), char('b')]
        );
    }

    #[test]
    fn a_sequence_split_at_any_byte_is_the_same_key() {
        let inputs: &[(&[u8], Event)] = &[
            (
                b"\x1b[106;5u",
                press(KeyCode::Char('j'), KeyModifiers::CONTROL),
            ),
            (b"\x1b[1;5A", press(KeyCode::Up, KeyModifiers::CONTROL)),
            (b"\x1bOQ", press(KeyCode::F(2), KeyModifiers::NONE)),
            (b"\x1b[6~", press(KeyCode::PageDown, KeyModifiers::NONE)),
            ("€".as_bytes(), char('€')),
            (
                b"\x1b[<65;10;4M",
                Event::Mouse(MouseEvent {
                    kind: MouseEventKind::ScrollDown,
                    column: 9,
                    row: 3,
                    modifiers: KeyModifiers::NONE,
                }),
            ),
        ];
        for (bytes, event) in inputs {
            for (at, split) in split_everywhere(bytes).into_iter().enumerate() {
                assert_eq!(
                    split,
                    vec![event.clone()],
                    "{:?} split at {}",
                    String::from_utf8_lossy(bytes),
                    at + 1
                );
            }
        }
    }

    #[test]
    fn a_burst_with_a_sequence_cut_by_the_read_size_loses_nothing() {
        // What a held key makes: text and kitty releases, cut mid-sequence
        // where one read ends.
        let mut bytes = Vec::new();
        for _ in 0..200 {
            bytes.extend_from_slice(b"j\x1b[106;1:3u");
        }
        let mut framer = Framer::new(timings());
        let start = Instant::now();
        let mut events = Vec::new();
        for chunk in bytes.chunks(1024) {
            events.extend(framer.push(chunk, start));
        }
        events.extend(framer.expire(start + Duration::from_secs(60)));
        let presses = events.iter().filter(|event| **event == char('j')).count();
        assert_eq!(presses, 200);
        assert_eq!(events.len(), 400, "every release is a key event too");
    }

    #[test]
    fn an_unfinished_sequence_is_dropped_after_its_wait() {
        let mut framer = Framer::new(timings());
        let start = Instant::now();
        assert!(framer.push(b"\x1b[106;", start).is_empty());
        assert_eq!(framer.deadline(), Some(start + timings().sequence));
        assert!(framer.expire(start + timings().escape * 2).is_empty());
        assert!(framer.expire(start + timings().sequence).is_empty());
        assert_eq!(
            framer.push(b"x", start + timings().sequence),
            vec![char('x')]
        );
    }

    #[test]
    fn a_paste_is_one_event_with_its_escapes_and_any_size() {
        assert_eq!(
            events(b"\x1b[200~one\x1b[A\x1btwo\r\n\x1b[201~x"),
            vec![Event::Paste("one\x1b[A\x1btwo\r\n".to_owned()), char('x')]
        );
        let body = "line of text\n".repeat(20_000);
        let mut bytes = PASTE_START.to_vec();
        bytes.extend_from_slice(body.as_bytes());
        bytes.extend_from_slice(PASTE_END);
        let mut framer = Framer::new(timings());
        let start = Instant::now();
        let mut events = Vec::new();
        for (index, chunk) in bytes.chunks(1000).enumerate() {
            // Slow pieces never end a paste early.
            let at = start + timings().sequence * u32::try_from(index).unwrap_or(0);
            events.extend(framer.expire(at));
            events.extend(framer.push(chunk, at));
        }
        assert_eq!(events, vec![Event::Paste(body)]);
    }

    #[test]
    fn a_paste_split_inside_its_end_marker_still_ends() {
        let bytes = b"\x1b[200~hi\x1b[201~";
        for (at, split) in split_everywhere(bytes).into_iter().enumerate() {
            assert_eq!(
                split,
                vec![Event::Paste("hi".to_owned())],
                "split at {}",
                at + 1
            );
        }
    }

    #[test]
    fn a_paste_past_the_limit_is_kept_only_to_just_over_it() {
        let mut framer = Framer::new(timings());
        let start = Instant::now();
        let chunk = vec![b'a'; 1 << 20];
        let mut events = framer.push(PASTE_START, start);
        for _ in 0..(PASTE_LIMIT >> 20) + 2 {
            events.extend(framer.push(&chunk, start));
        }
        events.extend(framer.push(PASTE_END, start));
        let [
            Incoming {
                event: Event::Paste(text),
                ..
            },
        ] = events.as_slice()
        else {
            panic!("expected one paste, got {} events", events.len());
        };
        assert_eq!(text.len(), PASTE_KEEP);
    }

    #[test]
    fn a_paste_that_never_ends_is_pasted_after_a_long_quiet() {
        let mut framer = Framer::new(timings());
        let start = Instant::now();
        assert!(framer.push(b"\x1b[200~abc", start).is_empty());
        assert!(framer.expire(start + timings().sequence).is_empty());
        assert_eq!(
            framer.expire(start + timings().paste),
            vec![Event::Paste("abc".to_owned())]
        );
        assert_eq!(framer.push(b"d", start + timings().paste), vec![char('d')]);
    }

    #[test]
    fn a_sequence_cut_short_by_another_keeps_the_other() {
        assert_eq!(
            events(b"\x1b[12\x1b[A"),
            vec![press(KeyCode::Up, KeyModifiers::NONE)]
        );
        assert_eq!(
            events(b"\x1b]11;rgb\x1b[B"),
            vec![press(KeyCode::Down, KeyModifiers::NONE)]
        );
    }

    #[test]
    fn invalid_utf8_is_dropped() {
        assert_eq!(events(b"\xffa\xc3"), vec![char('a')]);
        assert_eq!(events(b"\xc3a"), vec![char('a')]);
    }

    /// The events when `pieces` arrive this far apart, each wait run out
    /// where it would be.
    fn typed(timings: Timings, pieces: &[&[u8]], gap: Duration) -> Vec<Event> {
        let mut framer = Framer::new(timings);
        let start = Instant::now();
        let mut events = Vec::new();
        for (index, piece) in pieces.iter().enumerate() {
            let at = start + gap * u32::try_from(index).unwrap_or(0);
            events.extend(framer.expire(at));
            events.extend(framer.push(piece, at));
        }
        events.extend(framer.expire(start + Duration::from_secs(60)));
        events.into_iter().map(|incoming| incoming.event).collect()
    }

    fn alt_char(ch: char) -> Event {
        let shift = if ch.is_uppercase() {
            KeyModifiers::SHIFT
        } else {
            KeyModifiers::NONE
        };
        press(KeyCode::Char(ch), KeyModifiers::ALT | shift)
    }

    #[test]
    fn alt_with_a_string_introducer_is_a_chord_and_the_keys_after_it_arrive() {
        let hello: &[&[u8]] = &[b"\x1b_", b"h", b"e", b"l", b"l", b"o", b"\r"];
        let keys = vec![
            alt_char('_'),
            char('h'),
            char('e'),
            char('l'),
            char('l'),
            char('o'),
            press(KeyCode::Enter, KeyModifiers::NONE),
        ];
        assert_eq!(
            typed(timings(), hello, Duration::from_millis(100)),
            keys,
            "typed slowly"
        );
        assert_eq!(
            typed(timings(), hello, Duration::from_millis(5)),
            keys,
            "typed fast"
        );
        for introducer in [']', 'P', '_', '^', 'X'] {
            let chord = format!("\x1b{introducer}");
            assert_eq!(
                events(chord.as_bytes()),
                vec![alt_char(introducer)],
                "alone: {introducer}"
            );
            let mut text = chord.clone();
            text.push_str("ab");
            assert_eq!(
                events(text.as_bytes()),
                vec![alt_char(introducer), char('a'), char('b')],
                "with text: {introducer}"
            );
        }
        // Text that could begin an answer is still keys once a control byte
        // shows it is not one.
        assert_eq!(
            events(b"\x1b]12\r"),
            vec![
                alt_char(']'),
                char('1'),
                char('2'),
                press(KeyCode::Enter, KeyModifiers::NONE)
            ]
        );
        assert_eq!(
            events(b"\x1b^private\x1b\\"),
            [alt_char('^')]
                .into_iter()
                .chain("private".chars().map(char))
                .chain([alt_char('\\')])
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn an_answer_split_after_its_introducer_is_dropped_while_answers_are_expected() {
        let answer: &[&[u8]] = &[b"\x1b]", b"11;rgb:1111/2222/3333\x1b\\"];
        let gap = Duration::from_millis(200);
        // A kitty terminal sends no Alt chord as `ESC ]`.
        assert_eq!(typed(Timings::for_terminal(true), answer, gap), vec![]);
        // Any terminal, just after the probe.
        let mut framer = Framer::new(timings());
        let start = Instant::now();
        framer.expect_answers_until(start + Duration::from_secs(5));
        assert!(framer.push(answer[0], start).is_empty());
        assert!(framer.expire(start + gap).is_empty());
        assert!(framer.push(answer[1], start + gap).is_empty());
        // Later, `ESC ]` alone is Alt with `]` again.
        let later = start + Duration::from_secs(10);
        assert!(framer.push(b"\x1b]", later).is_empty());
        assert_eq!(framer.expire(later + timings().answer), vec![alt_char(']')]);
    }

    #[test]
    fn colour_answers_and_scheme_reports_come_out_as_reports() {
        let bytes: &[u8] =
            b"\x1b[?997;2nx\x1b]10;rgb:2020/2020/2020\x1b\\\x1b]11;rgb:fa/fa/f8\x07\x1b[?997;1n";
        let expected = vec![
            Report::Scheme { dark: false },
            Report::Ink(Rgb {
                r: 0x20,
                g: 0x20,
                b: 0x20,
            }),
            Report::Paper(Rgb {
                r: 0xfa,
                g: 0xfa,
                b: 0xf8,
            }),
            Report::Scheme { dark: true },
        ];
        let mut framer = Framer::new(timings());
        let start = Instant::now();
        assert_eq!(framer.push(bytes, start), vec![char('x')]);
        assert_eq!(framer.take_reports(), expected);
        assert_eq!(framer.take_reports(), vec![], "taken once");
        // Split anywhere, as they arrive over a slow link.
        for at in 1..bytes.len() {
            let mut framer = Framer::new(timings());
            framer.expect_answers_until(start + Duration::from_secs(5));
            let mut events = framer.push(&bytes[..at], start);
            events.extend(framer.push(&bytes[at..], start + Duration::from_millis(2)));
            events.extend(framer.expire(start + Duration::from_secs(60)));
            assert_eq!(events, vec![char('x')], "split at {at}");
            assert_eq!(framer.take_reports(), expected, "split at {at}");
        }
        // Other modes' reports, other colours and broken answers are
        // dropped as before.
        let mut framer = Framer::new(timings());
        let dropped = framer.push(
            b"\x1b[?997;3n\x1b[?996;1n\x1b]12;rgb:1/2/3\x07\x1b]11;rgb:zz/00/00\x07\x1b]4;1;rgb:1/2/3\x07",
            start,
        );
        assert!(dropped.is_empty(), "{dropped:?}");
        assert_eq!(framer.take_reports(), vec![]);
    }

    #[test]
    fn answers_the_client_asks_for_later_wait_as_long_as_a_sequence() {
        // Without the kitty protocol `ESC ]` alone is soon Alt with `]`;
        // once the client says answers may come, it waits for the rest.
        let expect = Expect::default();
        let mut framer = Framer::new(timings());
        let start = Instant::now();
        expect.until(start + Duration::from_secs(2));
        if let Some(until) = expect.take() {
            framer.expect_answers_until(until);
        }
        assert!(framer.push(b"\x1b]", start).is_empty());
        let gap = timings().answer + Duration::from_millis(50);
        assert!(framer.expire(start + gap).is_empty());
        assert!(framer.push(b"11;rgb:1/2/3\x1b\\", start + gap).is_empty());
        assert_eq!(framer.take_reports().len(), 1);
        assert_eq!(expect.take(), None, "taken once");
    }

    #[test]
    fn the_rest_of_an_answer_that_came_too_late_is_dropped_too() {
        let late = timings().sequence + Duration::from_millis(100);
        let cases: &[(&[&[u8]], Vec<Event>)] = &[
            (&[b"\x1b[?6", b"2;22c"], vec![]),
            (&[b"\x1b[?6", b"2;22cx"], vec![char('x')]),
            (&[b"\x1b]11;rgb:1", b"/2/3\x1b\\x"], vec![char('x')]),
            (&[b"\x1b]11;rgb:1", b"/2/3\x07"], vec![]),
            (&[b"\x1bP>|kit", b"ty(0.40.0)\x1b\\"], vec![]),
            // Keys after the dropped head are keys.
            (&[b"\x1b[?6", b"hi"], vec![char('h'), char('i')]),
            (
                &[b"\x1b]11;rgb:1", b"/2\rk"],
                vec![press(KeyCode::Enter, KeyModifiers::NONE), char('k')],
            ),
        ];
        for (pieces, expected) in cases {
            assert_eq!(
                &typed(timings(), pieces, late),
                expected,
                "{:?}",
                pieces
                    .iter()
                    .map(|piece| String::from_utf8_lossy(piece))
                    .collect::<Vec<_>>()
            );
        }
        // Long after, digits are digits again.
        let mut framer = Framer::new(timings());
        let start = Instant::now();
        framer.push(b"\x1b[?6", start);
        framer.expire(start + timings().sequence);
        assert_eq!(
            framer.push(b"2", start + timings().sequence + TAIL * 2),
            vec![char('2')]
        );
    }

    #[test]
    fn a_kitty_terminal_waits_longer_for_a_lone_escape() {
        assert!(Timings::for_terminal(true).escape > Timings::for_terminal(false).escape);
    }
}
