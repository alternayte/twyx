//! A one-line text field: the text, a cursor in it, and the keys that edit
//! it, as a shell's line editor has them. Every text field of both clients
//! is one: a prompt, each field of a form, the query of the palette, the
//! switcher, quick open and find in files.
//!
//! The cursor sits between grapheme clusters, so a wide character, an
//! emoji sequence or a letter with its combining marks moves and deletes
//! as one. Words are as readline has them: `ctrl-w` deletes back over a
//! run of anything but blanks, as `unix-word-rubout`; `alt-b`, `alt-f`,
//! `alt-d` and `alt-backspace` take words of letters and digits.
//!
//! A value twyx fills in for you, such as a tab's name now, starts
//! selected: typing or a paste replaces it, `backspace` or `delete`
//! clears it, and any other key keeps it and works as usual.

use twyx_core::keys::{Chord, Key};
use unicode_segmentation::GraphemeCursor;

/// The text of one field and where its cursor is.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Field {
    text: String,
    /// A byte offset into `text`, always on a grapheme cluster boundary.
    cursor: usize,
    /// Whether the whole text is selected, as a value filled in is.
    selected: bool,
}

/// What a key did to a field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edit {
    /// The key is not an editing key; whoever holds the field may use it.
    Unused,
    /// The cursor moved or the selection went; the text is the same.
    Moved,
    /// The text changed.
    Changed,
}

/// What of a field shows in `room` cells: the text from where the view
/// starts, and the cursor's cell in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FieldView<'a> {
    pub shown: &'a str,
    /// The cells before the cursor in `shown`.
    pub cursor: usize,
    pub selected: bool,
}

impl Field {
    /// An empty field.
    pub fn new() -> Self {
        Self::default()
    }

    /// A field that starts with `text`, the cursor at its end: text to go
    /// on from, such as the `~/` of a path.
    pub fn with(text: impl Into<String>) -> Self {
        let text = text.into();
        Self {
            cursor: text.len(),
            text,
            selected: false,
        }
    }

    /// A field with a value filled in for you, selected so that the first
    /// character typed replaces it.
    pub fn filled(text: impl Into<String>) -> Self {
        let mut field = Self::with(text);
        field.selected = !field.text.is_empty();
        field
    }

    pub fn as_str(&self) -> &str {
        &self.text
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    /// The cursor, as a byte offset into the text.
    pub fn cursor(&self) -> usize {
        self.cursor
    }

    /// The field as one line shows it: a line break as `⏎`.
    pub fn line(&self) -> Self {
        let line = |text: &str| text.replace('\n', "⏎").replace('\t', " ");
        let before = line(self.before());
        Self {
            cursor: before.len(),
            text: before + &line(self.after()),
            selected: self.selected,
        }
    }

    /// Whether the whole text is selected.
    pub fn selected(&self) -> bool {
        self.selected
    }

    /// The text before the cursor.
    pub fn before(&self) -> &str {
        &self.text[..self.cursor]
    }

    /// The text from the cursor on.
    pub fn after(&self) -> &str {
        &self.text[self.cursor..]
    }

    /// Replaces the text, with the cursor at its end, as a completion does.
    pub fn set(&mut self, text: impl Into<String>) {
        *self = Self::with(text);
    }

    /// Takes one key. Typing inserts at the cursor; see the module for the
    /// rest. Enter, esc, tab, up and down are never the field's.
    pub fn key(&mut self, chord: Chord) -> Edit {
        let Chord { key, ctrl, alt, .. } = chord;
        match (key, ctrl, alt) {
            (Key::Char(ch), false, false) => self.insert(ch.encode_utf8(&mut [0; 4])),
            (Key::Left, false, false) | (Key::Char('b'), true, false) => {
                self.move_to(self.previous(self.cursor))
            }
            (Key::Right, false, false) | (Key::Char('f'), true, false) => {
                self.move_to(self.next(self.cursor))
            }
            (Key::Home, ..) | (Key::Char('a'), true, false) => self.move_to(0),
            (Key::End, ..) | (Key::Char('e'), true, false) => self.move_to(self.text.len()),
            (Key::Left, ..) | (Key::Char('b'), false, true) => {
                self.move_to(self.word_start(self.cursor))
            }
            (Key::Right, ..) | (Key::Char('f'), false, true) => {
                self.move_to(self.word_end(self.cursor))
            }
            (Key::Backspace, false, false) | (Key::Char('h'), true, false) => self
                .delete_selected()
                .unwrap_or_else(|| self.delete(self.previous(self.cursor), self.cursor)),
            (Key::Delete, false, false) | (Key::Char('d'), true, false) => self
                .delete_selected()
                .unwrap_or_else(|| self.delete(self.cursor, self.next(self.cursor))),
            (Key::Char('w'), true, false) => {
                self.delete(self.blank_start(self.cursor), self.cursor)
            }
            (Key::Backspace, ..) => self.delete(self.word_start(self.cursor), self.cursor),
            (Key::Char('d'), false, true) | (Key::Delete, ..) => {
                self.delete(self.cursor, self.word_end(self.cursor))
            }
            (Key::Char('u'), true, false) => self.delete(0, self.cursor),
            (Key::Char('k'), true, false) => self.delete(self.cursor, self.text.len()),
            _ => Edit::Unused,
        }
    }

    /// Inserts `text` at the cursor, in place of a selected value.
    pub fn insert(&mut self, text: &str) -> Edit {
        if self.selected {
            self.text.clear();
            self.cursor = 0;
            self.selected = false;
        }
        if text.is_empty() {
            return Edit::Changed;
        }
        self.text.insert_str(self.cursor, text);
        self.cursor += text.len();
        Edit::Changed
    }

    /// Inserts pasted text as one line: the line breaks at its end go, a
    /// line break inside it and a tab become a space, and other control
    /// characters go.
    pub fn paste(&mut self, pasted: &str) -> Edit {
        let pasted = pasted.trim_end_matches(['\r', '\n']).replace("\r\n", "\n");
        let line: String = pasted
            .chars()
            .filter_map(|ch| match ch {
                '\n' | '\r' | '\t' => Some(' '),
                ch if ch.is_control() => None,
                ch => Some(ch),
            })
            .collect();
        self.insert(&line)
    }

    /// What shows in `room` cells, as `width` measures text: from the
    /// start, unless the cursor would fall past the last cell; then from
    /// as far on as keeps the cursor on the last cell. What is past the
    /// room is cut, never half a character.
    pub fn view(&self, room: usize, width: impl Fn(&str) -> usize) -> FieldView<'_> {
        let (start, end) = self.span(room, &width);
        FieldView {
            shown: &self.text[start..end],
            cursor: width(&self.text[start..self.cursor]),
            selected: self.selected,
        }
    }

    /// The field cut to what `view` shows.
    pub fn window(&self, room: usize, width: impl Fn(&str) -> usize) -> Self {
        let (start, end) = self.span(room, &width);
        Self {
            text: self.text[start..end].to_owned(),
            cursor: self.cursor - start,
            selected: self.selected,
        }
    }

    fn span(&self, room: usize, width: &impl Fn(&str) -> usize) -> (usize, usize) {
        let room = room.max(1);
        // Back from the cursor: a prompt can be far longer than the room.
        let mut start = self.cursor;
        while start > 0 {
            let before = self.previous(start);
            if width(&self.text[before..self.cursor]) >= room {
                break;
            }
            start = before;
        }
        let mut end = self.cursor;
        while end < self.text.len() {
            let next = self.next(end);
            if width(&self.text[start..next]) > room {
                break;
            }
            end = next;
        }
        (start, end)
    }

    fn move_to(&mut self, at: usize) -> Edit {
        self.selected = false;
        self.cursor = at;
        Edit::Moved
    }

    /// Clears a selected value; `None` when nothing is selected.
    fn delete_selected(&mut self) -> Option<Edit> {
        if !self.selected {
            return None;
        }
        *self = Self::new();
        Some(Edit::Changed)
    }

    /// Deletes the text from `start` to `end`, which hold the cursor.
    fn delete(&mut self, start: usize, end: usize) -> Edit {
        self.selected = false;
        if start == end {
            return Edit::Moved;
        }
        self.text.replace_range(start..end, "");
        self.cursor = start;
        Edit::Changed
    }

    fn previous(&self, at: usize) -> usize {
        GraphemeCursor::new(at, self.text.len(), true)
            .prev_boundary(&self.text, 0)
            .ok()
            .flatten()
            .unwrap_or(0)
    }

    fn next(&self, at: usize) -> usize {
        GraphemeCursor::new(at, self.text.len(), true)
            .next_boundary(&self.text, 0)
            .ok()
            .flatten()
            .unwrap_or(self.text.len())
    }

    /// The grapheme cluster that starts at `at`.
    fn cluster(&self, at: usize) -> &str {
        &self.text[at..self.next(at)]
    }

    /// Back from `at` over anything else, then over the word before it.
    fn word_start(&self, at: usize) -> usize {
        self.back(at, |cluster| !is_word(cluster), is_word)
    }

    /// On from `at` over anything else, then over the word after it.
    fn word_end(&self, at: usize) -> usize {
        let mut at = at;
        while at < self.text.len() && !is_word(self.cluster(at)) {
            at = self.next(at);
        }
        while at < self.text.len() && is_word(self.cluster(at)) {
            at = self.next(at);
        }
        at
    }

    /// Back from `at` over blanks, then over what is not blank.
    fn blank_start(&self, at: usize) -> usize {
        self.back(at, is_blank, |cluster| !is_blank(cluster))
    }

    fn back(
        &self,
        mut at: usize,
        first: impl Fn(&str) -> bool,
        then: impl Fn(&str) -> bool,
    ) -> usize {
        while at > 0 && first(self.cluster(self.previous(at))) {
            at = self.previous(at);
        }
        while at > 0 && then(self.cluster(self.previous(at))) {
            at = self.previous(at);
        }
        at
    }
}

/// Whether a grapheme cluster belongs to a word: one of letters and digits.
fn is_word(cluster: &str) -> bool {
    cluster.chars().next().is_some_and(char::is_alphanumeric)
}

fn is_blank(cluster: &str) -> bool {
    cluster.chars().next().is_some_and(char::is_whitespace)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(key: Key) -> Chord {
        Chord::plain(key)
    }

    fn ctrl(ch: char) -> Chord {
        Chord::ctrl(Key::Char(ch))
    }

    fn alt(key: Key) -> Chord {
        Chord {
            alt: true,
            ..Chord::plain(key)
        }
    }

    fn ctrl_key(key: Key) -> Chord {
        Chord::ctrl(key)
    }

    /// The text with `|` at the cursor.
    fn shown(field: &Field) -> String {
        format!("{}|{}", field.before(), field.after())
    }

    /// A field with the cursor where `|` is in `marked`.
    fn at(marked: &str) -> Field {
        let cursor = marked.find('|').unwrap();
        Field {
            text: marked.replacen('|', "", 1),
            cursor,
            selected: false,
        }
    }

    fn after(marked: &str, chord: Chord) -> String {
        let mut field = at(marked);
        field.key(chord);
        shown(&field)
    }

    #[test]
    fn typing_inserts_at_the_cursor() {
        let mut field = Field::new();
        for ch in "helo".chars() {
            assert_eq!(field.key(plain(Key::Char(ch))), Edit::Changed);
        }
        field.key(plain(Key::Left));
        assert_eq!(field.key(plain(Key::Char('l'))), Edit::Changed);
        assert_eq!(shown(&field), "hell|o");
        assert_eq!(field.as_str(), "hello");
        // Shift only makes the capital, which arrives as its character.
        field.key(Chord {
            shift: true,
            ..plain(Key::Char(' '))
        });
        assert_eq!(shown(&field), "hell |o");
    }

    #[test]
    fn the_cursor_moves_by_character_and_to_the_ends() {
        assert_eq!(after("ab|c", plain(Key::Left)), "a|bc");
        assert_eq!(after("ab|c", ctrl('b')), "a|bc");
        assert_eq!(after("|abc", plain(Key::Left)), "|abc");
        assert_eq!(after("ab|c", plain(Key::Right)), "abc|");
        assert_eq!(after("ab|c", ctrl('f')), "abc|");
        assert_eq!(after("abc|", plain(Key::Right)), "abc|");
        assert_eq!(after("ab|c", plain(Key::Home)), "|abc");
        assert_eq!(after("ab|c", ctrl('a')), "|abc");
        assert_eq!(after("a|bc", plain(Key::End)), "abc|");
        assert_eq!(after("a|bc", ctrl('e')), "abc|");
    }

    #[test]
    fn the_cursor_moves_by_words_of_letters_and_digits() {
        for back in [alt(Key::Char('b')), ctrl_key(Key::Left), alt(Key::Left)] {
            assert_eq!(after("git push ori|gin", back), "git push |origin");
            assert_eq!(after("git push |origin", back), "git |push origin");
            assert_eq!(after("src/main.rs|", back), "src/main.|rs");
            assert_eq!(after("a-- |", back), "|a-- ");
            assert_eq!(after("|a", back), "|a");
        }
        for on in [alt(Key::Char('f')), ctrl_key(Key::Right), alt(Key::Right)] {
            assert_eq!(after("gi|t push", on), "git| push");
            assert_eq!(after("git| push", on), "git push|");
            assert_eq!(after("|src/main.rs", on), "src|/main.rs");
            assert_eq!(after("a|", on), "a|");
        }
    }

    #[test]
    fn backspace_and_delete_take_one_character() {
        for back in [plain(Key::Backspace), ctrl('h')] {
            assert_eq!(after("ab|c", back), "a|c");
            assert_eq!(after("|abc", back), "|abc");
        }
        for forward in [plain(Key::Delete), ctrl('d')] {
            assert_eq!(after("a|bc", forward), "a|c");
            assert_eq!(after("abc|", forward), "abc|");
        }
        let mut field = at("|a");
        assert_eq!(
            field.key(plain(Key::Backspace)),
            Edit::Moved,
            "nothing to delete"
        );
    }

    #[test]
    fn ctrl_w_deletes_back_to_a_blank_and_alt_backspace_to_a_word_start() {
        assert_eq!(after("cd ~/src/twyx|", ctrl('w')), "cd |");
        assert_eq!(after("cd ~/src/twyx  |", ctrl('w')), "cd |");
        assert_eq!(after("cd ~/src|/twyx", ctrl('w')), "cd |/twyx");
        assert_eq!(after("|cd", ctrl('w')), "|cd");
        for word in [alt(Key::Backspace), ctrl_key(Key::Backspace)] {
            assert_eq!(after("cd ~/src/twyx|", word), "cd ~/src/|");
            assert_eq!(after("cd ~/src/|", word), "cd ~/|");
            assert_eq!(after("a b  |", word), "a |");
        }
    }

    #[test]
    fn alt_d_deletes_to_the_end_of_a_word() {
        for word in [alt(Key::Char('d')), ctrl_key(Key::Delete), alt(Key::Delete)] {
            assert_eq!(after("git| push origin", word), "git| origin");
            assert_eq!(after("g|it push", word), "g| push");
            assert_eq!(after("a|", word), "a|");
        }
    }

    #[test]
    fn ctrl_u_and_ctrl_k_delete_to_the_ends() {
        assert_eq!(after("new na|me", ctrl('u')), "|me");
        assert_eq!(after("new na|me", ctrl('k')), "new na|");
        assert_eq!(after("|name", ctrl('u')), "|name");
    }

    #[test]
    fn keys_a_field_does_not_take_are_left_to_its_holder() {
        let mut field = at("a|b");
        for chord in [
            plain(Key::Enter),
            plain(Key::Escape),
            plain(Key::Tab),
            plain(Key::Up),
            plain(Key::Down),
            plain(Key::PageUp),
            ctrl('n'),
            ctrl('p'),
            ctrl('c'),
            alt(Key::Char('x')),
            plain(Key::F(2)),
        ] {
            assert_eq!(field.key(chord), Edit::Unused, "{chord:?}");
        }
        assert_eq!(shown(&field), "a|b");
    }

    #[test]
    fn wide_characters_and_clusters_are_never_split() {
        // A wide CJK character, an emoji family joined by ZWJ, a flag, and
        // an e with a combining acute accent.
        let family = "👨\u{200d}👩\u{200d}👧";
        let text = format!("漢{family}🇯🇵e\u{301}");
        let mut field = Field::with(text.as_str());
        let mut stops = vec![field.cursor()];
        while field.cursor() > 0 {
            field.key(plain(Key::Left));
            stops.push(field.cursor());
        }
        assert_eq!(stops.len(), 5, "four clusters, five stops: {stops:?}");
        field.key(plain(Key::Right));
        assert_eq!(field.before(), "漢");
        field.key(plain(Key::Delete));
        assert_eq!(field.as_str(), "漢🇯🇵e\u{301}");
        field.key(plain(Key::End));
        field.key(plain(Key::Backspace));
        assert_eq!(field.as_str(), "漢🇯🇵");
        field.key(plain(Key::Backspace));
        assert_eq!(field.as_str(), "漢");
        // Letters outside ASCII make words too.
        assert_eq!(after("привет мир|", alt(Key::Char('b'))), "привет |мир");
        assert_eq!(after("名前 変更|", ctrl('w')), "名前 |");
    }

    #[test]
    fn a_filled_value_is_replaced_by_typing_and_kept_by_moving() {
        let mut field = Field::filled("tab 1");
        assert!(field.selected());
        assert_eq!(field.key(plain(Key::Char('x'))), Edit::Changed);
        assert_eq!(shown(&field), "x|");
        assert!(!field.selected());

        let mut field = Field::filled("tab 1");
        assert_eq!(field.key(plain(Key::Left)), Edit::Moved);
        assert!(!field.selected());
        field.key(plain(Key::Char('0')));
        assert_eq!(shown(&field), "tab 0|1");

        let mut field = Field::filled("tab 1");
        field.key(plain(Key::End));
        field.key(plain(Key::Char('0')));
        assert_eq!(shown(&field), "tab 10|", "end keeps the value");

        for clear in [
            plain(Key::Backspace),
            plain(Key::Delete),
            ctrl('h'),
            ctrl('d'),
        ] {
            let mut field = Field::filled("tab 1");
            assert_eq!(field.key(clear), Edit::Changed);
            assert_eq!(shown(&field), "|", "{clear:?}");
        }

        let mut field = Field::filled("tab 1");
        field.key(ctrl('w'));
        assert_eq!(shown(&field), "tab |", "ctrl-w deletes as usual");

        let mut field = Field::filled("tab 1");
        field.paste("build");
        assert_eq!(shown(&field), "build|", "a paste replaces the value too");

        assert!(!Field::filled("").selected(), "nothing to select");
        assert!(!Field::with("~/").selected(), "text to go on from");
        let mut field = Field::with("~/");
        field.key(plain(Key::Char('s')));
        assert_eq!(shown(&field), "~/s|");
    }

    #[test]
    fn a_paste_inserts_one_line_at_the_cursor() {
        let mut field = at("a|b");
        assert_eq!(field.paste("1\r\n2\n3\t4\u{1b}[201~\n\n"), Edit::Changed);
        assert_eq!(shown(&field), "a1 2 3 4[201~|b");
        let mut field = at("|");
        field.paste("漢字");
        assert_eq!(shown(&field), "漢字|");
    }

    #[test]
    fn the_view_keeps_the_cursor_in_the_room() {
        let cells = |text: &str| {
            text.chars()
                .map(|ch| if ch.is_ascii() { 1 } else { 2 })
                .sum()
        };
        let field = Field::with("abcdef");
        let view = field.view(4, cells);
        assert_eq!(
            (view.shown, view.cursor),
            ("def", 3),
            "the cursor on the last cell"
        );
        let view = field.view(10, cells);
        assert_eq!((view.shown, view.cursor), ("abcdef", 6));
        let start = at("|abcdef");
        let view = start.view(4, cells);
        assert_eq!((view.shown, view.cursor), ("abcd", 0), "the rest is cut");
        let wide = at("|a漢字");
        let view = wide.view(4, cells);
        assert_eq!(view.shown, "a漢", "never half a wide character");
        let middle = at("ab|cdef");
        let view = middle.view(4, cells);
        assert_eq!(
            (view.shown, view.cursor),
            ("abcd", 2),
            "from the start while it fits"
        );
        let wide = Field::with("漢字漢字");
        let view = wide.view(5, cells);
        assert_eq!(
            (view.shown, view.cursor),
            ("漢字", 4),
            "wide characters count two"
        );
        let filled = Field::filled("abc");
        let view = filled.view(0, cells);
        assert_eq!((view.shown, view.cursor, view.selected), ("", 0, true));
    }
}
