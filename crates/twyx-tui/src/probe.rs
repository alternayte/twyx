//! Asks the outer terminal what it can do.
//!
//! The queries are written once, and the answers are read for a short while.
//! Parsing is separate, so the answers can be tested without a terminal.

use std::io::{Read, Write};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};

use twyx_core::theme::Rgb;

use crate::emitter::Capabilities;

/// What the terminal answered.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Answers {
    pub name: Option<String>,
    pub version: Option<String>,
    /// The kitty keyboard flags the terminal reports. `Some` whenever the
    /// terminal has the protocol, even with no flags set.
    pub kitty_keyboard: Option<u8>,
    pub synchronized_output: bool,
    pub truecolor: bool,
    /// The default background, from OSC 11.
    pub paper: Option<Rgb>,
    /// The default foreground, from OSC 10.
    pub ink: Option<Rgb>,
}

impl Answers {
    pub fn capabilities(&self) -> Capabilities {
        Capabilities {
            synchronized_output: self.synchronized_output,
            kitty_keyboard: self.kitty_keyboard.is_some(),
            truecolor: self.truecolor,
        }
    }
}

/// The queries, in one write. Terminals answer in order, and every
/// terminal answers the primary device attributes (`CSI c`), so that query
/// goes last: its answer means every other answer is in.
pub const QUERIES: &[u8] = b"\x1b]10;?\x1b\\\x1b]11;?\x1b\\\x1b[>0q\x1b[?u\x1b[?2026$p\x1b[c";

/// The colour queries alone, which start [`QUERIES`]: asked again while the
/// client runs, when the terminal's colours may have changed. Their answers
/// come through the reader.
pub const COLOUR_QUERIES: &[u8] = b"\x1b]10;?\x1b\\\x1b]11;?\x1b\\";

/// How long to wait for the answers when the last one does not come. Over
/// SSH, or just after a laptop wakes, answers can take a few hundred
/// milliseconds; whatever arrives later is dropped by the reader.
const WINDOW: Duration = Duration::from_secs(1);

/// The answers, for `twyx doctor` and for the tests.
pub fn parse(bytes: &[u8]) -> Answers {
    let text = String::from_utf8_lossy(bytes);
    let mut answers = Answers::default();

    if let Some(start) = text.find("\x1bP>|")
        && let Some(end) = text[start..].find("\x1b\\")
    {
        let payload = &text[start + 4..start + end];
        match payload.split_once('(') {
            Some((name, rest)) => {
                answers.name = Some(name.to_owned());
                answers.version = rest.strip_suffix(')').map(str::to_owned);
            }
            None => match payload.split_once(' ') {
                Some((name, version)) => {
                    answers.name = Some(name.to_owned());
                    answers.version = Some(version.to_owned());
                }
                None => answers.name = Some(payload.to_owned()),
            },
        }
    }

    answers.kitty_keyboard = kitty_flags(&text);
    answers.synchronized_output = synchronized_output(&text);
    answers.truecolor = truecolor_from_env();
    answers.ink = colour_answer(&text, "\x1b]10;");
    answers.paper = colour_answer(&text, "\x1b]11;");
    answers
}

/// `OSC 10 ; rgb:RRRR/GGGG/BBBB ST` answers a colour query, with one to four
/// hex digits per channel.
pub(crate) fn colour_answer(text: &str, prefix: &str) -> Option<Rgb> {
    let start = text.find(prefix)? + prefix.len();
    let spec = text[start..].strip_prefix("rgb:")?;
    let end = spec.find(['\x07', '\x1b'])?;
    let mut channels = spec[..end].split('/').map(|digits| {
        let value = u32::from_str_radix(digits, 16).ok()?;
        let max = 16_u32.checked_pow(u32::try_from(digits.len()).ok()?)? - 1;
        (1..=4)
            .contains(&digits.len())
            .then(|| u8::try_from(value * 255 / max).ok())?
    });
    let rgb = Rgb {
        r: channels.next()??,
        g: channels.next()??,
        b: channels.next()??,
    };
    channels.next().is_none().then_some(rgb)
}

/// `CSI ? flags u` reports the kitty keyboard flags.
fn kitty_flags(text: &str) -> Option<u8> {
    let mut rest = text;
    while let Some(start) = rest.find("\x1b[?") {
        let after = &rest[start + 3..];
        let digits: String = after.chars().take_while(char::is_ascii_digit).collect();
        let tail = &after[digits.len()..];
        if tail.starts_with('u')
            && let Ok(flags) = digits.parse::<u16>()
        {
            return u8::try_from(flags).ok();
        }
        rest = after;
    }
    None
}

/// `CSI ? 2026 ; Ps $ y` answers the mode request; 1 is set and 2 is reset.
fn synchronized_output(text: &str) -> bool {
    let Some(start) = text.find("\x1b[?2026;") else {
        return false;
    };
    let after = &text[start + 8..];
    let digits: String = after.chars().take_while(char::is_ascii_digit).collect();
    matches!(digits.parse::<u8>(), Ok(1 | 2))
}

/// Whether the answer to the primary device attributes, `CSI ? ... c`, is
/// in: the last answer the queries ask for.
fn attributes_answered(bytes: &[u8]) -> bool {
    bytes
        .windows(3)
        .enumerate()
        .filter(|(_, window)| *window == b"\x1b[?")
        .any(|(start, _)| {
            bytes[start + 3..]
                .iter()
                .find(|byte| !(byte.is_ascii_digit() || **byte == b';'))
                == Some(&b'c')
        })
}

fn truecolor_from_env() -> bool {
    matches!(
        std::env::var("COLORTERM").as_deref(),
        Ok("truecolor") | Ok("24bit")
    )
}

/// Writes the queries and reads the answers for a short while. Also gives
/// every byte it read: what the user typed meanwhile is among the answers,
/// and the reader that takes over drops the answers and keeps the keys.
///
/// The terminal must already be in raw mode, and the reader is switched to
/// non-blocking so a terminal that answers nothing cannot hold up the client.
pub fn interrogate(
    tty: &mut (impl Read + Write + std::os::fd::AsFd),
) -> Result<(Answers, Vec<u8>)> {
    rustix::io::ioctl_fionbio(&*tty, true).context("make the terminal non-blocking")?;
    let result = collect(tty, WINDOW);
    let _ = rustix::io::ioctl_fionbio(&*tty, false);
    result
}

/// Writes the queries and reads until the last answer is in or `window`
/// runs out.
fn collect(tty: &mut (impl Read + Write), window: Duration) -> Result<(Answers, Vec<u8>)> {
    tty.write_all(QUERIES).context("write the queries")?;
    tty.flush().context("flush the queries")?;

    let mut answers = Vec::new();
    let mut buffer = [0_u8; 1024];
    let deadline = Instant::now() + window;
    while Instant::now() < deadline {
        match tty.read(&mut buffer) {
            Ok(0) => break,
            Ok(count) => answers.extend_from_slice(&buffer[..count]),
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error).context("read the answers"),
        }
        if attributes_answered(&answers) {
            break;
        }
    }
    Ok((parse(&answers), answers))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colour_answers_give_the_paper_and_ink_at_any_digit_count() {
        let answers = parse(b"\x1b]10;rgb:d9d9/d6d6/cfcf\x1b\\\x1b]11;rgb:1a/1b/1e\x07\x1b[?62;c");
        assert_eq!(
            answers.ink,
            Some(Rgb {
                r: 0xd9,
                g: 0xd6,
                b: 0xcf
            })
        );
        assert_eq!(
            answers.paper,
            Some(Rgb {
                r: 0x1a,
                g: 0x1b,
                b: 0x1e
            })
        );
        assert_eq!(parse(b"\x1b]11;rgb:zz/00/00\x07").paper, None);
    }

    #[test]
    fn a_ghostty_like_answer_names_the_terminal_and_its_protocols() {
        let answers = parse(b"\x1b[?62;c\x1bP>|ghostty(1.2.3)\x1b\\\x1b[?1u\x1b[?2026;1$y");
        assert_eq!(answers.name.as_deref(), Some("ghostty"));
        assert_eq!(answers.version.as_deref(), Some("1.2.3"));
        assert_eq!(answers.kitty_keyboard, Some(1));
        assert!(answers.synchronized_output);
    }

    #[test]
    fn a_terminal_that_ignores_the_probe_answers_nothing() {
        let answers = parse(b"");
        assert_eq!(answers.name, None);
        assert_eq!(answers.kitty_keyboard, None);
        assert!(!answers.synchronized_output);
    }

    #[test]
    fn a_mode_reset_still_means_synchronized_output_works() {
        assert!(parse(b"\x1b[?2026;2$y").synchronized_output);
        assert!(!parse(b"\x1b[?2026;0$y").synchronized_output);
    }

    /// A terminal that answers with `answers`, each piece arriving at its
    /// time after the queries.
    struct Scripted {
        start: Instant,
        answers: std::collections::VecDeque<(Duration, &'static [u8])>,
        written: Vec<u8>,
    }

    impl Scripted {
        fn new(answers: &[(u64, &'static [u8])]) -> Self {
            Self {
                start: Instant::now(),
                answers: answers
                    .iter()
                    .map(|(at, bytes)| (Duration::from_millis(*at), *bytes))
                    .collect(),
                written: Vec::new(),
            }
        }
    }

    impl Read for Scripted {
        fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
            match self.answers.front() {
                Some((at, bytes)) if self.start.elapsed() >= *at => {
                    let count = bytes.len().min(buffer.len());
                    buffer[..count].copy_from_slice(&bytes[..count]);
                    self.answers.pop_front();
                    Ok(count)
                }
                _ => Err(std::io::ErrorKind::WouldBlock.into()),
            }
        }
    }

    impl Write for Scripted {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.written.extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn the_colour_queries_are_the_start_of_the_probe() {
        assert!(QUERIES.starts_with(COLOUR_QUERIES));
    }

    #[test]
    fn the_device_attributes_query_goes_last() {
        assert!(QUERIES.ends_with(b"\x1b[c"));
        assert_eq!(QUERIES.windows(3).filter(|w| *w == b"\x1b[c").count(), 1);
    }

    #[test]
    fn reading_stops_once_the_device_attributes_answer_is_in() {
        let mut tty = Scripted::new(&[
            (0, b"\x1b]11;rgb:1a/1b/1e\x1b\\\x1bP>|kit"),
            (20, b"ty(0.40.0)\x1b\\\x1b[?1u\x1b[?20"),
            // Late, as over SSH after a wake, and split inside the last answer.
            (300, b"26;2$y\x1b[?62;"),
            (320, b"22c"),
            // Never read: nothing follows the last answer.
            (5000, b"x"),
        ]);
        let started = Instant::now();
        let (answers, _) = collect(&mut tty, Duration::from_secs(5)).expect("answers");
        assert!(started.elapsed() < Duration::from_secs(2));
        assert_eq!(tty.written, QUERIES);
        assert_eq!(answers.name.as_deref(), Some("kitty"));
        assert_eq!(answers.kitty_keyboard, Some(1));
        assert!(answers.synchronized_output);
        assert!(answers.paper.is_some());
        assert_eq!(tty.answers.len(), 1);
    }

    #[test]
    fn a_terminal_that_never_finishes_answering_is_waited_for_only_the_window() {
        let mut tty = Scripted::new(&[(0, b"\x1b[?1u"), (60_000, b"\x1b[?62c")]);
        let started = Instant::now();
        let (answers, _) = collect(&mut tty, Duration::from_millis(100)).expect("answers");
        assert!(started.elapsed() < Duration::from_secs(1));
        assert_eq!(answers.kitty_keyboard, Some(1));
    }

    #[test]
    fn other_private_answers_do_not_end_the_reading() {
        assert!(!attributes_answered(b"\x1b[?1u\x1b[?2026;2$y"));
        assert!(!attributes_answered(b"\x1b[?62;22"));
        assert!(attributes_answered(b"\x1b[?1u\x1b[?62;22c"));
        assert!(attributes_answered(b"\x1b[?6c"));
    }

    #[test]
    fn kitty_flags_are_not_confused_with_other_private_answers() {
        assert_eq!(parse(b"\x1b[?2026;1$y").kitty_keyboard, None);
        assert_eq!(parse(b"\x1b[?0u").kitty_keyboard, Some(0));
    }
}
