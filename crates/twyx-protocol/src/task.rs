//! The new task form of both clients: a name, what the task starts from, the
//! agents and the prompt. The `from` field takes a ref, or an issue or a pull
//! request by number or URL, and lists the open ones of the repository.
//!
//! An issue fills the name and the prompt. The whole prompt shows under the
//! fields, and the task starts only once its end was on screen: its text can
//! come from a stranger, and it steers an agent.

use twyx_core::keys::{Chord, Key};
use twyx_core::task::{Item, Kind, reference};
use twyx_core::text;

use crate::client::{FromDaemon, TaskItem, ToDaemon};
use crate::dialog::{Answer, Purpose};
use crate::field::{Edit, Field};

const NAME: usize = 0;
const FROM: usize = 1;
const AGENTS: usize = 2;
const COUNT: usize = 3;
const PROMPT: usize = 4;

/// What GitHub said of the open items.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Open {
    NotAsked,
    Reading,
    Items(Vec<Item>),
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskForm {
    workspace: u64,
    /// Name, from, agents, count, prompt.
    fields: Vec<(String, Field)>,
    at: usize,
    open: Open,
    /// The chosen row of the open items that match.
    chosen: Option<usize>,
    /// The number or URL being read.
    reading: Option<String>,
    item: Option<Item>,
    /// The user named the item by its number alone.
    numbered: bool,
    /// The name and prompt the item filled in.
    filled: (String, String),
    error: Option<String>,
    /// The columns and rows under the fields.
    room: (usize, usize),
    /// The first row of the prompt on screen, and whether its last row was.
    top: usize,
    seen: bool,
}

/// A line under a form's fields.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Below {
    pub text: String,
    pub selected: bool,
}

impl TaskForm {
    pub fn new(workspace: u64, default_agent: Option<&str>) -> Self {
        let field = |label: &str, value| (label.to_owned(), value);
        Self {
            workspace,
            fields: vec![
                field("name", Field::new()),
                field("from", Field::new()),
                field("agents", Field::filled(default_agent.unwrap_or("shell"))),
                field("count", Field::filled("1")),
                field("prompt", Field::new()),
            ],
            at: PROMPT,
            open: Open::NotAsked,
            chosen: None,
            reading: None,
            item: None,
            numbered: false,
            filled: Default::default(),
            error: None,
            room: (66, 9),
            top: 0,
            seen: true,
        }
    }

    fn text(&self, field: usize) -> &str {
        self.fields
            .get(field)
            .map_or("", |(_, value)| value.as_str())
    }

    fn set(&mut self, field: usize, value: Field) {
        if let Some((_, entry)) = self.fields.get_mut(field) {
            *entry = value;
        }
    }

    /// The columns and rows a client has under the fields.
    pub fn fit(&mut self, cols: usize, rows: usize) {
        let room = (cols.max(10), rows.clamp(2, 12));
        if self.room != room {
            self.room = room;
            self.look(self.top);
        }
    }

    pub fn fields(&self) -> &[(String, Field)] {
        &self.fields
    }

    pub fn at(&self) -> usize {
        self.at
    }

    /// The open items that `from` can mean, as typed so far.
    fn matching(&self) -> Vec<&Item> {
        let Open::Items(items) = &self.open else {
            return Vec::new();
        };
        let typed = self.text(FROM).trim().to_lowercase();
        let number = typed.trim_start_matches('#');
        items
            .iter()
            .filter(|item| {
                item.number.to_string().starts_with(number)
                    || item.title.to_lowercase().contains(&typed)
            })
            .collect()
    }

    /// The prompt in rows of the room, all of it.
    fn prompt_rows(&self) -> Vec<String> {
        wrap(self.text(PROMPT), self.room.0)
    }

    /// Whether the prompt shows under the fields: one line shows in its own.
    fn previews(&self) -> bool {
        self.item.is_some() || self.text(PROMPT).contains('\n')
    }

    /// Shows the prompt from row `top`, or its last rows.
    fn look(&mut self, top: usize) {
        let rows = self.prompt_rows().len();
        let last = rows.saturating_sub(self.room.1);
        self.top = top.min(last);
        self.seen |= self.top == last;
    }

    fn prompt_changed(&mut self) {
        self.seen = !self.previews();
        self.look(0);
    }

    /// The lines under the fields: what `from` can be while it is typed in,
    /// else the whole prompt.
    pub fn below(&self) -> Vec<Below> {
        let line = |text: String| Below {
            text,
            selected: false,
        };
        let mut lines: Vec<Below> = self.error.iter().cloned().map(line).collect();
        if let Some(reading) = &self.reading {
            lines.push(line(format!("reading {reading}")));
            return lines;
        }
        if self.at == FROM && self.item.is_none() {
            match &self.open {
                Open::NotAsked => {}
                Open::Reading => {
                    lines.push(line("reading the open issues and pull requests".to_owned()));
                }
                Open::Failed(reason) => lines.push(line(text::visible(reason))),
                Open::Items(_) => {
                    let found = self.matching();
                    if found.is_empty() {
                        lines.push(line("no open issue or pull request matches".to_owned()));
                    }
                    let skip = self
                        .chosen
                        .map_or(0, |chosen| (chosen + 1).saturating_sub(self.room.1));
                    lines.extend(found.iter().enumerate().skip(skip).take(self.room.1).map(
                        |(number, item)| Below {
                            text: text::cut(
                                &format!(
                                    "#{} {} {}",
                                    item.number,
                                    match item.kind {
                                        Kind::Issue => "issue",
                                        Kind::Pull => "pr   ",
                                    },
                                    text::honest(&item.title)
                                ),
                                self.room.0,
                            ),
                            selected: Some(number) == self.chosen,
                        },
                    ));
                }
            }
            return lines;
        }
        if let Some(item) = self.item.as_ref().filter(|item| item.kind == Kind::Pull) {
            lines.push(line(text::cut(
                &format!(
                    "pull request #{}: {}",
                    item.number,
                    text::honest(&item.title)
                ),
                self.room.0,
            )));
        }
        if self.previews() {
            let rows = self.prompt_rows();
            let total = rows.len();
            if total > self.room.1 {
                lines.push(line(format!(
                    "the whole prompt, rows {}-{} of {total}: pageup, pagedown",
                    self.top + 1,
                    (self.top + self.room.1).min(total)
                )));
            } else if total > 0 {
                lines.push(line("the whole prompt:".to_owned()));
            }
            lines.extend(rows.into_iter().skip(self.top).take(self.room.1).map(line));
        }
        lines
    }

    /// What enter does now.
    pub fn enter(&self) -> &'static str {
        if self.at == FROM && self.item.is_none() && self.wanted().is_some() {
            "take"
        } else if self.previews() && !self.seen {
            "read on"
        } else {
            "start"
        }
    }

    /// The item `from` names that is not read yet.
    fn wanted(&self) -> Option<String> {
        if self.item.is_some() {
            return None;
        }
        if self.at == FROM
            && let Some(item) = self.chosen.and_then(|chosen| {
                let found = self.matching();
                found.get(chosen).map(|item| item.url.clone())
            })
        {
            return Some(item);
        }
        let typed = self.text(FROM).trim();
        reference(typed).map(|_| typed.to_owned())
    }

    fn take(&mut self) -> Option<Answer> {
        let reference = self.wanted()?;
        if self.reading.as_ref() == Some(&reference) {
            return Some(Answer::Stay);
        }
        self.error = None;
        self.reading = Some(reference.clone());
        Some(Answer::Ask(ToDaemon::TaskItem {
            workspace: self.workspace,
            reference,
        }))
    }

    /// Moves to a field. Leaving `from` takes the item it names; entering
    /// it reads the open ones.
    fn go(&mut self, at: usize) -> Answer {
        let taken = (self.at == FROM).then(|| self.take()).flatten();
        self.at = at;
        self.chosen = None;
        if let Some(answer) = taken {
            return answer;
        }
        if at == FROM && matches!(self.open, Open::NotAsked | Open::Failed(_)) {
            self.open = Open::Reading;
            return Answer::Ask(ToDaemon::TaskItems {
                workspace: self.workspace,
            });
        }
        Answer::Stay
    }

    pub fn key(&mut self, chord: Chord) -> Answer {
        let count = self.fields.len();
        let picks = self.at == FROM && self.item.is_none() && self.reading.is_none();
        let found = if picks { self.matching().len() } else { 0 };
        match chord.key {
            Key::Escape => return Answer::Close,
            Key::Enter => return self.submit(),
            Key::PageDown => self.look(self.top + self.room.1.saturating_sub(1)),
            Key::PageUp => self.look(self.top.saturating_sub(self.room.1.saturating_sub(1))),
            Key::Down if found > 0 => {
                self.chosen = Some(self.chosen.map_or(0, |at| (at + 1).min(found - 1)));
            }
            Key::Up if self.chosen.is_some() => {
                self.chosen = self.chosen.and_then(|at| at.checked_sub(1));
            }
            Key::Tab if !chord.shift => return self.go((self.at + 1) % count),
            Key::Down => return self.go((self.at + 1) % count),
            Key::Tab | Key::Up => return self.go((self.at + count - 1) % count),
            _ => {
                if self.keeps(self.at) {
                    return Answer::Stay;
                }
                if let Some((_, field)) = self.fields.get_mut(self.at)
                    && field.key(chord) == Edit::Changed
                {
                    self.changed();
                }
            }
        }
        Answer::Stay
    }

    /// A pull request's name is its branch.
    fn keeps(&self, field: usize) -> bool {
        field == NAME
            && self
                .item
                .as_ref()
                .is_some_and(|item| item.kind == Kind::Pull)
    }

    pub fn paste(&mut self, pasted: &str) {
        if self.keeps(self.at) {
            return;
        }
        if let Some((_, field)) = self.fields.get_mut(self.at)
            && field.paste(pasted) == Edit::Changed
        {
            self.changed();
        }
    }

    fn changed(&mut self) {
        self.error = None;
        match self.at {
            FROM => {
                self.chosen = None;
                self.reading = None;
                self.let_go();
            }
            PROMPT => self.prompt_changed(),
            _ => {}
        }
    }

    /// The task is about the item no more: what it filled in goes, unless
    /// the user changed it.
    fn let_go(&mut self) {
        if self.item.take().is_none() {
            return;
        }
        let (name, prompt) = std::mem::take(&mut self.filled);
        for (field, filled) in [(NAME, name), (PROMPT, prompt)] {
            if !filled.is_empty() && self.text(field) == filled {
                self.set(field, Field::new());
            }
        }
        self.prompt_changed();
    }

    /// Takes what the daemon read for this form.
    pub fn hear(&mut self, message: &FromDaemon) {
        match message {
            FromDaemon::TaskItems { workspace, items } if *workspace == self.workspace => {
                self.open = match items {
                    Ok(items) => Open::Items(items.clone()),
                    Err(reason) => Open::Failed(reason.clone()),
                };
            }
            FromDaemon::TaskItem { reference, item }
                if self.reading.as_ref() == Some(reference) =>
            {
                self.reading = None;
                self.numbered = twyx_core::task::reference(reference)
                    .is_some_and(|asked| asked.repository.is_none());
                match item {
                    Ok(item) => self.fill((**item).clone()),
                    Err(reason) => self.error = Some(text::visible(reason)),
                }
            }
            _ => {}
        }
    }

    fn fill(&mut self, item: Item) {
        self.set(FROM, Field::with(format!("#{}", item.number)));
        self.chosen = None;
        let name = match (&item.kind, &item.branch) {
            (Kind::Pull, Some(branch)) => branch.clone(),
            _ => item.name(),
        };
        if item.kind == Kind::Pull || self.text(NAME).trim().is_empty() {
            self.set(NAME, Field::with(name.clone()));
            self.filled.0 = name;
        }
        if item.kind == Kind::Issue {
            let prompt = item.prompt(self.text(PROMPT));
            self.set(PROMPT, Field::with(prompt.clone()));
            self.filled.1 = prompt;
        }
        self.item = Some(item);
        self.prompt_changed();
    }

    fn submit(&mut self) -> Answer {
        if self.reading.is_some() {
            return Answer::Stay;
        }
        if let Some(answer) = self.take() {
            return answer;
        }
        if self.previews() && !self.seen {
            self.look(self.top + self.room.1.saturating_sub(1));
            return Answer::Stay;
        }
        let item = self.item.as_ref().map(|item| match item.kind {
            Kind::Issue => {
                // A URL names an issue of another repository.
                let here = self.numbered || self.listed(item);
                TaskItem::Issue(if here {
                    item.number.to_string()
                } else {
                    item.url.clone()
                })
            }
            Kind::Pull => TaskItem::Pull(item.url.clone()),
        });
        if matches!(item, Some(TaskItem::Pull(_)))
            && (self.text(COUNT).trim().parse().unwrap_or(1) > 1 || self.text(AGENTS).contains(','))
        {
            self.error =
                Some("a pull request's branch can be in one worktree: use one agent".to_owned());
            return Answer::Stay;
        }
        Answer::Submitted {
            purpose: Purpose::NewTask {
                workspace: self.workspace,
                item,
            },
            values: self
                .fields
                .iter()
                .map(|(_, value)| value.as_str().trim().to_owned())
                .collect(),
        }
    }

    /// Whether the item's repository is the listed one.
    fn listed(&self, item: &Item) -> bool {
        let repository = |url: &str| reference(url).and_then(|found| found.repository);
        match &self.open {
            Open::Items(items) => items
                .first()
                .is_some_and(|first| repository(&first.url) == repository(&item.url)),
            _ => false,
        }
    }
}

/// `text` in rows of at most `room` cells, broken at blanks where there are
/// any. Only blanks at a row's end are left out.
fn wrap(text: &str, room: usize) -> Vec<String> {
    let mut rows = Vec::new();
    for line in text.lines() {
        let mut row = String::new();
        let mut used = 0;
        for word in line.split_inclusive(' ') {
            if used > 0 && used + text::width(word.trim_end()) > room {
                rows.push(std::mem::take(&mut row));
                used = 0;
            }
            for ch in word.chars() {
                let ch = if ch == '\t' { ' ' } else { ch };
                let cells = text::width(ch.encode_utf8(&mut [0; 4]));
                // A blank past the last cell shows nothing.
                if used + cells > room && ch == ' ' {
                    continue;
                }
                if used + cells > room {
                    rows.push(std::mem::take(&mut row));
                    used = 0;
                }
                row.push(ch);
                used += cells;
            }
        }
        rows.push(row);
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(number: u64, kind: Kind, title: &str, body: &str) -> Item {
        let path = if kind == Kind::Pull { "pull" } else { "issues" };
        Item {
            kind,
            number,
            title: title.to_owned(),
            url: format!("https://github.com/o/r/{path}/{number}"),
            body: body.to_owned(),
            branch: (kind == Kind::Pull).then(|| "topic".to_owned()),
            fork: false,
        }
    }

    fn typed(form: &mut TaskForm, text: &str) {
        for ch in text.chars() {
            form.key(Chord::plain(Key::Char(ch)));
        }
    }

    fn press(form: &mut TaskForm, key: Key) -> Answer {
        form.key(Chord::plain(key))
    }

    /// A form whose `from` field lists an issue and a pull request.
    fn listed(body: &str) -> (TaskForm, Item) {
        let mut form = TaskForm::new(3, Some("claude"));
        form.fit(40, 4);
        typed(&mut form, "Be brief.");
        press(&mut form, Key::Up);
        press(&mut form, Key::Up);
        assert_eq!(
            press(&mut form, Key::Up),
            Answer::Ask(ToDaemon::TaskItems { workspace: 3 })
        );
        let issue = item(42, Kind::Issue, "Fix login", body);
        form.hear(&FromDaemon::TaskItems {
            workspace: 3,
            items: Ok(vec![item(57, Kind::Pull, "Topic", ""), issue.clone()]),
        });
        (form, issue)
    }

    #[test]
    fn an_issue_fills_the_form_and_starts_only_once_its_whole_prompt_was_shown() {
        let (mut form, issue) = listed(&"word \n".repeat(20));
        typed(&mut form, "log");
        press(&mut form, Key::Down);
        assert_eq!(form.enter(), "take");
        assert_eq!(
            press(&mut form, Key::Enter),
            Answer::Ask(ToDaemon::TaskItem {
                workspace: 3,
                reference: issue.url.clone(),
            })
        );
        assert_eq!(press(&mut form, Key::Enter), Answer::Stay, "still reading");
        form.hear(&FromDaemon::TaskItem {
            reference: issue.url.clone(),
            item: Ok(Box::new(issue.clone())),
        });
        let mut shown: Vec<String> = Vec::new();
        let mut presses = 0;
        let answer = loop {
            for line in form.below().into_iter().skip(1) {
                if !shown.contains(&line.text) {
                    shown.push(line.text);
                }
            }
            match press(&mut form, Key::Enter) {
                Answer::Stay => presses += 1,
                answer => break answer,
            }
            assert!(presses < 30);
        };
        assert!(presses > 3, "enter pages through the prompt first");
        for part in ["Be brief.", "GitHub issue #42: Fix login", "word "] {
            assert!(shown.iter().any(|row| row == part), "{part} in {shown:?}");
        }
        let Answer::Submitted { purpose, values } = answer else {
            panic!("{answer:?}")
        };
        assert_eq!(
            purpose,
            Purpose::NewTask {
                workspace: 3,
                item: Some(TaskItem::Issue("42".to_owned())),
            }
        );
        assert_eq!(values[NAME], "42 Fix login");
        assert_eq!(values[PROMPT], issue.prompt("Be brief.").trim());
    }

    #[test]
    fn a_pull_request_keeps_its_branch_and_takes_one_agent() {
        let (mut form, _) = listed("");
        typed(&mut form, "57");
        assert!(matches!(press(&mut form, Key::Tab), Answer::Ask(_)));
        form.hear(&FromDaemon::TaskItem {
            reference: "57".to_owned(),
            item: Ok(Box::new(item(57, Kind::Pull, "Topic", "text"))),
        });
        press(&mut form, Key::Tab);
        typed(&mut form, "2");
        assert_eq!(press(&mut form, Key::Enter), Answer::Stay);
        assert!(form.below()[0].text.contains("one worktree"));
        typed(&mut form, "\u{8}");
        press(&mut form, Key::Backspace);
        press(&mut form, Key::Backspace);
        let answer = press(&mut form, Key::Enter);
        let Answer::Submitted { purpose, values } = answer else {
            panic!("{answer:?}")
        };
        assert!(matches!(
            purpose,
            Purpose::NewTask {
                item: Some(TaskItem::Pull(_)),
                ..
            }
        ));
        assert_eq!((&*values[NAME], &*values[PROMPT]), ("topic", "Be brief."));
        // Another start: what the pull request filled in goes.
        while form.at() != FROM {
            press(&mut form, Key::Tab);
        }
        typed(&mut form, "x");
        assert_eq!(form.text(NAME), "");
        assert_eq!(form.text(PROMPT), "Be brief.");
    }
}
