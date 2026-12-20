//! Turns outer terminal events into the input events a pane receives, and
//! keeps each held key's repeats and release with whatever took its press.

use crossterm::event::{
    Event, KeyCode as CrosstermCode, KeyEvent as CrosstermKey, KeyEventKind as CrosstermKind,
    KeyModifiers as CrosstermModifiers, MouseButton as CrosstermButton,
    MouseEvent as CrosstermMouse, MouseEventKind as CrosstermMouseKind,
};
use twyx_protocol::input::{
    InputEvent, KeyCode, KeyEvent, KeyKind, Modifiers, MouseAction, MouseButton, MouseEvent,
};

/// One outer terminal event, as an input event for the pane.
pub fn to_input(event: Event) -> Option<InputEvent> {
    match event {
        Event::Key(key) => key_event(key).map(InputEvent::Key),
        Event::Mouse(mouse) => mouse_event(mouse).map(InputEvent::Mouse),
        Event::Paste(text) => Some(InputEvent::Paste(text)),
        Event::FocusGained => Some(InputEvent::Focus(true)),
        Event::FocusLost => Some(InputEvent::Focus(false)),
        Event::Resize(_, _) => None,
    }
}

fn key_event(key: CrosstermKey) -> Option<KeyEvent> {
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
        base: None,
    })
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

/// The keys held now and where each one's press went, so a key twyx takes
/// is all twyx's: its repeats do not toggle a mode back, and its release
/// does not reach a pane as a stray key.
#[derive(Debug, Default)]
pub struct Held {
    keys: Vec<(KeyCode, Route)>,
}

impl Held {
    /// The most keys held at once that are remembered.
    const LIMIT: usize = 32;

    /// What to do with `key`, before it is handled.
    pub fn next(&mut self, key: &KeyEvent) -> Next {
        let code = same_key(key.code);
        match key.kind {
            KeyKind::Press => Next::Press,
            // A repeat whose press is unknown, say from before a
            // reconnect, is a press.
            KeyKind::Repeat => match self.route(code) {
                Some(Route::Once) => Next::Drop,
                _ => Next::Press,
            },
            KeyKind::Release => {
                let route = self.route(code);
                self.keys.retain(|(held, _)| *held != code);
                match route {
                    Some(Route::Pane(pane)) => Next::Pane(pane),
                    _ => Next::Drop,
                }
            }
        }
    }

    /// Notes where a press or repeat of `code` went.
    pub fn pressed(&mut self, code: KeyCode, route: Route) {
        let code = same_key(code);
        self.keys.retain(|(held, _)| *held != code);
        if self.keys.len() == Self::LIMIT {
            self.keys.remove(0);
        }
        self.keys.push((code, route));
    }

    /// Forgets every held key, when the keys' targets are gone.
    pub fn clear(&mut self) {
        self.keys.clear();
    }

    fn route(&self, code: KeyCode) -> Option<Route> {
        self.keys
            .iter()
            .find(|(held, _)| *held == code)
            .map(|(_, route)| *route)
    }
}

/// The key as presses and releases both name it: a shifted letter is sent
/// as its capital when pressed and as its small letter when released.
fn same_key(code: KeyCode) -> KeyCode {
    match code {
        KeyCode::Char(ch) => KeyCode::Char(ch.to_ascii_lowercase()),
        code => code,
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
        let g = KeyCode::Char('g');
        assert_eq!(held.next(&kitty(g, KeyKind::Press)), Next::Press);
        held.pressed(g, Route::Once);
        assert_eq!(held.next(&kitty(g, KeyKind::Repeat)), Next::Drop);
        assert_eq!(held.next(&kitty(g, KeyKind::Release)), Next::Drop);
        // Released, it is a fresh key again.
        assert_eq!(held.next(&kitty(g, KeyKind::Repeat)), Next::Press);
    }

    #[test]
    fn a_key_a_pane_took_is_released_to_that_pane() {
        let mut held = Held::default();
        let j = KeyCode::Char('j');
        held.pressed(j, Route::Pane(7));
        assert_eq!(held.next(&kitty(j, KeyKind::Repeat)), Next::Press);
        held.pressed(j, Route::Pane(7));
        assert_eq!(held.next(&kitty(j, KeyKind::Release)), Next::Pane(7));
        assert_eq!(held.next(&kitty(j, KeyKind::Release)), Next::Drop);
    }

    #[test]
    fn a_key_held_in_a_sticky_mode_repeats_but_is_not_released_to_a_pane() {
        let mut held = Held::default();
        let h = KeyCode::Char('h');
        held.pressed(h, Route::Again);
        assert_eq!(held.next(&kitty(h, KeyKind::Repeat)), Next::Press);
        assert_eq!(held.next(&kitty(h, KeyKind::Release)), Next::Drop);
    }

    #[test]
    fn a_release_nobody_saw_pressed_is_dropped() {
        let mut held = Held::default();
        assert_eq!(
            held.next(&kitty(KeyCode::Char('z'), KeyKind::Release)),
            Next::Drop
        );
    }

    #[test]
    fn a_shifted_letter_is_released_by_its_small_letter() {
        let mut held = Held::default();
        held.pressed(KeyCode::Char('A'), Route::Pane(1));
        assert_eq!(
            held.next(&kitty(KeyCode::Char('a'), KeyKind::Release)),
            Next::Pane(1)
        );
    }

    #[test]
    fn only_the_last_keys_are_remembered() {
        let mut held = Held::default();
        for ch in ('a'..='z').chain('0'..='9') {
            held.pressed(KeyCode::Char(ch), Route::Once);
        }
        assert_eq!(held.keys.len(), Held::LIMIT);
        held.clear();
        assert_eq!(
            held.next(&kitty(KeyCode::Char('9'), KeyKind::Repeat)),
            Next::Press
        );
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
