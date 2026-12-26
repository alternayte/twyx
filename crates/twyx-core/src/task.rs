//! New tasks: which agent each new worktree gets, and the GitHub issue or
//! pull request a task starts from.

use serde::{Deserialize, Serialize};

use crate::text;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kind {
    Issue,
    Pull,
}

impl Kind {
    pub fn word(self) -> &'static str {
        match self {
            Kind::Issue => "issue",
            Kind::Pull => "pull request",
        }
    }
}

/// An issue or a pull request, as GitHub has it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Item {
    pub kind: Kind,
    pub number: u64,
    pub title: String,
    pub url: String,
    /// Empty in a list.
    pub body: String,
    /// The branch of a pull request.
    pub branch: Option<String>,
    /// A pull request from another repository.
    pub fork: bool,
}

impl Item {
    /// The task name an issue gives, whose slug is the branch.
    pub fn name(&self) -> String {
        text::honest(&format!("{} {}", self.number, self.title)).replace('\n', " ")
    }

    /// The prompt an issue gives: its title, link and text, with every
    /// character that shows nothing written out, after the user's own
    /// words.
    pub fn prompt(&self, own: &str) -> String {
        let asked = format!(
            "GitHub {} #{}: {}\n{}\n\n{}",
            self.kind.word(),
            self.number,
            self.title,
            self.url,
            self.body.replace("\r\n", "\n")
        );
        let asked = text::honest(asked.trim());
        match own.trim() {
            "" => asked,
            own => format!("{own}\n\n{asked}"),
        }
    }
}

/// An issue or a pull request as the user names it: a number, or its URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reference {
    /// What a URL says it is.
    pub kind: Option<Kind>,
    /// `owner/name`, from a URL.
    pub repository: Option<String>,
    pub number: u64,
}

/// Reads `42`, `#42` or a GitHub URL; anything else is no reference.
pub fn reference(text: &str) -> Option<Reference> {
    let text = text.trim();
    let number = |text: &str| {
        text.parse::<u64>()
            .ok()
            .filter(|number| *number > 0 && text.bytes().all(|byte| byte.is_ascii_digit()))
    };
    if let Some(number) = number(text.strip_prefix('#').unwrap_or(text)) {
        return Some(Reference {
            kind: None,
            repository: None,
            number,
        });
    }
    let rest = text.strip_prefix("https://")?;
    let rest = rest.split(['?', '#']).next()?;
    let mut parts = rest.split('/').skip(1);
    let (owner, name, kind) = (parts.next()?, parts.next()?, parts.next()?);
    Some(Reference {
        kind: Some(match kind {
            "issues" => Kind::Issue,
            "pull" => Kind::Pull,
            _ => return None,
        }),
        repository: Some(format!("{owner}/{name}")),
        number: number(parts.next()?)?,
    })
}

impl Reference {
    /// How a pull request's text names the issue.
    pub fn closes(&self) -> String {
        format!(
            "{}#{}",
            self.repository.as_deref().unwrap_or_default(),
            self.number
        )
    }
}

/// A pull request's text that closes `issue`, such as `#42`, at the merge.
pub fn with_closes(body: &str, issue: &str) -> String {
    let closes = format!("Closes {issue}");
    let there = body
        .match_indices(&closes)
        .any(|(at, _)| !body[at + closes.len()..].starts_with(|ch: char| ch.is_ascii_digit()));
    match body.trim_end() {
        _ if there => body.to_owned(),
        "" => closes,
        body => format!("{body}\n\n{closes}"),
    }
}

/// One agent kind per worktree, `None` for a shell. `named` is the kinds
/// the user gave, in order, with `shell` for a shell; the last one fills the
/// rest of `count`, and with none given each worktree gets `default`.
pub fn per_worktree(
    named: &[String],
    count: usize,
    default: Option<String>,
) -> Vec<Option<String>> {
    let named: Vec<Option<String>> = named
        .iter()
        .map(|agent| agent.trim())
        .filter(|agent| !agent.is_empty())
        .map(|agent| (agent != "shell").then(|| agent.to_owned()))
        .collect();
    let last = named.last().cloned().unwrap_or(default);
    let total = count.max(named.len()).max(1);
    let mut all = named;
    all.resize(total, last);
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_and_github_links_name_an_item_and_refs_do_not() {
        let read =
            |text: &str| reference(text).map(|found| (found.kind, found.number, found.closes()));
        assert_eq!(read(" #42 "), Some((None, 42, "#42".to_owned())));
        assert_eq!(read("42"), Some((None, 42, "#42".to_owned())));
        assert_eq!(
            read("https://github.com/o/r/pull/57/files#diff"),
            Some((Some(Kind::Pull), 57, "o/r#57".to_owned()))
        );
        assert_eq!(
            read("https://github.com/o/r/issues/4?x=1"),
            Some((Some(Kind::Issue), 4, "o/r#4".to_owned()))
        );
        for text in [
            "",
            "main",
            "0",
            "+4",
            "v42",
            "https://github.com/o/r",
            "origin/42",
        ] {
            assert_eq!(read(text), None, "{text}");
        }
    }

    #[test]
    fn an_issue_closes_once_and_its_prompt_hides_nothing() {
        assert_eq!(with_closes("", "#4"), "Closes #4");
        assert_eq!(with_closes("Closes #42", "#4"), "Closes #42\n\nCloses #4");
        assert_eq!(with_closes("Closes #4.", "#4"), "Closes #4.");
        let item = Item {
            kind: Kind::Issue,
            number: 4,
            title: "Fix it".to_owned(),
            url: "u".to_owned(),
            body: "a\r\nb\u{202e}c".to_owned(),
            branch: None,
            fork: false,
        };
        assert_eq!(
            item.prompt("Go"),
            "Go\n\nGitHub issue #4: Fix it\nu\n\na\nb\\u{202e}c"
        );
    }

    #[test]
    fn the_last_agent_fills_the_count() {
        let some = |kind: &str| Some(kind.to_owned());
        assert_eq!(
            per_worktree(&["claude".into(), "pi".into()], 3, None),
            vec![some("claude"), some("pi"), some("pi")]
        );
        assert_eq!(per_worktree(&[], 2, some("codex")), vec![some("codex"); 2]);
        assert_eq!(
            per_worktree(&["shell".into()], 1, some("codex")),
            vec![None]
        );
    }
}
