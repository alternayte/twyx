//! OSC 7501, the program status protocol: a program tells its terminal that
//! it is idle, works, is blocked, is done or failed, and why.
//!
//! A report is `state=blocked:kind=permission:msg=<base64>`. The terminal
//! keeps one record per id, and each report replaces its record whole. The
//! record with no id is the program's own; the others are its helpers'.

use std::collections::BTreeMap;

use base64::Engine as _;
use base64::alphabet;
use base64::engine::DecodePaddingMode;
use base64::engine::general_purpose::{GeneralPurpose, GeneralPurposeConfig};

use twyx_core::agent::Need;
use twyx_core::tuning;
use twyx_protocol::holder::{ProgramState, ProgramStatus};

/// The answer to the query `OSC 7501 ; ? ST`.
pub const REPLY: &[u8] = b"\x1b]7501;?:states=idle,working,done,blocked,error\
:kinds=permission,question,auth\x1b\\";

/// The protocol's limits, in bytes before decoding.
const MESSAGE_BYTES: usize = 2732;
const TITLE_BYTES: usize = 256;
const ID_BYTES: usize = 128;
const SEGMENT_BYTES: usize = 32;
const ID_LEVELS: usize = 8;

const BASE64: GeneralPurpose = GeneralPurpose::new(
    &alphabet::STANDARD,
    GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent),
);

/// One OSC 7501 sequence from pane output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Report {
    /// The program asks whether the terminal takes reports.
    Query,
    /// Replaces the record `id`; the program's own when empty.
    Set { id: String, status: ProgramStatus },
    /// Drops the record `id` and those under it; all when empty.
    Clear { id: String },
}

/// Reads what follows `7501;`. `None` for a report the protocol says to
/// ignore: no state or one it does not name, a bad id, a limit exceeded, or
/// text that does not decode to plain text.
pub fn parse(body: &str) -> Option<Report> {
    if body
        .split(':')
        .next()
        .is_some_and(|first| first.trim() == "?")
    {
        return Some(Report::Query);
    }
    let mut pairs: BTreeMap<&str, &str> = BTreeMap::new();
    for pair in body.split(':') {
        let Some((key, value)) = pair.split_once('=') else {
            continue;
        };
        let (key, value) = (key.trim(), value.trim());
        let named = !key.is_empty() && key.bytes().all(|byte| byte.is_ascii_lowercase());
        if !named || !value.bytes().all(in_value) {
            continue;
        }
        let limit = match key {
            "msg" => MESSAGE_BYTES,
            "title" => TITLE_BYTES,
            "id" => ID_BYTES,
            _ => usize::MAX,
        };
        if value.len() > limit {
            return None;
        }
        pairs.insert(key, value);
    }
    let text = |key: &str| match pairs.get(key) {
        Some(value) => decode(value).map(Some),
        None => Some(None),
    };
    let message = text("msg")?;
    text("title")?;
    let id = match pairs.get("id") {
        Some(id) if !good_id(id) => return None,
        Some(id) => (*id).to_owned(),
        None => String::new(),
    };
    let state = match *pairs.get("state")? {
        "clear" => return Some(Report::Clear { id }),
        "idle" => ProgramState::Idle,
        "working" => ProgramState::Working,
        "done" => ProgramState::Done,
        "error" => ProgramState::Error,
        "blocked" => ProgramState::Blocked(match pairs.get("kind") {
            Some(&"permission") => Need::Approval,
            Some(&"auth") => Need::SignIn,
            // Without a kind, all it says is that the user must act.
            _ => Need::Answer,
        }),
        _ => return None,
    };
    Some(Report::Set {
        id,
        status: ProgramStatus {
            state,
            message: message
                .map(|text| shown(&text))
                .filter(|text| !text.is_empty()),
        },
    })
}

fn in_value(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || b"_.,+/=-".contains(&byte)
}

fn good_id(id: &str) -> bool {
    id.split('/').count() <= ID_LEVELS
        && id.split('/').all(|segment| {
            (1..=SEGMENT_BYTES).contains(&segment.len())
                && segment
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"_.+-".contains(&byte))
        })
}

fn decode(value: &str) -> Option<String> {
    let text = String::from_utf8(BASE64.decode(value).ok()?).ok()?;
    (!text.chars().any(char::is_control)).then_some(text)
}

/// Text fit to show outside the pane: no character that reorders or hides
/// what is around it, and no longer than a notification's field.
fn shown(text: &str) -> String {
    text.chars()
        .filter(|ch| {
            !matches!(ch,
                '\u{061c}' | '\u{200b}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{e0000}'..='\u{e007f}')
        })
        .take(tuning::NOTIFICATION_CHARS)
        .collect::<String>()
        .trim()
        .to_owned()
}

/// The records of one pane.
#[derive(Debug, Default)]
pub struct Records {
    records: BTreeMap<String, (u64, ProgramStatus)>,
    reports: u64,
}

impl Records {
    pub fn set(&mut self, id: String, status: ProgramStatus) {
        self.reports += 1;
        self.records.insert(id, (self.reports, status));
        if self.records.len() > tuning::PROGRAM_RECORDS
            && let Some(oldest) = self
                .records
                .iter()
                .min_by_key(|(_, (at, _))| *at)
                .map(|(id, _)| id.clone())
        {
            self.records.remove(&oldest);
        }
    }

    pub fn clear(&mut self, id: &str) {
        if id.is_empty() {
            self.records.clear();
            return;
        }
        let under = format!("{id}/");
        self.records
            .retain(|each, _| each != id && !each.starts_with(&under));
    }

    /// The program that reported is gone: nothing it started still works or
    /// waits.
    pub fn process_ended(&mut self) {
        self.records
            .retain(|_, (_, status)| !status.state.ends_with_process());
    }

    /// Whether a record would go with the process that reported it.
    pub fn runs(&self) -> bool {
        self.records
            .values()
            .any(|(_, status)| status.state.ends_with_process())
    }

    /// What the pane says as a whole: the program's own record, unless only
    /// a helper of it waits for the user.
    pub fn status(&self) -> Option<&ProgramStatus> {
        let blocked = |status: &ProgramStatus| matches!(status.state, ProgramState::Blocked(_));
        let own = self.records.get("").map(|(_, status)| status);
        if own.is_some_and(blocked) {
            return own;
        }
        self.records
            .values()
            .filter(|(_, status)| blocked(status))
            .max_by_key(|(at, _)| *at)
            .map(|(_, status)| status)
            .or(own)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(body: &str) -> Option<(String, ProgramState, Option<String>)> {
        match parse(body)? {
            Report::Set { id, status } => Some((id, status.state, status.message)),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_report_gives_its_state_kind_and_message() {
        assert_eq!(
            set("state=blocked:kind=permission:msg=QXBwbHk/"),
            Some((
                String::new(),
                ProgramState::Blocked(Need::Approval),
                Some("Apply?".to_owned())
            ))
        );
        // Padding is optional, and unknown keys and broken pairs are skipped.
        for body in ["state=working:msg=aGk=", "state=working:x:new=1:msg=aGk"] {
            assert_eq!(
                set(body),
                Some((String::new(), ProgramState::Working, Some("hi".to_owned())))
            );
        }
        assert_eq!(parse("?"), Some(Report::Query));
        assert_eq!(
            parse("state=clear:id=a/b"),
            Some(Report::Clear {
                id: "a/b".to_owned()
            })
        );
    }

    #[test]
    fn a_report_that_breaks_the_protocol_changes_nothing() {
        let long = format!("state=idle:msg={}", "A".repeat(MESSAGE_BYTES + 1));
        for body in [
            "msg=aGk=",
            "state=paused",
            "state=idle:id=a//b",
            "state=idle:msg=a",
            // ESC in the text.
            "state=idle:msg=G1szMW0=",
            &long,
        ] {
            assert_eq!(parse(body), None, "{body}");
        }
    }

    #[test]
    fn text_that_reorders_its_surroundings_loses_those_characters() {
        let text = BASE64.encode("a\u{202e}b\u{2066}c");
        assert_eq!(
            set(&format!("state=done:msg={text}")).and_then(|(.., message)| message),
            Some("abc".to_owned())
        );
    }

    #[test]
    fn only_a_blocked_helper_speaks_for_the_pane() {
        let status = |state| ProgramStatus {
            state,
            message: None,
        };
        let state = |records: &Records| records.status().map(|status| status.state);
        let mut records = Records::default();
        records.set("w/1".to_owned(), status(ProgramState::Working));
        assert_eq!(state(&records), None);
        records.set(String::new(), status(ProgramState::Idle));
        assert_eq!(state(&records), Some(ProgramState::Idle));
        records.set(
            "w/2".to_owned(),
            status(ProgramState::Blocked(Need::Answer)),
        );
        assert_eq!(state(&records), Some(ProgramState::Blocked(Need::Answer)));
        records.clear("w");
        assert_eq!(state(&records), Some(ProgramState::Idle));
        records.set(String::new(), status(ProgramState::Working));
        records.process_ended();
        assert_eq!(state(&records), None);
        records.set(String::new(), status(ProgramState::Done));
        records.process_ended();
        assert_eq!(state(&records), Some(ProgramState::Done), "a result stays");
    }
}
