//! Turns outer terminal events into the input events a pane receives, and
//! keeps each held key's repeats and release with whatever took its press.

use std::time::{Duration, Instant};

use crossterm::event::{
    Event, KeyCode as CrosstermCode, KeyEvent as CrosstermKey, KeyEventKind as CrosstermKind,
    KeyModifiers as CrosstermModifiers, MouseButton as CrosstermButton,
    MouseEvent as CrosstermMouse, MouseEventKind as CrosstermMouseKind,
};
use twyx_core::keys::{Chord, Key as ChordKey};
use twyx_protocol::input::{
    InputEvent, KeyCode, KeyEvent, KeyKind, Modifiers, MouseAction, MouseButton, MouseEvent,
};

/// One outer terminal event, as an input event for the pane.
pub fn to_input(event: Event) -> Option<InputEvent> {
    match event {
        Event::Key(key) => key_event(key, None).map(InputEvent::Key),
        Event::Mouse(mouse) => mouse_event(mouse).map(InputEvent::Mouse),
        Event::Paste(text) => Some(InputEvent::Paste(text)),
        Event::FocusGained => Some(InputEvent::Focus(true)),
        Event::FocusLost => Some(InputEvent::Focus(false)),
        Event::Resize(_, _) => None,
    }
}

/// One outer terminal key as the key a pane receives, with the base layout
/// key the terminal reported for it, if any.
pub fn key_event(key: CrosstermKey, base: Option<char>) -> Option<KeyEvent> {
    let code = key_code(key.code)?;
    let mut mods = modifiers(key.modifiers);
    // A legacy terminal sends Shift+Tab as `CSI Z`, which arrives as BackTab.
    if key.code == CrosstermCode::BackTab {
        mods.insert(Modifiers::SHIFT);
    }
    Some(KeyEvent {
        code,
        mods,
        kind: match key.kind {
            CrosstermKind::Press => KeyKind::Press,
            CrosstermKind::Repeat => KeyKind::Repeat,
            CrosstermKind::Release => KeyKind::Release,
        },
        text: text(key.code, key.modifiers),
        shifted: None,
        base,
    })
}

/// The press of a key that a list or a dialog names, as the terminal would
/// report it.
pub fn pressed(chord: Chord) -> Option<CrosstermKey> {
    let code = match chord.key {
        ChordKey::Escape => CrosstermCode::Esc,
        ChordKey::Enter => CrosstermCode::Enter,
        ChordKey::Tab => CrosstermCode::Tab,
        ChordKey::Char(ch) => CrosstermCode::Char(ch),
        _ => return None,
    };
    Some(CrosstermKey::new(
        code,
        crossterm::event::KeyModifiers::NONE,
    ))
}

fn key_code(code: CrosstermCode) -> Option<KeyCode> {
    Some(match code {
        CrosstermCode::Char(c) => KeyCode::Char(c),
        CrosstermCode::Enter => KeyCode::Enter,
        CrosstermCode::Tab | CrosstermCode::BackTab => KeyCode::Tab,
        CrosstermCode::Backspace => KeyCode::Backspace,
        CrosstermCode::Esc => KeyCode::Escape,
        CrosstermCode::Delete => KeyCode::Delete,
        CrosstermCode::Insert => KeyCode::Insert,
        CrosstermCode::Home => KeyCode::Home,
        CrosstermCode::End => KeyCode::End,
        CrosstermCode::PageUp => KeyCode::PageUp,
        CrosstermCode::PageDown => KeyCode::PageDown,
        CrosstermCode::Up => KeyCode::Up,
        CrosstermCode::Down => KeyCode::Down,
        CrosstermCode::Left => KeyCode::Left,
        CrosstermCode::Right => KeyCode::Right,
        CrosstermCode::F(number) => KeyCode::F(number),
        CrosstermCode::Null
        | CrosstermCode::Menu
        | CrosstermCode::KeypadBegin
        | CrosstermCode::CapsLock
        | CrosstermCode::ScrollLock
        | CrosstermCode::NumLock
        | CrosstermCode::PrintScreen
        | CrosstermCode::Pause
        | CrosstermCode::Media(_)
        | CrosstermCode::Modifier(_) => return None,
    })
}

fn modifiers(modifiers: CrosstermModifiers) -> Modifiers {
    let mut ours = Modifiers::empty();
    ours.set(
        Modifiers::SHIFT,
        modifiers.contains(CrosstermModifiers::SHIFT),
    );
    ours.set(
        Modifiers::CTRL,
        modifiers.contains(CrosstermModifiers::CONTROL),
    );
    ours.set(Modifiers::ALT, modifiers.contains(CrosstermModifiers::ALT));
    ours.set(
        Modifiers::SUPER,
        modifiers.contains(CrosstermModifiers::SUPER),
    );
    ours.set(
        Modifiers::HYPER,
        modifiers.contains(CrosstermModifiers::HYPER),
    );
    ours.set(
        Modifiers::META,
        modifiers.contains(CrosstermModifiers::META),
    );
    ours
}

/// The text a key produced, when a terminal would insert it.
fn text(code: CrosstermCode, mods: CrosstermModifiers) -> Option<String> {
    if mods.intersects(CrosstermModifiers::CONTROL | CrosstermModifiers::ALT) {
        return None;
    }
    match code {
        CrosstermCode::Char(c) => Some(c.to_string()),
        _ => None,
    }
}

fn mouse_event(mouse: CrosstermMouse) -> Option<MouseEvent> {
    let (button, action) = match mouse.kind {
        CrosstermMouseKind::Down(button) => (mouse_button(button), MouseAction::Press),
        CrosstermMouseKind::Up(button) => (mouse_button(button), MouseAction::Release),
        CrosstermMouseKind::Drag(button) => (mouse_button(button), MouseAction::Motion),
        CrosstermMouseKind::Moved => (MouseButton::None, MouseAction::Motion),
        CrosstermMouseKind::ScrollUp => (MouseButton::WheelUp, MouseAction::Press),
        CrosstermMouseKind::ScrollDown => (MouseButton::WheelDown, MouseAction::Press),
        CrosstermMouseKind::ScrollLeft => (MouseButton::WheelLeft, MouseAction::Press),
        CrosstermMouseKind::ScrollRight => (MouseButton::WheelRight, MouseAction::Press),
    };
    Some(MouseEvent {
        col: mouse.column,
        row: mouse.row,
        button,
        action,
        mods: modifiers(mouse.modifiers),
        pixel_col: None,
        pixel_row: None,
    })
}

fn mouse_button(button: CrosstermButton) -> MouseButton {
    match button {
        CrosstermButton::Left => MouseButton::Left,
        CrosstermButton::Middle => MouseButton::Middle,
        CrosstermButton::Right => MouseButton::Right,
    }
}

/// Where a key's press went.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    /// To this pane: its release goes there too.
    Pane(u64),
    /// To the focused pane, before the client knew which pane that is, as
    /// keys typed while it attaches: its repeats go there too, and its
    /// release has no pane known to go to.
    Focused,
    /// To twyx, which would do the same again: a key held in a sticky mode,
    /// in an overlay that stays open, or in a review or document leaf.
    Again,
    /// To twyx, once: the prefix, or a key that ran a command and changed
    /// the mode. Holding it does nothing more.
    Once,
}

/// What becomes of a key event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Next {
    /// Handle it as a press.
    Press,
    /// A release for this pane, which took the press.
    Pane(u64),
    /// Nothing: a repeat or release of a key twyx took.
    Drop,
}

/// Presses of one key closer together than this are the terminal's
/// auto-repeat, not a person pressing it again: repeat rates run from about
/// 15 to 50 a second, and pressing a key twice takes longer.
pub const REPEAT_GAP: Duration = Duration::from_millis(80);

/// One key held, as far as twyx knows.
#[derive(Debug, Clone, Copy)]
struct Key {
    code: KeyCode,
    /// The modifiers its last press or repeat was made with.
    mods: Modifiers,
    route: Route,
    /// When the read that brought its last press or repeat was made.
    at: Instant,
    /// Whether that press came as fast as auto-repeat after the one
    /// before: the key is held and repeating, not pressed twice.
    fast: bool,
}

/// The keys held now and where each one's press went, so a key twyx takes
/// is all twyx's: its repeats do not toggle a mode back, and its release
/// does not reach a pane as a stray key.
///
/// A terminal that reports event types says which events are repeats and
/// releases. One that does not, such as one with only the kitty protocol's
/// disambiguation, sends a held key as more presses; presses of a key twyx
/// took once that come as fast as auto-repeat, once the key is repeating,
/// are taken as repeats. The first repeat comes after the terminal's repeat
/// delay and looks like a second press, so it is still handled as one, and
/// so is a quick second tap of a key that was not repeating.
///
/// Times are those of the reads that brought the keys. Presses that came in
/// one read were typed or sent together, such as the prefix twice over a
/// slow link, so each counts; so does the same key with other modifiers.
#[derive(Debug, Default)]
pub struct Held {
    keys: Vec<Key>,
}

impl Held {
    /// The most keys held at once that are remembered.
    const LIMIT: usize = 32;

    /// What to do with `key`, which a read made `at` brought, before it is
    /// handled.
    pub fn next(&mut self, key: &KeyEvent, at: Instant) -> Next {
        let code = same_key(key.code);
        let mods = chord_mods(key.mods);
        match key.kind {
            KeyKind::Press => match self.keys.iter_mut().find(|held| held.code == code) {
                Some(held)
                    if held.route == Route::Once
                        && held.fast
                        && held.mods == mods
                        && at > held.at
                        && at.duration_since(held.at) < REPEAT_GAP =>
                {
                    held.at = at;
                    Next::Drop
                }
                _ => Next::Press,
            },
            // A repeat whose press is unknown, say from before a
            // reconnect, is a press.
            KeyKind::Repeat => match self.route(code) {
                Some(Route::Once) => Next::Drop,
                _ => Next::Press,
            },
            KeyKind::Release => {
                let route = self.route(code);
                self.keys.retain(|held| held.code != code);
                match route {
                    Some(Route::Pane(pane)) => Next::Pane(pane),
                    _ => Next::Drop,
                }
            }
        }
    }

    /// Notes where a press or repeat of `code` with `mods`, which a read
    /// made `at` brought, went.
    pub fn pressed(&mut self, code: KeyCode, mods: Modifiers, route: Route, at: Instant) {
        let code = same_key(code);
        let fast = self
            .keys
            .iter()
            .find(|held| held.code == code)
            .is_some_and(|held| at.saturating_duration_since(held.at) < REPEAT_GAP);
        self.keys.retain(|held| held.code != code);
        if self.keys.len() == Self::LIMIT {
            self.keys.remove(0);
        }
        self.keys.push(Key {
            code,
            mods: chord_mods(mods),
            route,
            at,
            fast,
        });
    }

    /// Forgets every held key, when the keys' targets are gone.
    pub fn clear(&mut self) {
        self.keys.clear();
    }

    fn route(&self, code: KeyCode) -> Option<Route> {
        self.keys
            .iter()
            .find(|held| held.code == code)
            .map(|held| held.route)
    }
}

/// The modifiers that make a chord, without the lock keys.
fn chord_mods(mods: Modifiers) -> Modifiers {
    mods - (Modifiers::CAPS_LOCK | Modifiers::NUM_LOCK)
}

/// The key as presses and releases both name it: a shifted letter is sent
/// as its capital when pressed and as its small letter when released.
fn same_key(code: KeyCode) -> KeyCode {
    match code {
        KeyCode::Char(ch) => KeyCode::Char(ch.to_ascii_lowercase()),
        code => code,
    }
}

/// Keeps a question twyx asks unbidden, such as the first run's offer of
/// the agent integrations, from taking keys typed for the pane.
///
/// Someone who starts typing as twyx starts types into the pane, not into
/// a dialog they have not read: the `y` of `echo hey` must not install
/// anything. A key counts as an answer only when it is `esc`, or the
/// dialog's own key pressed on its own: after the dialog has been up a
/// moment and not in a run of typing. Any other key closes the dialog and
/// goes on to the pane.
#[derive(Debug, Clone, Copy)]
pub struct Unasked {
    shown: Instant,
    last: Option<Instant>,
}

impl Unasked {
    /// How long after the dialog appears keys are still typing begun
    /// before it.
    pub const SETTLE: Duration = Duration::from_millis(1000);

    /// Keys closer together than this are typing, not an answer.
    pub const PAUSE: Duration = Duration::from_millis(500);

    pub fn new(shown: Instant) -> Self {
        Self { shown, last: None }
    }

    /// Whether `chord`, which a read made `at` brought, answers the dialog
    /// whose keys are `keys`; if not, it is the pane's.
    pub fn answers(&mut self, chord: &Chord, keys: &[char], at: Instant) -> bool {
        use twyx_core::keys::Key;
        let typing = at < self.shown + Self::SETTLE
            || self
                .last
                .is_some_and(|last| at.saturating_duration_since(last) < Self::PAUSE);
        self.last = Some(at);
        if chord.ctrl || chord.alt {
            return false;
        }
        match chord.key {
            Key::Escape => true,
            Key::Char(ch) => !typing && keys.contains(&ch),
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kitty(code: KeyCode, kind: KeyKind) -> KeyEvent {
        KeyEvent {
            code,
            mods: Modifiers::empty(),
            kind,
            text: None,
            shifted: None,
            base: None,
        }
    }

    #[test]
    fn a_key_the_keymap_took_once_sends_no_repeat_and_no_release() {
        let mut held = Held::default();
        let now = Instant::now();
        let g = KeyCode::Char('g');
        assert_eq!(held.next(&kitty(g, KeyKind::Press), now), Next::Press);
        held.pressed(g, Modifiers::empty(), Route::Once, now);
        assert_eq!(held.next(&kitty(g, KeyKind::Repeat), now), Next::Drop);
        assert_eq!(held.next(&kitty(g, KeyKind::Release), now), Next::Drop);
        // Released, it is a fresh key again.
        assert_eq!(held.next(&kitty(g, KeyKind::Repeat), now), Next::Press);
    }

    #[test]
    fn a_key_a_pane_took_is_released_to_that_pane() {
        let mut held = Held::default();
        let now = Instant::now();
        let j = KeyCode::Char('j');
        held.pressed(j, Modifiers::empty(), Route::Pane(7), now);
        assert_eq!(held.next(&kitty(j, KeyKind::Repeat), now), Next::Press);
        held.pressed(j, Modifiers::empty(), Route::Pane(7), now);
        assert_eq!(held.next(&kitty(j, KeyKind::Release), now), Next::Pane(7));
        assert_eq!(held.next(&kitty(j, KeyKind::Release), now), Next::Drop);
    }

    #[test]
    fn a_key_typed_before_the_shown_pane_was_known_is_typed_again() {
        // Typed while the client attaches, `echo ready` went to the focused
        // pane; an `e` typed a moment later is a new key, not a repeat.
        let mut held = Held::default();
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let e = KeyCode::Char('e');
        let press = kitty(e, KeyKind::Press);
        assert_eq!(held.next(&press, at(0)), Next::Press);
        held.pressed(e, Modifiers::empty(), Route::Focused, at(0));
        assert_eq!(held.next(&press, at(0)), Next::Press);
        held.pressed(e, Modifiers::empty(), Route::Focused, at(0));
        assert_eq!(held.next(&press, at(60)), Next::Press);
        assert_eq!(held.next(&kitty(e, KeyKind::Repeat), at(70)), Next::Press);
        assert_eq!(held.next(&kitty(e, KeyKind::Release), at(80)), Next::Drop);
    }

    #[test]
    fn a_key_held_in_a_sticky_mode_repeats_but_is_not_released_to_a_pane() {
        let mut held = Held::default();
        let now = Instant::now();
        let h = KeyCode::Char('h');
        held.pressed(h, Modifiers::empty(), Route::Again, now);
        assert_eq!(held.next(&kitty(h, KeyKind::Repeat), now), Next::Press);
        assert_eq!(held.next(&kitty(h, KeyKind::Release), now), Next::Drop);
    }

    #[test]
    fn a_release_nobody_saw_pressed_is_dropped() {
        let mut held = Held::default();
        let now = Instant::now();
        assert_eq!(
            held.next(&kitty(KeyCode::Char('z'), KeyKind::Release), now),
            Next::Drop
        );
    }

    #[test]
    fn a_shifted_letter_is_released_by_its_small_letter() {
        let mut held = Held::default();
        let now = Instant::now();
        held.pressed(KeyCode::Char('A'), Modifiers::empty(), Route::Pane(1), now);
        assert_eq!(
            held.next(&kitty(KeyCode::Char('a'), KeyKind::Release), now),
            Next::Pane(1)
        );
    }

    #[test]
    fn only_the_last_keys_are_remembered() {
        let mut held = Held::default();
        let now = Instant::now();
        for ch in ('a'..='z').chain('0'..='9') {
            held.pressed(KeyCode::Char(ch), Modifiers::empty(), Route::Once, now);
        }
        assert_eq!(held.keys.len(), Held::LIMIT);
        held.clear();
        assert_eq!(
            held.next(&kitty(KeyCode::Char('9'), KeyKind::Repeat), now),
            Next::Press
        );
    }

    #[test]
    fn presses_of_a_key_twyx_took_that_come_as_fast_as_auto_repeat_are_repeats() {
        // A terminal without event types sends a held prefix as presses:
        // the first after the repeat delay, then one every 30 ms or so.
        let mut held = Held::default();
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let g = KeyCode::Char('g');
        let press = kitty(g, KeyKind::Press);
        assert_eq!(held.next(&press, at(0)), Next::Press);
        held.pressed(g, Modifiers::empty(), Route::Once, at(0));
        // The first repeat looks like a second press: the prefix twice,
        // which sends it to the pane.
        assert_eq!(held.next(&press, at(500)), Next::Press);
        held.pressed(g, Modifiers::empty(), Route::Pane(1), at(500));
        // The next opens command mode again, and the rest do nothing.
        assert_eq!(held.next(&press, at(530)), Next::Press);
        held.pressed(g, Modifiers::empty(), Route::Once, at(530));
        for ms in (560..2000).step_by(30) {
            assert_eq!(held.next(&press, at(ms)), Next::Drop, "at {ms} ms");
        }
        // Let go and pressed again, it is a press.
        assert_eq!(held.next(&press, at(2200)), Next::Press);
    }

    #[test]
    fn a_quick_second_press_of_a_key_twyx_took_is_a_press() {
        let mut held = Held::default();
        let start = Instant::now();
        let g = KeyCode::Char('g');
        held.pressed(g, Modifiers::empty(), Route::Once, start);
        let again = start + Duration::from_millis(150);
        assert_eq!(held.next(&kitty(g, KeyKind::Press), again), Next::Press);
        // A double tap of the prefix, however fast, sends it to the pane.
        for gap in [10, 30, 60] {
            let mut held = Held::default();
            held.pressed(g, Modifiers::CTRL, Route::Once, start);
            let mut prefix = kitty(g, KeyKind::Press);
            prefix.mods = Modifiers::CTRL;
            let again = start + Duration::from_millis(gap);
            assert_eq!(held.next(&prefix, again), Next::Press, "{gap} ms");
        }
    }

    #[test]
    fn presses_that_came_in_one_read_each_count() {
        // The prefix twice in one read, over a slow link: the second sends
        // the prefix to the pane, and the next key is the pane's.
        let mut held = Held::default();
        let read = Instant::now();
        let g = KeyCode::Char('g');
        let mut prefix = kitty(g, KeyKind::Press);
        prefix.mods = Modifiers::CTRL;
        assert_eq!(held.next(&prefix, read), Next::Press);
        held.pressed(g, Modifiers::CTRL, Route::Once, read);
        assert_eq!(held.next(&prefix, read), Next::Press);
        // A read a moment later is auto-repeat again.
        held.pressed(g, Modifiers::CTRL, Route::Once, read);
        let later = read + Duration::from_millis(30);
        assert_eq!(held.next(&prefix, later), Next::Drop);
    }

    #[test]
    fn the_same_key_with_other_modifiers_is_another_key() {
        let mut held = Held::default();
        let start = Instant::now();
        let g = KeyCode::Char('g');
        held.pressed(g, Modifiers::CTRL, Route::Once, start);
        let soon = start + Duration::from_millis(20);
        assert_eq!(held.next(&kitty(g, KeyKind::Press), soon), Next::Press);
        // Caps lock is not a modifier of the chord.
        let mut locked = kitty(g, KeyKind::Press);
        locked.mods = Modifiers::CTRL | Modifiers::CAPS_LOCK;
        held.pressed(g, Modifiers::CTRL, Route::Once, start);
        assert_eq!(held.next(&locked, soon), Next::Drop);
    }

    #[test]
    fn fast_presses_of_a_key_for_a_pane_or_a_sticky_mode_all_count() {
        let mut held = Held::default();
        let start = Instant::now();
        for (code, route) in [
            (KeyCode::Char('j'), Route::Pane(3)),
            (KeyCode::Char('h'), Route::Again),
        ] {
            for ms in (0..300).step_by(30) {
                let at = start + Duration::from_millis(ms);
                assert_eq!(held.next(&kitty(code, KeyKind::Press), at), Next::Press);
                held.pressed(code, Modifiers::empty(), route, at);
            }
        }
    }

    #[test]
    fn typing_never_answers_a_question_twyx_asked_unbidden() {
        use twyx_core::keys::Chord;
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let y: Chord = "y".parse().expect("a key");
        // Typed as twyx starts.
        assert!(!Unasked::new(start).answers(&y, &['y'], at(200)));
        // The `y` of `echo hey`, typed at a person's pace later on.
        let mut unasked = Unasked::new(start);
        for (n, ch) in "echo hey".chars().enumerate() {
            let key = Chord::plain(twyx_core::keys::Key::Char(ch));
            let ms = 3000 + 150 * n as u64;
            assert!(!unasked.answers(&key, &['y'], at(ms)), "{ch}");
        }
        // Any key but the answer is the pane's.
        let e: Chord = "e".parse().expect("a key");
        assert!(!Unasked::new(start).answers(&e, &['y'], at(3000)));
        // `y` on its own once the dialog is up, and `esc` any time, answer.
        assert!(Unasked::new(start).answers(&y, &['y'], at(3000)));
        let esc: Chord = "esc".parse().expect("a key");
        assert!(Unasked::new(start).answers(&esc, &['y'], at(10)));
    }

    /// The keys a kitty keyboard terminal's `bytes` make, as the client
    /// sends them to a pane.
    fn read(bytes: &[u8]) -> Vec<KeyEvent> {
        use crate::reader::{Framer, Incoming, Timings};
        let mut framer = Framer::new(Timings::for_terminal(true));
        let start = Instant::now();
        let mut incoming = framer.push(bytes, start);
        incoming.extend(framer.expire(start + Duration::from_secs(60)));
        incoming
            .into_iter()
            .filter_map(|Incoming { event, base }| match event {
                Event::Key(key) => key_event(key, base),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn chords_on_a_russian_layout_are_their_base_layout_keys() {
        use twyx_core::keys::{Chord, Key, Keymap, Mode, Outcome};
        let chords = |bytes: &[u8]| -> Vec<Chord> {
            read(bytes).iter().filter_map(KeyEvent::chord).collect()
        };
        // Ctrl with `ф` and alt with `ф`, on the base layout's `a` key.
        assert_eq!(
            chords(b"\x1b[1092::97;5u\x1b[1092::97;3u"),
            [
                Chord::ctrl(Key::Char('a')),
                Chord {
                    alt: true,
                    ..Chord::plain(Key::Char('a'))
                }
            ]
        );
        // The pane still gets the layout's key, with its base layout key.
        let [ctrl] = read(b"\x1b[1092::97;5u").try_into().expect("one key");
        assert_eq!(
            (ctrl.code, ctrl.mods, ctrl.base),
            (KeyCode::Char('ф'), Modifiers::CTRL, Some('a'))
        );
        // Plain `ф` is typed as `ф`.
        let [plain] = read("ф".as_bytes()).try_into().expect("one key");
        assert_eq!(plain.code, KeyCode::Char('ф'));
        assert_eq!(plain.text.as_deref(), Some("ф"));
        assert_eq!(plain.chord(), Some(Chord::plain(Key::Char('ф'))));
        // Ctrl with `п`, on the base layout's `g`, is the prefix.
        let mut keymap = Keymap::default();
        let [prefix] = chords(b"\x1b[1087::103;5u").try_into().expect("one chord");
        assert_eq!(prefix, keymap.prefix);
        assert_eq!(keymap.press(prefix), Outcome::Consumed);
        assert_eq!(keymap.mode(), Mode::Command);
    }

    #[test]
    fn ctrl_bracket_from_a_kitty_terminal_leaves_a_mode_and_reaches_a_pane_as_sent() {
        use twyx_core::keys::{Chord, Key, Keymap, Mode, Outcome};
        let [key] = read(b"\x1b[91;5u").try_into().expect("one key");
        assert_eq!((key.code, key.mods), (KeyCode::Char('['), Modifiers::CTRL));
        let chord = key.chord().expect("a chord");
        assert_eq!(chord, Chord::plain(Key::Escape));
        for mode in [Mode::Command, Mode::Copy, Mode::Workspace] {
            let mut keymap = Keymap::default();
            keymap.open(mode);
            assert_eq!(keymap.press(chord), Outcome::Consumed, "{mode:?}");
            assert_eq!(keymap.mode(), Mode::Normal, "{mode:?}");
        }
    }

    #[test]
    fn a_plain_key_carries_the_text_a_pane_would_insert() {
        let event = to_input(Event::Key(CrosstermKey::new(
            CrosstermCode::Char('a'),
            CrosstermModifiers::empty(),
        )))
        .expect("a key event");
        let InputEvent::Key(key) = event else {
            panic!("expected a key");
        };
        assert_eq!(key.code, KeyCode::Char('a'));
        assert_eq!(key.text.as_deref(), Some("a"));
        assert_eq!(key.kind, KeyKind::Press);
    }

    #[test]
    fn ctrl_carries_no_text_so_the_encoder_can_send_a_control_byte() {
        let event = to_input(Event::Key(CrosstermKey::new(
            CrosstermCode::Char('c'),
            CrosstermModifiers::CONTROL,
        )))
        .expect("a key event");
        let InputEvent::Key(key) = event else {
            panic!("expected a key");
        };
        assert_eq!(key.text, None);
        assert!(key.mods.contains(Modifiers::CTRL));
    }

    #[test]
    fn a_legacy_back_tab_is_a_shifted_tab() {
        for mods in [CrosstermModifiers::SHIFT, CrosstermModifiers::NONE] {
            let event = to_input(Event::Key(CrosstermKey::new(CrosstermCode::BackTab, mods)))
                .expect("a key event");
            let InputEvent::Key(key) = event else {
                panic!("expected a key");
            };
            assert_eq!(key.code, KeyCode::Tab);
            assert!(key.mods.contains(Modifiers::SHIFT));
        }
    }

    #[test]
    fn a_shifted_tab_keeps_its_shift() {
        let event = to_input(Event::Key(CrosstermKey::new(
            CrosstermCode::Tab,
            CrosstermModifiers::SHIFT,
        )))
        .expect("a key event");
        let InputEvent::Key(key) = event else {
            panic!("expected a key");
        };
        assert_eq!(key.code, KeyCode::Tab);
        assert!(key.mods.contains(Modifiers::SHIFT));
    }

    #[test]
    fn a_scroll_becomes_a_wheel_press_at_the_cell() {
        let event = to_input(Event::Mouse(CrosstermMouse {
            kind: CrosstermMouseKind::ScrollUp,
            column: 3,
            row: 4,
            modifiers: CrosstermModifiers::empty(),
        }))
        .expect("a mouse event");
        let InputEvent::Mouse(mouse) = event else {
            panic!("expected a mouse");
        };
        assert_eq!(mouse.button, MouseButton::WheelUp);
        assert_eq!(mouse.action, MouseAction::Press);
        assert_eq!((mouse.col, mouse.row), (3, 4));
    }

    #[test]
    fn a_paste_and_a_focus_change_pass_straight_through() {
        assert_eq!(
            to_input(Event::Paste("hi".to_owned())),
            Some(InputEvent::Paste("hi".to_owned()))
        );
        assert_eq!(to_input(Event::FocusGained), Some(InputEvent::Focus(true)));
        assert_eq!(to_input(Event::Resize(10, 10)), None);
    }
}
