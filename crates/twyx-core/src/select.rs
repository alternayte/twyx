//! What a mouse selection takes: the characters of a word, and how clicks
//! count. The holder expands a double click to a word with
//! [`is_word_char`]; the clients count clicks with [`Clicks`].

use std::time::{Duration, Instant};

/// The characters of a URL or a path that a word does not end at, besides
/// letters and digits.
const IN_WORDS: &str = "_-./~:@%+#?=&";

/// Whether a character belongs to a word, so a double click on a path or a
/// URL selects all of it: letters, digits, and `_-./~:@%+#?=&`. Everything
/// else, such as blanks, quotes, brackets, commas and box drawing, ends a
/// word.
pub fn is_word_char(ch: char) -> bool {
    ch.is_alphanumeric() || IN_WORDS.contains(ch)
}

/// The longest pause between the clicks of a double or triple click.
pub const MULTI_CLICK: Duration = Duration::from_millis(400);

/// Counts the clicks of a double or triple click: a press within
/// [`MULTI_CLICK`] of the last one, on the same cell of the same pane,
/// adds one. A fourth starts again at one.
#[derive(Debug, Default, Clone)]
pub struct Clicks {
    last: Option<Click>,
}

#[derive(Debug, Clone, Copy)]
struct Click {
    at: Instant,
    pane: u64,
    cell: (u16, u16),
    count: u8,
}

impl Clicks {
    /// A press at `cell` of `pane`: one for a single click, two for a
    /// double click, three for a triple click.
    pub fn press(&mut self, at: Instant, pane: u64, cell: (u16, u16)) -> u8 {
        let count = match self.last {
            Some(last)
                if last.pane == pane
                    && last.cell == cell
                    && last.count < 3
                    && at.saturating_duration_since(last.at) <= MULTI_CLICK =>
            {
                last.count + 1
            }
            _ => 1,
        };
        self.last = Some(Click {
            at,
            pane,
            cell,
            count,
        });
        count
    }

    /// Forgets the clicks so far, as a drag does: the next press is a
    /// single click.
    pub fn reset(&mut self) {
        self.last = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_and_urls_are_one_word() {
        for word in [
            "src/main.rs:12",
            "~/notes/todo.md",
            "https://example.com/a?b=c&d=e#top",
            "user@host",
            "50%",
            "a+b",
            "snake_case-name",
            "héllo",
            "日本語",
        ] {
            assert!(word.chars().all(is_word_char), "{word}");
        }
        for ch in [
            ' ', '\t', '"', '\'', '`', '(', ')', '[', ']', '{', '}', '<', '>', ',', ';', '|', '│',
            '!', '$', '*', '\\',
        ] {
            assert!(!is_word_char(ch), "{ch:?}");
        }
    }

    #[test]
    fn clicks_on_one_cell_in_quick_succession_count_up_to_three() {
        let start = Instant::now();
        let ms = |ms| start + Duration::from_millis(ms);
        let mut clicks = Clicks::default();
        assert_eq!(clicks.press(ms(0), 1, (4, 2)), 1);
        assert_eq!(clicks.press(ms(200), 1, (4, 2)), 2);
        assert_eq!(clicks.press(ms(400), 1, (4, 2)), 3);
        // A fourth starts again.
        assert_eq!(clicks.press(ms(500), 1, (4, 2)), 1);
        assert_eq!(clicks.press(ms(600), 1, (4, 2)), 2);
    }

    #[test]
    fn a_slow_click_another_cell_or_another_pane_counts_one() {
        let start = Instant::now();
        let ms = |ms| start + Duration::from_millis(ms);
        let mut clicks = Clicks::default();
        assert_eq!(clicks.press(ms(0), 1, (4, 2)), 1);
        assert_eq!(clicks.press(ms(401), 1, (4, 2)), 1);
        assert_eq!(clicks.press(ms(500), 1, (5, 2)), 1);
        assert_eq!(clicks.press(ms(600), 2, (5, 2)), 1);
        assert_eq!(clicks.press(ms(700), 2, (5, 2)), 2);
        clicks.reset();
        assert_eq!(clicks.press(ms(800), 2, (5, 2)), 1);
    }
}
