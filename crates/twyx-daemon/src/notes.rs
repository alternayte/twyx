//! Review notes: anchored to lines of a file at a blob, moved with the
//! diff when the file changes, or marked outdated when their lines change.

use std::path::{Component, Path, PathBuf};

use anyhow::Context;

use twyx_core::diff::move_lines;
use twyx_core::pane::PaneId;
use twyx_protocol::client::{FromDaemon, NoteDecision, NoteInfo, NoteState};

use crate::daemon::Daemon;
use crate::git;
use crate::inject::Purpose;
use crate::store::SavedNote;
use crate::worktrees::Done;

/// Where an open note is now: new blob and lines, or `None` when outdated.
pub(crate) type Moved = Vec<(u64, Option<(String, (u32, u32))>)>;

/// Where each note is in its file as it is now.
fn moved(root: &Path, notes: Vec<SavedNote>) -> Moved {
    notes
        .into_iter()
        .filter_map(|note| {
            let now = git::review::store_file(root, &note.path).ok();
            match now {
                Some(now) if now == note.blob => None,
                Some(now) => {
                    let lines = git::review::blob_hunks(root, &note.blob, &now)
                        .ok()
                        .and_then(|hunks| move_lines(note.lines.0, note.lines.1, &hunks));
                    Some((note.id, lines.map(|lines| (now, lines))))
                }
                // The file is gone.
                None => Some((note.id, None)),
            }
        })
        .collect()
}

/// A path as the review names it: relative to the worktree, and in it.
fn inside(root: &Path, path: &str) -> anyhow::Result<String> {
    let given = Path::new(path);
    let relative = given.strip_prefix(root).unwrap_or(given);
    let plain = relative
        .components()
        .filter(|part| *part != Component::CurDir)
        .collect::<PathBuf>();
    if plain.as_os_str().is_empty()
        || !plain
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
    {
        anyhow::bail!("{path} is not a file of this worktree");
    }
    Ok(plain.to_string_lossy().into_owned())
}

fn has_lines(root: &Path, path: &str, lines: (u32, u32)) -> anyhow::Result<()> {
    let text = std::fs::read(root.join(path)).with_context(|| format!("read {path}"))?;
    let breaks = text.iter().filter(|byte| **byte == b'\n').count();
    let count = breaks + usize::from(text.last().is_some_and(|last| *last != b'\n'));
    let (first, last) = lines;
    // A note on an empty file is on its line 1.
    if first == 0 || last < first || last as usize > count.max(1) {
        anyhow::bail!("{path} has no lines {first}-{last}: it has {count}");
    }
    Ok(())
}

impl Daemon {
    /// Sends a worktree's notes, with the open ones moved to the file as it
    /// is now.
    pub(crate) fn notes(&mut self, client: u64, worktree: u64) {
        let Some(path) = self
            .worktrees
            .get(&worktree)
            .map(|entry| PathBuf::from(&entry.path))
        else {
            self.refuse(client, format!("no worktree {worktree}"));
            return;
        };
        let anchored = match self.anchored_notes(worktree) {
            Ok(notes) => notes,
            Err(error) => {
                self.refuse(client, format!("{error:#}"));
                return;
            }
        };
        self.job(move || {
            let moved = moved(&path, anchored);
            Done::NotesMoved {
                client,
                worktree,
                moved,
            }
        });
    }

    /// The notes that move with their lines.
    fn anchored_notes(&self, worktree: u64) -> anyhow::Result<Vec<SavedNote>> {
        let mut notes = self.store.notes(worktree)?;
        notes.retain(|note| !matches!(note.state, NoteState::Sent | NoteState::Outdated));
        Ok(notes)
    }

    pub(crate) fn notes_moved(&mut self, client: u64, worktree: u64, moved: &Moved) {
        self.move_notes(moved);
        let notes = self.note_infos(worktree);
        self.reply(client, FromDaemon::Notes { worktree, notes });
    }

    fn move_notes(&mut self, moved: &Moved) {
        for (id, to) in moved {
            let to = to.as_ref().map(|(blob, lines)| (blob.as_str(), *lines));
            if let Err(error) = self.store.move_note(*id, to) {
                eprintln!("twyx daemon: {error:#}");
            }
        }
    }

    fn note_infos(&self, worktree: u64) -> Vec<NoteInfo> {
        self.store
            .notes(worktree)
            .unwrap_or_default()
            .into_iter()
            .filter(|note| note.state != NoteState::Dismissed)
            .map(|note| NoteInfo {
                note: note.id,
                path: note.path,
                lines: note.lines,
                body: note.body,
                state: note.state,
                agent: note.agent,
            })
            .collect()
    }

    /// The notes changed: `client` asked for it, and every review that is
    /// open shows it.
    fn notes_changed(&self, client: u64, worktree: u64) {
        let notes = self.note_infos(worktree);
        for (id, each) in &self.clients {
            if each.interactive || *id == client {
                self.post(
                    &each.out,
                    FromDaemon::Notes {
                        worktree,
                        notes: notes.clone(),
                    },
                );
            }
        }
    }

    /// Keeps, edits or dismisses an agent's proposed note.
    pub(crate) fn decide_note(&mut self, client: u64, note: u64, decision: &NoteDecision) {
        if self.refuse_agent(client, "a decision on a note") {
            return;
        }
        if matches!(decision, NoteDecision::Edit(body) if body.trim().is_empty()) {
            self.refuse(client, "a note needs a text".to_owned());
            return;
        }
        match self.store.decide_note(note, decision) {
            Ok(Some(worktree)) => self.notes_changed(client, worktree),
            Ok(None) => self.refuse(client, format!("note {note} is not a proposed note")),
            Err(error) => self.refuse(client, format!("{error:#}")),
        }
    }

    pub(crate) fn add_note(
        &mut self,
        client: u64,
        worktree: u64,
        path: String,
        lines: (u32, u32),
        body: String,
    ) {
        if body.trim().is_empty() {
            self.refuse(client, "a note needs a text".to_owned());
            return;
        }
        let Some((root, name, base_branch)) = self.review_place(worktree) else {
            self.refuse(client, format!("no worktree {worktree}"));
            return;
        };
        let anchored = match self.anchored_notes(worktree) {
            Ok(notes) => notes,
            Err(error) => {
                self.refuse(client, format!("{error:#}"));
                return;
            }
        };
        // Whoever writes from an agent's pane is that agent.
        let (pane, agent) = self.agent_behind(client).unzip();
        self.review_job(
            worktree,
            Box::new(move || {
                let note = (|| {
                    let path = inside(&root, &path)?;
                    has_lines(&root, &path, lines)?;
                    // The user finds a finding by its file in the review.
                    if agent.is_some()
                        && !git::review::state(&root, &name, base_branch.as_deref())?
                            .changed()
                            .contains(&path)
                    {
                        anyhow::bail!(
                            "{path} has no change since the base; leave the note on a changed file"
                        );
                    }
                    Ok(SavedNote {
                        id: 0,
                        blob: git::review::store_file(&root, &path)?,
                        path,
                        lines,
                        body: body.trim().to_owned(),
                        state: NoteState::Open,
                        agent,
                    })
                })();
                Done::NoteAnchored {
                    client,
                    worktree,
                    pane,
                    moved: moved(&root, anchored),
                    note: note.map_err(|error| format!("{error:#}")),
                }
            }),
        );
    }

    pub(crate) fn note_anchored(
        &mut self,
        client: u64,
        worktree: u64,
        pane: Option<PaneId>,
        moved: &Moved,
        note: Result<SavedNote, String>,
    ) {
        self.move_notes(moved);
        match note.map(|note| self.store.add_note(worktree, &note)) {
            Ok(Ok(note)) => {
                if let Some(pane) = pane {
                    self.found(pane, note);
                }
                self.notes_changed(client, worktree);
            }
            Ok(Err(error)) => self.refuse(client, format!("{error:#}")),
            Err(reason) => self.refuse(client, reason),
        }
    }

    /// Sends the open notes, as one Markdown text, to an agent pane.
    pub(crate) fn send_notes(&mut self, client: u64, worktree: u64, pane: PaneId) {
        let notes: Vec<SavedNote> = self
            .store
            .notes(worktree)
            .unwrap_or_default()
            .into_iter()
            .filter(|note| note.state == NoteState::Open)
            .collect();
        if notes.is_empty() {
            self.refuse(client, "no open notes to send".to_owned());
            return;
        }
        let mut text = String::from("Review notes:\n");
        for note in &notes {
            let lines = if note.lines.0 == note.lines.1 {
                format!("line {}", note.lines.0)
            } else {
                format!("lines {}-{}", note.lines.0, note.lines.1)
            };
            text.push_str(&format!("\n- `{}` {lines}: {}", note.path, note.body));
        }
        let ids = notes.iter().map(|note| note.id).collect();
        self.inject(client, pane, text, Purpose::Notes(ids));
    }

    pub(crate) fn notes_sent(&mut self, ids: &[u64]) {
        if let Err(error) = self.store.notes_sent(ids) {
            eprintln!("twyx daemon: {error:#}");
        }
    }
}
