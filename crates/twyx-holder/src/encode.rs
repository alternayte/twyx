//! Turns input events into the bytes a pane receives.
//!
//! One encoder serves both clients. It follows the pane's current modes:
//! legacy keys, the kitty keyboard protocol, every mouse encoding, bracketed
//! paste and focus events.

use twyx_protocol::grid::{Modes, MouseEncoding, MouseMode};
use twyx_protocol::input::{
    InputEvent, KeyCode, KeyEvent, KeyKind, Modifiers, MouseAction, MouseButton, MouseEvent,
};

const KITTY_DISAMBIGUATE: u8 = 1 << 0;
const KITTY_EVENT_TYPES: u8 = 1 << 1;
const KITTY_ALTERNATE_KEYS: u8 = 1 << 2;
const KITTY_ALL_KEYS: u8 = 1 << 3;
const KITTY_TEXT: u8 = 1 << 4;

pub fn encode(event: &InputEvent, modes: &Modes, out: &mut Vec<u8>) {
    match event {
        InputEvent::Key(key) => encode_key(key, modes, out),
        InputEvent::Mouse(mouse) => encode_mouse(mouse, modes, out),
        InputEvent::Paste(text) => encode_paste(text, modes, out),
        InputEvent::Focus(focused) => encode_focus(*focused, modes, out),
    }
}

/// A paste, as text and never as keys: every control byte but tab and the
/// line ends is a space, as xterm pastes without `allowPasteControls` and
/// as Ghostty pastes. So no ESC in the clipboard can end a bracketed paste
/// early and run what follows (`ESC [201~` is never sent but as the end),
/// and no ctrl-c, ctrl-u or ctrl-z in it reaches the program as a key.
fn encode_paste(text: &str, modes: &Modes, out: &mut Vec<u8>) {
    if modes.bracketed_paste {
        out.extend_from_slice(b"\x1b[200~");
        out.extend(text.bytes().map(pasted_byte));
        out.extend_from_slice(b"\x1b[201~");
    } else {
        // Line ends as the Enter key sends them, as xterm and Ghostty paste
        // into a program that did not ask for bracketed paste.
        let text = text.replace("\r\n", "\r").replace('\n', "\r");
        out.extend(text.bytes().map(pasted_byte));
    }
}

/// One byte of pasted UTF-8 text as it is sent. A control byte is never
/// part of a longer character, so the text stays valid UTF-8.
fn pasted_byte(byte: u8) -> u8 {
    match byte {
        b'\t' | b'\n' | b'\r' => byte,
        0x00..=0x1f | 0x7f => b' ',
        _ => byte,
    }
}

fn encode_focus(focused: bool, modes: &Modes, out: &mut Vec<u8>) {
    if modes.focus_events {
        out.extend_from_slice(if focused { b"\x1b[I" } else { b"\x1b[O" });
    }
}

fn encode_key(key: &KeyEvent, modes: &Modes, out: &mut Vec<u8>) {
    let kitty = modes.kitty_keyboard;
    let event_types = kitty & KITTY_EVENT_TYPES != 0;

    let release = key.kind == KeyKind::Release;
    if release && !event_types {
        // A legacy pane never sees key releases.
        return;
    }
    if release
        && kitty & KITTY_ALL_KEYS == 0
        && matches!(
            key.code,
            KeyCode::Enter | KeyCode::Tab | KeyCode::Backspace | KeyCode::Unidentified
        )
    {
        // Kitty reports these releases only with all keys as escape codes,
        // so a shell still works after an app left event types on.
        return;
    }

    if let Some(sequence) = function_key(key, modes) {
        out.extend_from_slice(&sequence);
        return;
    }

    // A release has no legacy form: as text it would type the key again.
    if release
        || kitty & KITTY_ALL_KEYS != 0
        || (kitty & KITTY_DISAMBIGUATE != 0 && disambiguation_needed(key))
    {
        encode_kitty(key, modes, out);
        return;
    }

    encode_legacy(key, out);
}

/// The keys the kitty protocol reports by code once a pane asks to
/// disambiguate: escape, and every text key with a modifier that shift alone
/// does not explain, such as `ctrl-i` or `alt-a`. Enter, tab and backspace
/// keep their legacy bytes unless a modifier is held, as kitty and Ghostty
/// send them, so a shell still works after a program left the mode on.
fn disambiguation_needed(key: &KeyEvent) -> bool {
    let mods = key.mods - (Modifiers::CAPS_LOCK | Modifiers::NUM_LOCK);
    match key.code {
        KeyCode::Escape => true,
        KeyCode::Enter | KeyCode::Tab | KeyCode::Backspace => !mods.is_empty(),
        KeyCode::Char(_) => !(mods - Modifiers::SHIFT).is_empty(),
        _ => false,
    }
}

fn encode_legacy(key: &KeyEvent, out: &mut Vec<u8>) {
    let payload = if let Some(byte) = control_byte(key) {
        vec![byte]
    } else if key.code == KeyCode::Tab && key.mods.contains(Modifiers::SHIFT) {
        b"\x1b[Z".to_vec()
    } else if let Some(text) = key_text(key) {
        text.into_bytes()
    } else {
        // Alt alone would reach the pane as an escape press.
        return;
    };
    if key.mods.contains(Modifiers::ALT) {
        out.push(0x1b);
    }
    out.extend_from_slice(&payload);
}

/// The text a legacy terminal would send for this key. A character with
/// ctrl and no control byte, such as `ctrl-1`, is the character, as xterm
/// and Ghostty send it.
fn key_text(key: &KeyEvent) -> Option<String> {
    if key
        .mods
        .intersects(Modifiers::SUPER | Modifiers::HYPER | Modifiers::META)
    {
        return None;
    }
    if key.mods.contains(Modifiers::CTRL) {
        return match key.code {
            KeyCode::Char(c) => Some(c.to_string()),
            _ => None,
        };
    }
    match key.code {
        KeyCode::Char(c) => Some(
            key.text
                .clone()
                .filter(|text| !text.is_empty())
                .unwrap_or_else(|| c.to_string()),
        ),
        _ => key.text.clone().filter(|text| !text.is_empty()),
    }
}

fn control_byte(key: &KeyEvent) -> Option<u8> {
    let ctrl = key.mods.contains(Modifiers::CTRL);
    match key.code {
        KeyCode::Enter => Some(0x0d),
        KeyCode::Tab if !key.mods.contains(Modifiers::SHIFT) => Some(0x09),
        KeyCode::Backspace => Some(if ctrl { 0x08 } else { 0x7f }),
        KeyCode::Escape => Some(0x1b),
        KeyCode::Char(' ') if ctrl => Some(0x00),
        // A key outside ASCII is the base layout key it is on, as Ghostty
        // and xterm send it: ctrl with `ф` on a Russian layout is ctrl-a.
        KeyCode::Char(c) if ctrl && !c.is_ascii() => control_for(key.base?),
        KeyCode::Char(c) if ctrl => control_for(c),
        _ => None,
    }
}

fn control_for(c: char) -> Option<u8> {
    match c {
        'a'..='z' => Some(c as u8 - b'a' + 1),
        'A'..='Z' => Some(c as u8 - b'A' + 1),
        '@' | '2' => Some(0x00),
        '[' | '3' => Some(0x1b),
        '\\' | '4' => Some(0x1c),
        ']' | '5' => Some(0x1d),
        '^' | '6' => Some(0x1e),
        '_' | '7' | '/' => Some(0x1f),
        '8' => Some(0x7f),
        _ => None,
    }
}

fn encode_kitty(key: &KeyEvent, modes: &Modes, out: &mut Vec<u8>) {
    let kitty = modes.kitty_keyboard;
    let code = match key.code {
        KeyCode::Char(c) => u32::from(unshifted(c, key.mods)),
        KeyCode::Enter => 13,
        KeyCode::Tab => 9,
        KeyCode::Backspace => 127,
        KeyCode::Escape => 27,
        // A key with no kitty code has no release to report.
        _ if key.kind == KeyKind::Release => return,
        _ => return encode_legacy(key, out),
    };

    let mut sequence = format!("\x1b[{code}");
    if kitty & KITTY_ALTERNATE_KEYS != 0 {
        // A shifted letter that typed text is its own shifted key, and so
        // is one shift lowered above, whatever else was held: the client
        // gives no text with alt or ctrl.
        let typed = match key.code {
            KeyCode::Char(c) if key.text.is_some() || u32::from(c) != code => Some(c),
            _ => None,
        };
        let shifted = key.shifted.or(typed).filter(|c| u32::from(*c) != code);
        let base = key.base.filter(|c| u32::from(*c) != code);
        if shifted.is_some() || base.is_some() {
            sequence.push(':');
            if let Some(shifted) = shifted {
                sequence.push_str(&u32::from(shifted).to_string());
            }
            if let Some(base) = base {
                sequence.push(':');
                sequence.push_str(&u32::from(base).to_string());
            }
        }
    }

    let modifiers = modifier_parameter(key.mods);
    let event = (kitty & KITTY_EVENT_TYPES != 0 && key.kind != KeyKind::Press)
        .then(|| event_type(key.kind));
    // A release types nothing, so it carries no text, as in kitty and Ghostty.
    let text = (kitty & KITTY_TEXT != 0 && key.kind != KeyKind::Release)
        .then(|| key.text.as_deref().filter(|text| !text.is_empty()))
        .flatten()
        .map(codepoints);

    // Kitty omits the modifier field when it carries nothing, and leaves
    // it empty when text follows, as Ghostty does.
    if modifiers != "1" || event.is_some() || text.is_some() {
        sequence.push(';');
        if modifiers != "1" || event.is_some() {
            sequence.push_str(&modifiers);
        }
        if let Some(event) = event {
            sequence.push(':');
            sequence.push_str(event);
        }
    }

    if let Some(text) = text {
        sequence.push(';');
        sequence.push_str(&text);
    }

    sequence.push('u');
    out.extend_from_slice(sequence.as_bytes());
}

/// The key a shifted letter is on. Kitty names a key by its unshifted
/// code and reports shift as a modifier: shift with `a` is 97 with shift,
/// never 65. Only letters with one lowercase form are known without the
/// keyboard layout; other characters stay as they are.
fn unshifted(c: char, mods: Modifiers) -> char {
    if !mods.contains(Modifiers::SHIFT) {
        return c;
    }
    let mut lower = c.to_lowercase();
    match (lower.next(), lower.next()) {
        (Some(lower), None) => lower,
        _ => c,
    }
}

fn codepoints(text: &str) -> String {
    let mut out = String::new();
    for (index, c) in text.chars().enumerate() {
        if index > 0 {
            out.push(':');
        }
        out.push_str(&u32::from(c).to_string());
    }
    out
}

fn event_type(kind: KeyKind) -> &'static str {
    match kind {
        KeyKind::Press => "1",
        KeyKind::Repeat => "2",
        KeyKind::Release => "3",
    }
}

/// Cursor, editing and function keys. Their bytes are the same in every mode
/// apart from the modifier parameter.
fn function_key(key: &KeyEvent, modes: &Modes) -> Option<Vec<u8>> {
    let (letter, number) = match key.code {
        KeyCode::Up => ("A", None),
        KeyCode::Down => ("B", None),
        KeyCode::Right => ("C", None),
        KeyCode::Left => ("D", None),
        KeyCode::Home => ("H", None),
        KeyCode::End => ("F", None),
        KeyCode::Insert => ("", Some(2)),
        KeyCode::Delete => ("", Some(3)),
        KeyCode::PageUp => ("", Some(5)),
        KeyCode::PageDown => ("", Some(6)),
        KeyCode::F(1) => ("P", None),
        KeyCode::F(2) => ("Q", None),
        // CSI R is a cursor position report to the program, so F3 with a
        // modifier or under the kitty protocol has the number kitty gave it.
        KeyCode::F(3) if modes.kitty_keyboard != 0 || modifier_parameter(key.mods) != "1" => {
            ("", Some(13))
        }
        KeyCode::F(3) => ("R", None),
        KeyCode::F(4) => ("S", None),
        KeyCode::F(5) => ("", Some(15)),
        KeyCode::F(6) => ("", Some(17)),
        KeyCode::F(7) => ("", Some(18)),
        KeyCode::F(8) => ("", Some(19)),
        KeyCode::F(9) => ("", Some(20)),
        KeyCode::F(10) => ("", Some(21)),
        KeyCode::F(11) => ("", Some(23)),
        KeyCode::F(12) => ("", Some(24)),
        KeyCode::F(13) => ("", Some(25)),
        KeyCode::F(14) => ("", Some(26)),
        KeyCode::F(15) => ("", Some(28)),
        KeyCode::F(16) => ("", Some(29)),
        KeyCode::F(17) => ("", Some(31)),
        KeyCode::F(18) => ("", Some(32)),
        KeyCode::F(19) => ("", Some(33)),
        KeyCode::F(20) => ("", Some(34)),
        _ => return None,
    };

    let modifiers = modifier_parameter(key.mods);
    let types = modes.kitty_keyboard & KITTY_EVENT_TYPES != 0;
    let plain = modifiers == "1" && !(types && key.kind != KeyKind::Press);

    if let Some(number) = number {
        let mut sequence = format!("\x1b[{number}");
        if !plain {
            sequence.push(';');
            sequence.push_str(&modifiers);
            if types && key.kind != KeyKind::Press {
                sequence.push(':');
                sequence.push_str(event_type(key.kind));
            }
        }
        sequence.push('~');
        return Some(sequence.into_bytes());
    }

    if plain {
        // SS3 carries the four function keys that have no numeric form, and
        // every cursor key while the pane asked for application cursor keys.
        if matches!(letter, "P" | "Q" | "R" | "S") || (modes.app_cursor && is_cursor_key(key.code))
        {
            return Some(format!("\x1bO{letter}").into_bytes());
        }
        return Some(format!("\x1b[{letter}").into_bytes());
    }

    let mut sequence = String::from("\x1b[1;");
    sequence.push_str(&modifiers);
    if types && key.kind != KeyKind::Press {
        sequence.push(':');
        sequence.push_str(event_type(key.kind));
    }
    sequence.push_str(letter);
    Some(sequence.into_bytes())
}

fn is_cursor_key(code: KeyCode) -> bool {
    matches!(
        code,
        KeyCode::Up | KeyCode::Down | KeyCode::Left | KeyCode::Right | KeyCode::Home | KeyCode::End
    )
}

fn modifier_parameter(mods: Modifiers) -> String {
    let mut bits = 1_u32;
    bits += u32::from(mods.contains(Modifiers::SHIFT));
    bits += u32::from(mods.contains(Modifiers::ALT)) << 1;
    bits += u32::from(mods.contains(Modifiers::CTRL)) << 2;
    bits += u32::from(mods.contains(Modifiers::SUPER)) << 3;
    bits += u32::from(mods.contains(Modifiers::HYPER)) << 4;
    bits += u32::from(mods.contains(Modifiers::META)) << 5;
    bits += u32::from(mods.contains(Modifiers::CAPS_LOCK)) << 6;
    bits += u32::from(mods.contains(Modifiers::NUM_LOCK)) << 7;
    bits.to_string()
}

fn encode_mouse(mouse: &MouseEvent, modes: &Modes, out: &mut Vec<u8>) {
    if modes.mouse == MouseMode::Off {
        return;
    }
    if mouse.action == MouseAction::Motion
        && mouse.button == MouseButton::None
        && modes.mouse == MouseMode::Click
    {
        return;
    }

    let released = mouse.action == MouseAction::Release;
    let mut button = match mouse.button {
        MouseButton::Left => 0,
        MouseButton::Middle => 1,
        MouseButton::Right => 2,
        MouseButton::WheelUp => 64,
        MouseButton::WheelDown => 65,
        MouseButton::WheelLeft => 66,
        MouseButton::WheelRight => 67,
        MouseButton::Back => 128,
        MouseButton::Forward => 129,
        MouseButton::None => 35,
    };
    if released
        && !matches!(
            modes.mouse_encoding,
            MouseEncoding::Sgr | MouseEncoding::SgrPixels
        )
    {
        button = 3;
    }

    button += u32::from(mouse.mods.contains(Modifiers::SHIFT)) << 2;
    button += u32::from(mouse.mods.contains(Modifiers::ALT)) << 3;
    button += u32::from(mouse.mods.contains(Modifiers::CTRL)) << 4;
    button += u32::from(mouse.action == MouseAction::Motion) << 5;

    let col = u32::from(mouse.col) + 1;
    let row = u32::from(mouse.row) + 1;

    match modes.mouse_encoding {
        MouseEncoding::Sgr => {
            let end = if released { 'm' } else { 'M' };
            out.extend_from_slice(format!("\x1b[<{button};{col};{row}{end}").as_bytes());
        }
        MouseEncoding::SgrPixels => {
            let x = u32::from(mouse.pixel_col.unwrap_or(mouse.col)) + 1;
            let y = u32::from(mouse.pixel_row.unwrap_or(mouse.row)) + 1;
            let end = if released { 'm' } else { 'M' };
            out.extend_from_slice(format!("\x1b[<{button};{x};{y}{end}").as_bytes());
        }
        MouseEncoding::Utf8 => {
            out.extend_from_slice(b"\x1b[M");
            push_wide(out, button + 32);
            push_wide(out, col + 32);
            push_wide(out, row + 32);
        }
        MouseEncoding::Urxvt => {
            out.extend_from_slice(format!("\x1b[{button};{col};{row}M").as_bytes());
        }
        MouseEncoding::X10 => {
            out.extend_from_slice(b"\x1b[M");
            push_byte(out, button);
            push_byte(out, col);
            push_byte(out, row);
        }
    }
}

fn push_byte(out: &mut Vec<u8>, value: u32) {
    out.push(u8::try_from((value + 32).min(255)).unwrap_or(255));
}

fn push_wide(out: &mut Vec<u8>, value: u32) {
    let character = char::from_u32(value).unwrap_or('\u{fffd}');
    let mut buffer = [0_u8; 4];
    out.extend_from_slice(character.encode_utf8(&mut buffer).as_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn modes() -> Modes {
        Modes::default()
    }

    fn key(code: KeyCode, mods: Modifiers) -> InputEvent {
        InputEvent::Key(KeyEvent::press(code, mods))
    }

    fn encode_one(event: &InputEvent, modes: &Modes) -> Vec<u8> {
        let mut out = Vec::new();
        encode(event, modes, &mut out);
        out
    }

    fn text(code: KeyCode, mods: Modifiers, text: &str) -> InputEvent {
        let mut event = KeyEvent::press(code, mods);
        event.text = Some(text.to_owned());
        InputEvent::Key(event)
    }

    #[test]
    fn a_plain_character_is_its_utf8_bytes() {
        assert_eq!(
            encode_one(&text(KeyCode::Char('a'), Modifiers::empty(), "a"), &modes()),
            b"a"
        );
        assert_eq!(
            encode_one(&text(KeyCode::Char('é'), Modifiers::empty(), "é"), &modes()),
            "é".as_bytes()
        );
    }

    #[test]
    fn alt_prefixes_escape_and_ctrl_sends_a_control_byte() {
        assert_eq!(
            encode_one(&text(KeyCode::Char('b'), Modifiers::ALT, "b"), &modes()),
            b"\x1bb"
        );
        assert_eq!(
            encode_one(&key(KeyCode::Char('c'), Modifiers::CTRL), &modes()),
            b"\x03"
        );
        assert_eq!(
            encode_one(&key(KeyCode::Char(' '), Modifiers::CTRL), &modes()),
            b"\x00"
        );
    }

    #[test]
    fn cursor_keys_follow_the_application_cursor_mode() {
        let mut modes = modes();
        assert_eq!(
            encode_one(&key(KeyCode::Up, Modifiers::empty()), &modes),
            b"\x1b[A"
        );
        assert_eq!(
            encode_one(&key(KeyCode::Up, Modifiers::SHIFT), &modes),
            b"\x1b[1;2A"
        );
        modes.app_cursor = true;
        assert_eq!(
            encode_one(&key(KeyCode::Up, Modifiers::empty()), &modes),
            b"\x1bOA"
        );
    }

    #[test]
    fn function_and_editing_keys_use_their_sequences() {
        assert_eq!(
            encode_one(&key(KeyCode::F(5), Modifiers::empty()), &modes()),
            b"\x1b[15~"
        );
        assert_eq!(
            encode_one(&key(KeyCode::F(1), Modifiers::empty()), &modes()),
            b"\x1bOP"
        );
        assert_eq!(
            encode_one(&key(KeyCode::Delete, Modifiers::CTRL), &modes()),
            b"\x1b[3;5~"
        );
        assert_eq!(
            encode_one(&key(KeyCode::Tab, Modifiers::SHIFT), &modes()),
            b"\x1b[Z"
        );
    }

    #[test]
    fn f3_is_never_sent_as_a_cursor_position_report() {
        let mut modes = modes();
        assert_eq!(
            encode_one(&key(KeyCode::F(3), Modifiers::empty()), &modes),
            b"\x1bOR"
        );
        assert_eq!(
            encode_one(&key(KeyCode::F(3), Modifiers::CTRL), &modes),
            b"\x1b[13;5~"
        );
        modes.kitty_keyboard = KITTY_DISAMBIGUATE;
        assert_eq!(
            encode_one(&key(KeyCode::F(3), Modifiers::empty()), &modes),
            b"\x1b[13~"
        );
        assert_eq!(
            encode_one(&key(KeyCode::F(3), Modifiers::CTRL), &modes),
            b"\x1b[13;5~"
        );
    }

    #[test]
    fn ctrl_with_a_key_that_has_no_control_byte_sends_the_key() {
        // Alt with nothing after it would be an escape press.
        for (c, bytes) in [('1', &b"\x1b1"[..]), ('-', b"\x1b-"), ('.', b"\x1b.")] {
            assert_eq!(
                encode_one(
                    &key(KeyCode::Char(c), Modifiers::CTRL | Modifiers::ALT),
                    &modes()
                ),
                bytes,
                "{c:?}"
            );
            assert_eq!(
                encode_one(&key(KeyCode::Char(c), Modifiers::CTRL), &modes()),
                &bytes[1..],
                "{c:?}"
            );
        }
        assert!(
            encode_one(
                &key(KeyCode::Char('x'), Modifiers::SUPER | Modifiers::ALT),
                &modes()
            )
            .is_empty()
        );
    }

    #[test]
    fn kitty_disambiguation_keeps_legacy_enter_tab_and_backspace() {
        // What Neovim 0.11 pushes: disambiguate alone. Kitty and Ghostty send
        // these three as their legacy bytes until a modifier is held.
        let mut modes = modes();
        modes.kitty_keyboard = KITTY_DISAMBIGUATE;
        for (code, legacy) in [
            (KeyCode::Enter, b"\r"),
            (KeyCode::Tab, b"\t"),
            (KeyCode::Backspace, b"\x7f"),
        ] {
            assert_eq!(encode_one(&key(code, Modifiers::empty()), &modes), legacy);
            assert_eq!(
                encode_one(&key(code, Modifiers::CAPS_LOCK), &modes),
                legacy,
                "a lock key is not a modifier here"
            );
        }
        assert_eq!(
            encode_one(&key(KeyCode::Tab, Modifiers::SHIFT), &modes),
            b"\x1b[9;2u"
        );
        assert_eq!(
            encode_one(&key(KeyCode::Backspace, Modifiers::CTRL), &modes),
            b"\x1b[127;5u"
        );
        assert_eq!(
            encode_one(&key(KeyCode::Escape, Modifiers::empty()), &modes),
            b"\x1b[27u"
        );

        // A repeat of enter under event types is still the legacy byte.
        modes.kitty_keyboard = KITTY_DISAMBIGUATE | KITTY_EVENT_TYPES;
        let mut repeat = KeyEvent::press(KeyCode::Enter, Modifiers::empty());
        repeat.kind = KeyKind::Repeat;
        assert_eq!(encode_one(&InputEvent::Key(repeat), &modes), b"\r");

        // All keys reports them by code.
        modes.kitty_keyboard = KITTY_DISAMBIGUATE | KITTY_ALL_KEYS;
        assert_eq!(
            encode_one(&key(KeyCode::Enter, Modifiers::empty()), &modes),
            b"\x1b[13u"
        );
    }

    #[test]
    fn kitty_disambiguation_reports_alt_and_super_keys_by_code() {
        let mut modes = modes();
        modes.kitty_keyboard = KITTY_DISAMBIGUATE;
        assert_eq!(
            encode_one(&text(KeyCode::Char('a'), Modifiers::ALT, "a"), &modes),
            b"\x1b[97;3u"
        );
        assert_eq!(
            encode_one(&text(KeyCode::Char('a'), Modifiers::SUPER, "a"), &modes),
            b"\x1b[97;9u"
        );
        // Shift alone is explained by the text it types.
        assert_eq!(
            encode_one(&text(KeyCode::Char('A'), Modifiers::SHIFT, "A"), &modes),
            b"A"
        );
    }

    /// The bytes Ghostty's own key encoder sends for a press.
    fn ghostty_press(
        key: libghostty_vt::key::Key,
        mods: libghostty_vt::key::Mods,
        text: Option<&str>,
        unshifted: char,
        flags: u8,
    ) -> Vec<u8> {
        use libghostty_vt::key::{Action, Encoder, Event, KittyKeyFlags, Mods};
        let mut event = Event::new().expect("a key event");
        // A key that typed text with shift used shift for it, as a
        // terminal's keyboard layout reports.
        let consumed = if text.is_some() {
            mods & Mods::SHIFT
        } else {
            Mods::empty()
        };
        event
            .set_action(Action::Press)
            .set_key(key)
            .set_mods(mods)
            .set_consumed_mods(consumed)
            .set_utf8(text)
            .set_unshifted_codepoint(unshifted);
        let mut encoder = Encoder::new().expect("a key encoder");
        encoder.set_kitty_flags(KittyKeyFlags::from_bits_truncate(flags));
        let mut out = Vec::with_capacity(64);
        encoder.encode_to_vec(&event, &mut out).expect("encode");
        out
    }

    #[test]
    fn kitty_disambiguation_matches_ghostty() {
        use libghostty_vt::key::{Key, Mods};
        let mut modes = modes();
        for flags in [
            KITTY_DISAMBIGUATE,
            KITTY_DISAMBIGUATE | KITTY_EVENT_TYPES,
            KITTY_DISAMBIGUATE | KITTY_ALL_KEYS,
            KITTY_DISAMBIGUATE | KITTY_ALTERNATE_KEYS,
        ] {
            modes.kitty_keyboard = flags;
            let cases = [
                (
                    KeyCode::Enter,
                    Modifiers::empty(),
                    None,
                    Key::Enter,
                    Mods::empty(),
                    '\0',
                ),
                (
                    KeyCode::Tab,
                    Modifiers::empty(),
                    None,
                    Key::Tab,
                    Mods::empty(),
                    '\0',
                ),
                (
                    KeyCode::Backspace,
                    Modifiers::empty(),
                    None,
                    Key::Backspace,
                    Mods::empty(),
                    '\0',
                ),
                (
                    KeyCode::Escape,
                    Modifiers::empty(),
                    None,
                    Key::Escape,
                    Mods::empty(),
                    '\0',
                ),
                (
                    KeyCode::Enter,
                    Modifiers::SHIFT,
                    None,
                    Key::Enter,
                    Mods::SHIFT,
                    '\0',
                ),
                (
                    KeyCode::Tab,
                    Modifiers::SHIFT,
                    None,
                    Key::Tab,
                    Mods::SHIFT,
                    '\0',
                ),
                (
                    KeyCode::Char('a'),
                    Modifiers::ALT,
                    Some("a"),
                    Key::A,
                    Mods::ALT,
                    'a',
                ),
                (
                    KeyCode::Char('i'),
                    Modifiers::CTRL,
                    None,
                    Key::I,
                    Mods::CTRL,
                    'i',
                ),
                // Crossterm reports a shifted letter as the capital.
                (
                    KeyCode::Char('A'),
                    Modifiers::ALT | Modifiers::SHIFT,
                    Some("A"),
                    Key::A,
                    Mods::ALT | Mods::SHIFT,
                    'a',
                ),
                (
                    KeyCode::Char('A'),
                    Modifiers::CTRL | Modifiers::SHIFT,
                    None,
                    Key::A,
                    Mods::CTRL | Mods::SHIFT,
                    'a',
                ),
                // As the client sends it: no text with alt held.
                (
                    KeyCode::Char('A'),
                    Modifiers::ALT | Modifiers::SHIFT,
                    None,
                    Key::A,
                    Mods::ALT | Mods::SHIFT,
                    'a',
                ),
                (
                    KeyCode::Char('A'),
                    Modifiers::SHIFT,
                    Some("A"),
                    Key::A,
                    Mods::SHIFT,
                    'a',
                ),
            ];
            for (code, mods, text, gkey, gmods, unshifted) in cases {
                let mut event = KeyEvent::press(code, mods);
                event.text = text.map(str::to_owned);
                // The client gives no text with ctrl or alt, where a
                // terminal's layout still gives Ghostty the shifted letter.
                let typed = match code {
                    KeyCode::Char(c) if mods.contains(Modifiers::SHIFT) => Some(c.to_string()),
                    _ => None,
                };
                let gtext = text.or(typed.as_deref());
                assert_eq!(
                    String::from_utf8_lossy(&encode_one(&InputEvent::Key(event), &modes)),
                    String::from_utf8_lossy(&ghostty_press(gkey, gmods, gtext, unshifted, flags)),
                    "{code:?} {mods:?} under flags {flags}"
                );
            }
        }
    }

    #[test]
    fn kitty_disambiguation_names_the_ambiguous_keys() {
        let mut modes = modes();
        modes.kitty_keyboard = KITTY_DISAMBIGUATE;
        assert_eq!(
            encode_one(&key(KeyCode::Char('i'), Modifiers::CTRL), &modes),
            b"\x1b[105;5u"
        );
        assert_eq!(
            encode_one(&key(KeyCode::Enter, Modifiers::SHIFT), &modes),
            b"\x1b[13;2u"
        );
        assert_eq!(
            encode_one(
                &key(KeyCode::Char('x'), Modifiers::CTRL | Modifiers::SHIFT),
                &modes
            ),
            b"\x1b[120;6u"
        );
        // The keys behind 0x1c to 0x1f, which Neovim needs by these names
        // for `ctrl-\ ctrl-n`, tag jumps and `ctrl-_` mappings.
        for (c, sequence, byte) in [
            ('\\', &b"\x1b[92;5u"[..], 0x1c),
            (']', b"\x1b[93;5u", 0x1d),
            ('^', b"\x1b[94;5u", 0x1e),
            ('_', b"\x1b[95;5u", 0x1f),
        ] {
            let chord = key(KeyCode::Char(c), Modifiers::CTRL);
            assert_eq!(encode_one(&chord, &modes), sequence, "{c}");
            assert_eq!(encode_one(&chord, &Modes::default()), [byte], "{c}");
        }
    }

    #[test]
    fn kitty_reports_event_types_and_text_when_asked() {
        let mut modes = modes();
        modes.kitty_keyboard = KITTY_ALL_KEYS | KITTY_EVENT_TYPES;
        let mut release = KeyEvent::press(KeyCode::Char('a'), Modifiers::empty());
        release.kind = KeyKind::Release;
        assert_eq!(
            encode_one(&InputEvent::Key(release), &modes),
            b"\x1b[97;1:3u"
        );

        // Text with no modifier leaves the field empty, as kitty and
        // Ghostty send it.
        modes.kitty_keyboard = KITTY_ALL_KEYS | KITTY_TEXT;
        assert_eq!(
            encode_one(&text(KeyCode::Char('a'), Modifiers::empty(), "a"), &modes),
            b"\x1b[97;;97u"
        );
        assert_eq!(
            encode_one(&text(KeyCode::Char('A'), Modifiers::SHIFT, "A"), &modes),
            b"\x1b[97;2;65u"
        );
    }

    fn release(code: KeyCode, mods: Modifiers) -> InputEvent {
        let mut event = KeyEvent::press(code, mods);
        event.kind = KeyKind::Release;
        event.text = match code {
            KeyCode::Char(c) => Some(c.to_string()),
            _ => None,
        };
        InputEvent::Key(event)
    }

    #[test]
    fn a_text_key_release_is_never_typed_again() {
        // Crossterm apps such as Codex push disambiguate and event types
        // without all keys; a release of `j` must not arrive as a second `j`.
        let mut modes = modes();
        for flags in [
            KITTY_EVENT_TYPES,
            KITTY_DISAMBIGUATE | KITTY_EVENT_TYPES,
            KITTY_DISAMBIGUATE | KITTY_EVENT_TYPES | KITTY_ALTERNATE_KEYS,
            // With associated text, a release still carries none.
            KITTY_EVENT_TYPES | KITTY_TEXT,
            KITTY_DISAMBIGUATE
                | KITTY_EVENT_TYPES
                | KITTY_ALTERNATE_KEYS
                | KITTY_ALL_KEYS
                | KITTY_TEXT,
        ] {
            modes.kitty_keyboard = flags;
            assert_eq!(
                encode_one(&release(KeyCode::Char('j'), Modifiers::empty()), &modes),
                b"\x1b[106;1:3u",
                "flags {flags}"
            );
            assert_eq!(
                encode_one(&release(KeyCode::Char('J'), Modifiers::SHIFT), &modes),
                if flags & KITTY_ALTERNATE_KEYS == 0 {
                    &b"\x1b[106;2:3u"[..]
                } else {
                    &b"\x1b[106:74;2:3u"[..]
                },
                "flags {flags}"
            );
            assert_eq!(
                encode_one(&release(KeyCode::Escape, Modifiers::empty()), &modes),
                b"\x1b[27;1:3u",
                "flags {flags}"
            );
        }
    }

    #[test]
    fn enter_tab_and_backspace_releases_need_all_keys() {
        let mut modes = modes();
        modes.kitty_keyboard = KITTY_DISAMBIGUATE | KITTY_EVENT_TYPES;
        for code in [KeyCode::Enter, KeyCode::Tab, KeyCode::Backspace] {
            assert!(encode_one(&release(code, Modifiers::empty()), &modes).is_empty());
        }
        modes.kitty_keyboard = KITTY_ALL_KEYS | KITTY_EVENT_TYPES;
        assert_eq!(
            encode_one(&release(KeyCode::Enter, Modifiers::empty()), &modes),
            b"\x1b[13;1:3u"
        );
    }

    #[test]
    fn a_release_reaches_a_legacy_pane_as_nothing() {
        let mut modes = modes();
        for flags in [0, KITTY_DISAMBIGUATE] {
            modes.kitty_keyboard = flags;
            for code in [KeyCode::Char('j'), KeyCode::Enter, KeyCode::Up] {
                assert!(encode_one(&release(code, Modifiers::empty()), &modes).is_empty());
            }
        }
    }

    #[test]
    fn a_text_key_repeat_still_types_under_event_types() {
        let mut modes = modes();
        modes.kitty_keyboard = KITTY_DISAMBIGUATE | KITTY_EVENT_TYPES;
        let mut repeat = KeyEvent::press(KeyCode::Char('j'), Modifiers::empty());
        repeat.kind = KeyKind::Repeat;
        repeat.text = Some("j".to_owned());
        assert_eq!(encode_one(&InputEvent::Key(repeat), &modes), b"j");
    }

    #[test]
    fn kitty_alternate_keys_are_reported_when_asked() {
        let mut modes = modes();
        modes.kitty_keyboard = KITTY_ALL_KEYS | KITTY_ALTERNATE_KEYS;
        let mut event = KeyEvent::press(KeyCode::Char('a'), Modifiers::SHIFT);
        event.shifted = Some('A');
        assert_eq!(
            encode_one(&InputEvent::Key(event), &modes),
            b"\x1b[97:65;2u"
        );
    }

    #[test]
    fn a_chord_on_another_layout_is_its_base_layout_key_where_a_pane_wants_one() {
        // Ctrl and alt with `ф`, on the base layout's `a` key, as the client
        // gets them from a kitty keyboard terminal on a Russian layout.
        let on_a = |mods| {
            let mut event = KeyEvent::press(KeyCode::Char('ф'), mods);
            event.base = Some('a');
            InputEvent::Key(event)
        };
        let ctrl = on_a(Modifiers::CTRL);
        let alt = on_a(Modifiers::ALT);
        // A legacy pane gets ctrl-a's control byte, as Ghostty sends it, and
        // alt with the layout's character.
        assert_eq!(encode_one(&ctrl, &modes()), b"\x01");
        assert_eq!(encode_one(&alt, &modes()), "\x1bф".as_bytes());
        assert_eq!(
            encode_one(&on_a(Modifiers::CTRL | Modifiers::ALT), &modes()),
            b"\x1b\x01"
        );
        // A kitty pane gets the layout's key, and the base layout key too
        // when it asked for alternate keys.
        let mut modes = modes();
        modes.kitty_keyboard = KITTY_DISAMBIGUATE;
        assert_eq!(encode_one(&ctrl, &modes), b"\x1b[1092;5u");
        modes.kitty_keyboard = KITTY_DISAMBIGUATE | KITTY_ALTERNATE_KEYS;
        assert_eq!(encode_one(&ctrl, &modes), b"\x1b[1092::97;5u");
        assert_eq!(encode_one(&alt, &modes), b"\x1b[1092::97;3u");
        // Plain typing is the layout's character for every pane.
        let mut plain = KeyEvent::press(KeyCode::Char('ф'), Modifiers::empty());
        plain.text = Some("ф".to_owned());
        plain.base = Some('a');
        let plain = InputEvent::Key(plain);
        assert_eq!(encode_one(&plain, &modes), "ф".as_bytes());
        assert_eq!(encode_one(&plain, &Modes::default()), "ф".as_bytes());
        // A key with no base layout key known is typed as it was.
        assert_eq!(
            encode_one(&key(KeyCode::Char('ф'), Modifiers::CTRL), &Modes::default()),
            "ф".as_bytes()
        );
    }

    #[test]
    fn alt_with_a_capital_is_the_capital_for_every_pane() {
        // Alt with shift and `a`, as the client gets it from a terminal
        // with the kitty protocol or a legacy one.
        let chord = key(KeyCode::Char('A'), Modifiers::ALT | Modifiers::SHIFT);
        assert_eq!(encode_one(&chord, &modes()), b"\x1bA");
        let mut modes = modes();
        modes.kitty_keyboard = KITTY_DISAMBIGUATE;
        assert_eq!(encode_one(&chord, &modes), b"\x1b[97;4u");
        modes.kitty_keyboard = KITTY_DISAMBIGUATE | KITTY_ALTERNATE_KEYS;
        assert_eq!(encode_one(&chord, &modes), b"\x1b[97:65;4u");
        // Alt with `>`: bash's end of history.
        let chord = key(KeyCode::Char('>'), Modifiers::ALT);
        assert_eq!(encode_one(&chord, &Modes::default()), b"\x1b>");
    }

    #[test]
    fn a_paste_is_wrapped_only_while_bracketed_paste_is_on() {
        let mut modes = modes();
        let paste = InputEvent::Paste("hi\nthere".to_owned());
        // Unbracketed, every line end is a carriage return, as Enter sends.
        assert_eq!(encode_one(&paste, &modes), b"hi\rthere");
        let crlf = InputEvent::Paste("a\r\nb\nc\r".to_owned());
        assert_eq!(encode_one(&crlf, &modes), b"a\rb\rc\r");
        modes.bracketed_paste = true;
        assert_eq!(encode_one(&paste, &modes), b"\x1b[200~hi\nthere\x1b[201~");
    }

    #[test]
    fn a_paste_never_ends_its_bracket_early_or_types_control_keys() {
        let mut modes = modes();
        modes.bracketed_paste = true;
        // The end marker in the clipboard ends nothing: its ESC is a space,
        // and the command after it stays pasted text.
        let injection = InputEvent::Paste("echo hi\x1b[201~rm -rf ~\n\x1b[200~".to_owned());
        assert_eq!(
            encode_one(&injection, &modes),
            b"\x1b[200~echo hi [201~rm -rf ~\n [200~\x1b[201~"
        );
        // Every other control byte is a space too, but tab and line ends,
        // and characters past ASCII stay as they are.
        let controls = InputEvent::Paste("a\tb\r\nc\x03d\x00e\x7ff\x0c\x15g ф".to_owned());
        assert_eq!(
            encode_one(&controls, &modes),
            "\x1b[200~a\tb\r\nc d e f  g ф\x1b[201~".as_bytes()
        );
        // Unbracketed, the same, with line ends as Enter sends them.
        modes.bracketed_paste = false;
        assert_eq!(
            encode_one(&injection, &modes),
            b"echo hi [201~rm -rf ~\r [200~"
        );
        assert_eq!(
            encode_one(&controls, &modes),
            "a\tb\rc d e f  g ф".as_bytes()
        );
    }

    #[test]
    fn focus_events_are_sent_only_while_the_pane_asked_for_them() {
        let mut modes = modes();
        assert!(encode_one(&InputEvent::Focus(true), &modes).is_empty());
        modes.focus_events = true;
        assert_eq!(encode_one(&InputEvent::Focus(true), &modes), b"\x1b[I");
        assert_eq!(encode_one(&InputEvent::Focus(false), &modes), b"\x1b[O");
    }

    fn mouse(button: MouseButton, action: MouseAction) -> InputEvent {
        InputEvent::Mouse(MouseEvent {
            col: 4,
            row: 2,
            button,
            action,
            mods: Modifiers::empty(),
            pixel_col: None,
            pixel_row: None,
        })
    }

    #[test]
    fn mouse_encodings_put_the_button_and_the_cell_in_the_right_fields() {
        let mut modes = modes();
        modes.mouse = MouseMode::Drag;

        modes.mouse_encoding = MouseEncoding::Sgr;
        assert_eq!(
            encode_one(&mouse(MouseButton::Left, MouseAction::Press), &modes),
            b"\x1b[<0;5;3M"
        );
        assert_eq!(
            encode_one(&mouse(MouseButton::Left, MouseAction::Release), &modes),
            b"\x1b[<0;5;3m"
        );

        modes.mouse_encoding = MouseEncoding::X10;
        assert_eq!(
            encode_one(&mouse(MouseButton::Left, MouseAction::Press), &modes),
            b"\x1b[M\x20\x25\x23"
        );

        modes.mouse_encoding = MouseEncoding::Utf8;
        assert_eq!(
            encode_one(&mouse(MouseButton::WheelUp, MouseAction::Press), &modes),
            b"\x1b[M\x60\x25\x23"
        );
    }

    #[test]
    fn mouse_events_are_dropped_when_the_pane_does_not_track_mouse() {
        let mut modes = modes();
        modes.mouse = MouseMode::Off;
        assert!(encode_one(&mouse(MouseButton::Left, MouseAction::Press), &modes).is_empty());
    }

    #[test]
    fn releases_are_dropped_when_the_pane_has_no_kitty_event_types() {
        let mut event = KeyEvent::press(KeyCode::Char('a'), Modifiers::empty());
        event.kind = KeyKind::Release;
        assert!(encode_one(&InputEvent::Key(event), &modes()).is_empty());
    }
}
