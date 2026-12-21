//! Input events. Clients send these, never bytes.

use bitflags::bitflags;
use serde::{Deserialize, Serialize};
use twyx_core::keys::{Chord, Key};

bitflags! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
    pub struct Modifiers: u16 {
        const SHIFT = 1 << 0;
        const CTRL = 1 << 1;
        const ALT = 1 << 2;
        const SUPER = 1 << 3;
        const HYPER = 1 << 4;
        const META = 1 << 5;
        const CAPS_LOCK = 1 << 6;
        const NUM_LOCK = 1 << 7;
    }
}

/// The key itself, apart from the text it produced.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum KeyCode {
    /// A character key in the current layout, unshifted where the layout has one.
    Char(char),
    Enter,
    Tab,
    Backspace,
    Escape,
    Delete,
    Insert,
    Home,
    End,
    PageUp,
    PageDown,
    Up,
    Down,
    Left,
    Right,
    /// A numbered function key, F1 to F35.
    F(u8),
    /// A key with no name in this model.
    Unidentified,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum KeyKind {
    #[default]
    Press,
    Repeat,
    Release,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyEvent {
    pub code: KeyCode,
    pub mods: Modifiers,
    pub kind: KeyKind,
    /// The text this key produced in the current layout, if any.
    pub text: Option<String>,
    /// The key this one is on the same physical key as, shifted.
    pub shifted: Option<char>,
    /// The key this one is on the same physical key as, unshifted.
    pub base: Option<char>,
}

impl KeyEvent {
    /// The key as the keymap sees it. A shifted character becomes its own
    /// key: on a US layout, shift with `\` is `|`. Releases have none.
    ///
    /// A Ctrl or Alt chord on a key outside ASCII is the key the base
    /// layout has there, when the terminal said: ctrl with `ф` on a Russian
    /// layout is `ctrl-a`, the control byte a legacy terminal sends for it,
    /// so the prefix and the modes work on any layout. And `ctrl-[` is
    /// Escape, as it is in a legacy terminal, so it leaves a mode or a
    /// dialog in every terminal. The pane still gets the key as it came.
    pub fn chord(&self) -> Option<Chord> {
        if self.kind == KeyKind::Release {
            return None;
        }
        let ctrl = self.mods.contains(Modifiers::CTRL);
        let alt = self.mods.contains(Modifiers::ALT);
        let mut shift = self.mods.contains(Modifiers::SHIFT);
        let key = match self.code {
            KeyCode::Char(ch) => {
                let base = self
                    .base
                    .filter(|base| (ctrl || alt) && !ch.is_ascii() && base.is_ascii_graphic());
                let ch = match (shift, self.shifted, base) {
                    // The base layout's shifted keys are not known past its
                    // letters: shift stays on any other base key.
                    (true, _, Some(base)) if base.is_ascii_lowercase() => base.to_ascii_uppercase(),
                    (_, _, Some(base)) => base,
                    (true, Some(shifted), None) => shifted,
                    (true, None, None) if ch.is_ascii_lowercase() => ch.to_ascii_uppercase(),
                    _ => ch,
                };
                if ch != ' ' && (base.is_none() || ch.is_ascii_alphabetic()) {
                    shift = false;
                }
                Key::Char(ch)
            }
            KeyCode::Enter => Key::Enter,
            KeyCode::Tab => Key::Tab,
            KeyCode::Backspace => Key::Backspace,
            KeyCode::Escape => Key::Escape,
            KeyCode::Delete => Key::Delete,
            KeyCode::Insert => Key::Insert,
            KeyCode::Home => Key::Home,
            KeyCode::End => Key::End,
            KeyCode::PageUp => Key::PageUp,
            KeyCode::PageDown => Key::PageDown,
            KeyCode::Up => Key::Up,
            KeyCode::Down => Key::Down,
            KeyCode::Left => Key::Left,
            KeyCode::Right => Key::Right,
            KeyCode::F(number) => Key::F(number),
            KeyCode::Unidentified => return None,
        };
        let chord = Chord {
            key,
            ctrl,
            alt,
            shift,
        };
        Some(chord.as_taken())
    }

    pub fn press(code: KeyCode, mods: Modifiers) -> Self {
        Self {
            code,
            mods,
            kind: KeyKind::Press,
            text: None,
            shifted: None,
            base: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MouseButton {
    Left,
    Middle,
    Right,
    WheelUp,
    WheelDown,
    WheelLeft,
    WheelRight,
    Back,
    Forward,
    /// No button, for a bare motion event.
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MouseAction {
    Press,
    Release,
    Motion,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MouseEvent {
    /// Zero-based cell column inside the pane.
    pub col: u16,
    /// Zero-based cell row inside the pane.
    pub row: u16,
    pub button: MouseButton,
    pub action: MouseAction,
    pub mods: Modifiers,
    pub pixel_col: Option<u16>,
    pub pixel_row: Option<u16>,
}

/// One input event for a pane.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum InputEvent {
    Key(KeyEvent),
    Mouse(MouseEvent),
    /// Text pasted as one unit.
    Paste(String),
    Focus(bool),
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: KeyCode, mods: Modifiers, base: Option<char>) -> KeyEvent {
        KeyEvent {
            base,
            ..KeyEvent::press(code, mods)
        }
    }

    #[test]
    fn a_chord_on_another_layout_is_its_base_layout_key() {
        let ef = KeyCode::Char('ф');
        assert_eq!(
            key(ef, Modifiers::CTRL, Some('a')).chord(),
            Some(Chord::ctrl(Key::Char('a')))
        );
        assert_eq!(
            key(ef, Modifiers::ALT, Some('a')).chord(),
            Some(Chord {
                alt: true,
                ..Chord::plain(Key::Char('a'))
            })
        );
        // With shift, a letter's capital, as on the base layout.
        assert_eq!(
            key(
                KeyCode::Char('Ф'),
                Modifiers::CTRL | Modifiers::SHIFT,
                Some('a')
            )
            .chord(),
            Some(Chord::ctrl(Key::Char('A')))
        );
        // Typing with no Ctrl or Alt is the layout's own character.
        assert_eq!(
            key(ef, Modifiers::empty(), Some('a')).chord(),
            Some(Chord::plain(Key::Char('ф')))
        );
        // A terminal that does not say the base key: the key as it came.
        assert_eq!(
            key(ef, Modifiers::CTRL, None).chord(),
            Some(Chord::ctrl(Key::Char('ф')))
        );
    }

    #[test]
    fn ctrl_bracket_is_escape_to_twyx() {
        let bracket = KeyCode::Char('[');
        assert_eq!(
            key(bracket, Modifiers::CTRL, None).chord(),
            Some(Chord::plain(Key::Escape))
        );
        assert_eq!(
            key(bracket, Modifiers::CTRL | Modifiers::ALT, None).chord(),
            Some(Chord {
                alt: true,
                ..Chord::plain(Key::Escape)
            })
        );
        // On a Russian layout, the `х` key is the base layout's `[`.
        assert_eq!(
            key(KeyCode::Char('х'), Modifiers::CTRL, Some('[')).chord(),
            Some(Chord::plain(Key::Escape))
        );
        assert_eq!(
            key(bracket, Modifiers::empty(), None).chord(),
            Some(Chord::plain(Key::Char('[')))
        );
    }
}
