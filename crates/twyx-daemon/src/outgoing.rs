//! A client's outgoing messages.
//!
//! One thread takes each message as the daemon sends it and queues it, and
//! another writes the queue to the socket, so a client that reads slowly or
//! not at all never holds up the daemon and never makes it buffer without
//! end. Screens are coalesced: past a budget, the client's queued frames
//! are dropped, and each pane they belonged to is sent whole once the client
//! catches up. A client that cannot be written to is shut down, so its
//! reader ends, the daemon forgets it, and the client sees the end and
//! reconnects.

use std::collections::{BTreeSet, VecDeque};
use std::io::BufWriter;
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread;
use std::time::Instant;

use twyx_core::pane::PaneId;
use twyx_core::tuning;
use twyx_protocol::client::FromDaemon;
use twyx_protocol::wire;

use crate::daemon::Event;

/// What the daemon can see of a client's writer.
#[derive(Debug, Clone)]
pub(crate) struct Watch(Arc<Shared>);

#[derive(Debug)]
struct Shared {
    queue: Mutex<Queue>,
    ready: Condvar,
}

impl Watch {
    /// Whether a write to the client has blocked for longer than
    /// [`tuning::CLIENT_STALL`]: the client stopped reading.
    pub(crate) fn stalled(&self) -> bool {
        lock(&self.0.queue)
            .writing
            .is_some_and(|since| since.elapsed() >= tuning::CLIENT_STALL)
    }
}

fn lock(queue: &Mutex<Queue>) -> MutexGuard<'_, Queue> {
    queue
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Starts the threads that write to `stream`, and returns the sender the
/// daemon posts to.
pub(crate) fn spawn(
    stream: UnixStream,
    client: u64,
    events: Sender<Event>,
) -> std::io::Result<(Sender<FromDaemon>, Watch)> {
    let shared = Arc::new(Shared {
        queue: Mutex::new(Queue::default()),
        ready: Condvar::new(),
    });
    let (out, posted) = mpsc::channel::<FromDaemon>();
    let ender = stream.try_clone()?;

    let taker = Arc::clone(&shared);
    let taker_end = ender.try_clone()?;
    thread::Builder::new()
        .name(format!("twyx-client-queue-{client}"))
        .spawn(move || {
            for message in posted {
                let mut queue = lock(&taker.queue);
                if queue.dead {
                    continue;
                }
                if !queue.push(message) {
                    eprintln!("twyx daemon: client {client} stopped reading; dropping it");
                    queue.dead = true;
                    queue.messages.clear();
                    let _ = taker_end.shutdown(Shutdown::Both);
                }
                taker.ready.notify_one();
            }
            lock(&taker.queue).closed = true;
            taker.ready.notify_one();
        })?;

    let writer_shared = Arc::clone(&shared);
    thread::Builder::new()
        .name(format!("twyx-client-out-{client}"))
        .spawn(move || write_queue(&writer_shared, stream, &ender, client, &events))?;

    Ok((out, Watch(shared)))
}

/// What the writer does next.
enum Step {
    Write(Box<FromDaemon>),
    /// Ask the daemon to send these panes whole.
    Resync(Vec<PaneId>),
}

fn write_queue(
    shared: &Shared,
    stream: UnixStream,
    ender: &UnixStream,
    client: u64,
    events: &Sender<Event>,
) {
    let mut writer = BufWriter::new(stream);
    loop {
        let step = {
            let mut queue = lock(&shared.queue);
            loop {
                if queue.dead {
                    return;
                }
                if let Some(step) = queue.next() {
                    break step;
                }
                if queue.closed {
                    return;
                }
                queue = shared
                    .ready
                    .wait(queue)
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
            }
        };
        match step {
            Step::Write(message) => {
                // A message too large to send is left out; the connection
                // stays good.
                let framed = match wire::encode(&*message) {
                    Ok(framed) => framed,
                    Err(error) => {
                        eprintln!("twyx daemon: a message to client {client}: {error:#}");
                        continue;
                    }
                };
                // Only a write that blocks counts toward a stall.
                lock(&shared.queue).writing = Some(Instant::now());
                let written = wire::write_encoded(&mut writer, &framed);
                let mut queue = lock(&shared.queue);
                queue.writing = None;
                if written.is_err() {
                    // The reader sees the end too, and the daemon forgets
                    // the client and releases its lease.
                    queue.dead = true;
                    queue.messages.clear();
                    let _ = ender.shutdown(Shutdown::Both);
                    return;
                }
            }
            Step::Resync(panes) => {
                if events.send(Event::Resync { client, panes }).is_err() {
                    return;
                }
            }
        }
    }
}

/// The messages waiting for one client.
#[derive(Debug, Default)]
struct Queue {
    messages: VecDeque<FromDaemon>,
    /// The bytes of queued frame and snapshot bodies.
    screen_bytes: usize,
    /// How many frames and snapshots are queued.
    screens: usize,
    /// Panes whose frames were dropped. Their frames are dropped until a
    /// snapshot of the pane comes.
    stale: BTreeSet<u64>,
    /// The stale panes the daemon was asked to send whole.
    asked: BTreeSet<u64>,
    /// When the write in progress started.
    writing: Option<Instant>,
    /// The daemon let go of the client.
    closed: bool,
    /// The client is being dropped.
    dead: bool,
}

impl Queue {
    /// Queues a message. False when the client is so far behind that it
    /// must be dropped.
    fn push(&mut self, message: FromDaemon) -> bool {
        match message {
            FromDaemon::Frame { pane, .. } if self.stale.contains(&pane) => {}
            FromDaemon::Frame { ref body, .. } => {
                self.screen_bytes += body.len();
                self.screens += 1;
                self.messages.push_back(message);
                // Many small frames are coalesced as a few large ones are,
                // so a pane that ticks fast never counts against the cap on
                // other messages.
                if self.screen_bytes > tuning::CLIENT_SCREEN_BYTES
                    || self.screens > tuning::CLIENT_QUEUE_MESSAGES
                {
                    self.drop_frames();
                }
            }
            FromDaemon::Snapshot { pane, ref body, .. } => {
                // A whole screen makes every earlier one of the pane moot.
                self.drop_screens(pane);
                self.stale.remove(&pane);
                self.asked.remove(&pane);
                self.screen_bytes += body.len();
                self.screens += 1;
                self.messages.push_back(message);
            }
            // Messages that carry their whole state replace a queued one of
            // the same kind, where it stands.
            FromDaemon::Overview(_) | FromDaemon::Inbox(_) | FromDaemon::Pane(_) => {
                match self
                    .messages
                    .iter_mut()
                    .find(|queued| same(queued, &message))
                {
                    Some(queued) => *queued = message,
                    None => self.messages.push_back(message),
                }
            }
            message => self.messages.push_back(message),
        }
        self.messages.len() - self.screens <= tuning::CLIENT_QUEUE_MESSAGES
    }

    /// Drops every queued frame, and marks its pane stale.
    fn drop_frames(&mut self) {
        let mut stale = Vec::new();
        self.messages.retain(|message| match message {
            FromDaemon::Frame { pane, .. } => {
                stale.push(*pane);
                false
            }
            _ => true,
        });
        self.stale.extend(stale);
        self.count_screens();
    }

    fn drop_screens(&mut self, pane: u64) {
        self.messages.retain(|message| {
            !matches!(
                message,
                FromDaemon::Frame { pane: queued, .. } | FromDaemon::Snapshot { pane: queued, .. }
                    if *queued == pane
            )
        });
        self.count_screens();
    }

    fn count_screens(&mut self) {
        (self.screens, self.screen_bytes) = self
            .messages
            .iter()
            .filter_map(|message| match message {
                FromDaemon::Frame { body, .. } | FromDaemon::Snapshot { body, .. } => {
                    Some(body.len())
                }
                _ => None,
            })
            .fold((0, 0), |(count, bytes), len| (count + 1, bytes + len));
    }

    /// The next message to write, or the stale panes to ask for once the
    /// queue is empty.
    fn next(&mut self) -> Option<Step> {
        if let Some(message) = self.messages.pop_front() {
            if let FromDaemon::Frame { body, .. } | FromDaemon::Snapshot { body, .. } = &message {
                self.screen_bytes = self.screen_bytes.saturating_sub(body.len());
                self.screens = self.screens.saturating_sub(1);
            }
            return Some(Step::Write(Box::new(message)));
        }
        let ask: Vec<u64> = self.stale.difference(&self.asked).copied().collect();
        if ask.is_empty() {
            return None;
        }
        self.asked.extend(ask.iter().copied());
        Some(Step::Resync(
            ask.into_iter().map(PaneId::from_raw).collect(),
        ))
    }
}

/// Whether two messages carry the whole state of the same thing.
fn same(queued: &FromDaemon, new: &FromDaemon) -> bool {
    match (queued, new) {
        (FromDaemon::Overview(_), FromDaemon::Overview(_))
        | (FromDaemon::Inbox(_), FromDaemon::Inbox(_)) => true,
        (FromDaemon::Pane(queued), FromDaemon::Pane(new)) => queued.pane == new.pane,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(pane: u64, bytes: usize) -> FromDaemon {
        FromDaemon::Frame {
            pane,
            seq: 0,
            body: vec![0; bytes],
        }
    }

    fn snapshot(pane: u64) -> FromDaemon {
        FromDaemon::Snapshot {
            pane,
            seq: 0,
            body: vec![1; 10],
        }
    }

    fn writes(queue: &mut Queue) -> Vec<FromDaemon> {
        let mut written = Vec::new();
        while !queue.messages.is_empty() {
            if let Some(Step::Write(message)) = queue.next() {
                written.push(*message);
            }
        }
        written
    }

    #[test]
    fn a_client_behind_on_frames_gets_the_pane_whole_when_it_catches_up() {
        let mut queue = Queue::default();
        let chunk = tuning::CLIENT_SCREEN_BYTES / 4;
        assert!(queue.push(frame(1, chunk)));
        assert!(queue.push(FromDaemon::Synced { token: 7 }));
        for _ in 0..4 {
            assert!(queue.push(frame(1, chunk)));
        }
        // Frames of a stale pane are dropped until its snapshot.
        assert!(queue.push(frame(1, 10)));
        assert_eq!(writes(&mut queue), vec![FromDaemon::Synced { token: 7 }]);
        match queue.next() {
            Some(Step::Resync(panes)) => assert_eq!(panes, vec![PaneId::from_raw(1)]),
            _ => panic!("the pane was not asked for again"),
        }
        assert!(queue.next().is_none(), "a pane is asked for once");
        assert!(queue.push(frame(1, 10)));
        assert!(queue.push(snapshot(1)));
        assert!(queue.push(frame(1, 10)));
        assert_eq!(writes(&mut queue), vec![snapshot(1), frame(1, 10)]);
    }

    #[test]
    fn a_snapshot_replaces_the_queued_screens_of_its_pane_only() {
        let mut queue = Queue::default();
        queue.push(frame(1, 10));
        queue.push(frame(2, 10));
        queue.push(snapshot(1));
        assert_eq!(writes(&mut queue), vec![frame(2, 10), snapshot(1)]);
        assert_eq!(queue.screen_bytes, 0);
    }

    #[test]
    fn whole_state_messages_replace_the_queued_one_where_it_stands() {
        let mut queue = Queue::default();
        queue.push(FromDaemon::Inbox(Vec::new()));
        queue.push(FromDaemon::Synced { token: 1 });
        queue.push(FromDaemon::Inbox(Vec::new()));
        queue.push(FromDaemon::PaneClosed { pane: 3 });
        assert_eq!(
            writes(&mut queue),
            vec![
                FromDaemon::Inbox(Vec::new()),
                FromDaemon::Synced { token: 1 },
                FromDaemon::PaneClosed { pane: 3 },
            ]
        );
    }

    #[test]
    fn a_message_too_large_to_send_neither_stalls_nor_ends_the_client() {
        let (ours, theirs) = UnixStream::pair().expect("a socket pair");
        let (events, _inbound) = mpsc::channel();
        let (out, watch) = spawn(ours, 1, events).expect("the client threads");
        let text = "x".repeat(tuning::MAX_MESSAGE_BYTES + 1);
        out.send(FromDaemon::Clipboard { pane: 1, text })
            .expect("posted");
        out.send(FromDaemon::Synced { token: 9 }).expect("posted");
        let mut reader = std::io::BufReader::new(theirs);
        let next = wire::read::<FromDaemon>(&mut reader).expect("a message");
        assert_eq!(next, Some(FromDaemon::Synced { token: 9 }));
        thread::sleep(tuning::CLIENT_STALL + std::time::Duration::from_millis(100));
        assert!(!watch.stalled(), "an idle client counted as stalled");
    }

    #[test]
    fn a_flood_of_small_frames_is_coalesced_and_never_drops_the_client() {
        let mut queue = Queue::default();
        for _ in 0..3 * tuning::CLIENT_QUEUE_MESSAGES {
            assert!(queue.push(frame(1, 60)), "the client was dropped");
        }
        assert!(queue.messages.len() <= tuning::CLIENT_QUEUE_MESSAGES);
        assert!(queue.stale.contains(&1));
        writes(&mut queue);
        match queue.next() {
            Some(Step::Resync(panes)) => assert_eq!(panes, vec![PaneId::from_raw(1)]),
            _ => panic!("the pane was not asked for again"),
        }
        // Other messages still have their own cap.
        for token in 0..tuning::CLIENT_QUEUE_MESSAGES as u64 {
            assert!(queue.push(FromDaemon::Synced { token }));
        }
        assert!(queue.push(snapshot(1)));
        assert!(!queue.push(FromDaemon::Synced { token: 0 }));
    }

    #[test]
    fn a_client_that_never_reads_is_dropped_past_the_message_cap() {
        let mut queue = Queue::default();
        let mut kept = true;
        for token in 0..=tuning::CLIENT_QUEUE_MESSAGES as u64 {
            kept = queue.push(FromDaemon::Synced { token });
        }
        assert!(!kept);
    }
}
