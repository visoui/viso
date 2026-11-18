//! What a key sends to the program: the bytes an xterm sends for it.
//!
//! Printable characters arrive as text, not here; this covers the keys
//! that send a control code or a sequence: Enter, Tab, Backspace, Escape,
//! the arrows (`SS3` in application cursor mode), Home and End, Insert,
//! Delete, Page Up and Page Down, F1–F12, and Control with a letter, a
//! digit or punctuation. Shift, Alt and Control with a cursor or function
//! key send xterm's modifier parameter (`CSI 1;5A` for Control+Up).

use viso_ui::{Key, KeyEvent, Modifiers};

use crate::screen::Modes;

/// The modifier parameter xterm sends with a key, `None` without any.
fn modifier_param(m: Modifiers) -> Option<u8> {
    let p = u8::from(m.shift) + 2 * u8::from(m.alt) + 4 * u8::from(m.control);
    (p != 0).then_some(p + 1)
}

fn push_number(out: &mut Vec<u8>, n: u8) {
    if n >= 10 {
        out.push(b'0' + n / 10);
    }
    out.push(b'0' + n % 10);
}

/// A cursor key's sequence: `CSI x`, `SS3 x` in application mode, or
/// `CSI 1;m x` with modifiers.
fn cursor_key(out: &mut Vec<u8>, x: u8, m: Modifiers, app: bool) {
    match modifier_param(m) {
        Some(p) => {
            out.extend_from_slice(b"\x1b[1;");
            push_number(out, p);
            out.push(x);
        }
        None if app => out.extend_from_slice(&[0x1b, b'O', x]),
        None => out.extend_from_slice(&[0x1b, b'[', x]),
    }
}

/// A `CSI n ~` key's sequence, `CSI n;m ~` with modifiers.
fn tilde_key(out: &mut Vec<u8>, n: u8, m: Modifiers) {
    out.extend_from_slice(b"\x1b[");
    push_number(out, n);
    if let Some(p) = modifier_param(m) {
        out.push(b';');
        push_number(out, p);
    }
    out.push(b'~');
}

/// F1–F4: `SS3 P`…`SS3 S`, `CSI 1;m P`… with modifiers.
fn pf_key(out: &mut Vec<u8>, x: u8, m: Modifiers) {
    match modifier_param(m) {
        Some(p) => {
            out.extend_from_slice(b"\x1b[1;");
            push_number(out, p);
            out.push(x);
        }
        None => out.extend_from_slice(&[0x1b, b'O', x]),
    }
}

/// The control code Control and `c` send, if any.
fn control_code(c: char) -> Option<u8> {
    Some(match c {
        'a'..='z' => c as u8 - b'a' + 1,
        '@' | ' ' | '2' => 0,
        '[' | '3' => 0x1b,
        '\\' | '4' => 0x1c,
        ']' | '5' => 0x1d,
        '^' | '6' => 0x1e,
        '_' | '-' | '/' | '7' => 0x1f,
        '8' | '?' => 0x7f,
        _ => return None,
    })
}

/// Appends what `key` sends to `out`, in `modes`; returns whether it sends
/// anything. Alt with a character sends `ESC` before it when `meta`.
pub fn encode_key(key: &KeyEvent, modes: Modes, meta: bool, out: &mut Vec<u8>) -> bool {
    if !key.pressed {
        return false;
    }
    let m = key.modifiers;
    // The system's shortcuts are not the program's.
    if m.logo {
        return false;
    }
    let start = out.len();
    let esc_if_alt = |out: &mut Vec<u8>| {
        if m.alt {
            out.push(0x1b);
        }
    };
    match key.key {
        Key::Up => cursor_key(out, b'A', m, modes.app_cursor),
        Key::Down => cursor_key(out, b'B', m, modes.app_cursor),
        Key::Right => cursor_key(out, b'C', m, modes.app_cursor),
        Key::Left => cursor_key(out, b'D', m, modes.app_cursor),
        Key::Home => cursor_key(out, b'H', m, modes.app_cursor),
        Key::End => cursor_key(out, b'F', m, modes.app_cursor),
        Key::Insert => tilde_key(out, 2, m),
        Key::Delete => tilde_key(out, 3, m),
        Key::PageUp => tilde_key(out, 5, m),
        Key::PageDown => tilde_key(out, 6, m),
        Key::F1 => pf_key(out, b'P', m),
        Key::F2 => pf_key(out, b'Q', m),
        Key::F3 => pf_key(out, b'R', m),
        Key::F4 => pf_key(out, b'S', m),
        Key::F5 => tilde_key(out, 15, m),
        Key::F6 => tilde_key(out, 17, m),
        Key::F7 => tilde_key(out, 18, m),
        Key::F8 => tilde_key(out, 19, m),
        Key::F9 => tilde_key(out, 20, m),
        Key::F10 => tilde_key(out, 21, m),
        Key::F11 => tilde_key(out, 23, m),
        Key::F12 => tilde_key(out, 24, m),
        Key::Enter => {
            esc_if_alt(out);
            out.push(b'\r');
            if modes.newline {
                out.push(b'\n');
            }
        }
        Key::Tab if m.shift => out.extend_from_slice(b"\x1b[Z"),
        Key::Tab => {
            esc_if_alt(out);
            out.push(b'\t');
        }
        Key::Backspace => {
            esc_if_alt(out);
            out.push(if m.control { 0x08 } else { 0x7f });
        }
        Key::Escape => {
            esc_if_alt(out);
            out.push(0x1b);
        }
        _ => {
            let Some(c) = key.logical else {
                return false;
            };
            if m.control {
                let Some(code) = control_code(c) else {
                    return false;
                };
                esc_if_alt(out);
                out.push(code);
            } else if m.alt && meta && c.is_ascii_graphic() {
                out.push(0x1b);
                let c = if m.shift { c.to_ascii_uppercase() } else { c };
                out.push(c as u8);
            } else {
                return false;
            }
        }
    }
    out.len() > start
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(key: Key, logical: Option<char>, m: Modifiers) -> KeyEvent {
        KeyEvent {
            key,
            logical,
            pressed: true,
            repeat: false,
            modifiers: m,
        }
    }

    fn sent(k: KeyEvent, modes: Modes) -> Vec<u8> {
        let mut out = Vec::new();
        encode_key(&k, modes, true, &mut out);
        out
    }

    const NONE: Modifiers = Modifiers {
        shift: false,
        control: false,
        alt: false,
        logo: false,
    };
    const CTRL: Modifiers = Modifiers {
        control: true,
        ..NONE
    };

    #[test]
    fn keys_send_xterm_sequences() {
        let modes = Modes::default();
        let app = Modes {
            app_cursor: true,
            ..Modes::default()
        };
        assert_eq!(sent(key(Key::Enter, None, NONE), modes), b"\r");
        assert_eq!(sent(key(Key::Backspace, None, NONE), modes), b"\x7f");
        assert_eq!(sent(key(Key::Tab, None, NONE), modes), b"\t");
        assert_eq!(sent(key(Key::Escape, None, NONE), modes), b"\x1b");
        assert_eq!(sent(key(Key::Up, None, NONE), modes), b"\x1b[A");
        assert_eq!(sent(key(Key::Up, None, NONE), app), b"\x1bOA");
        assert_eq!(sent(key(Key::Left, None, CTRL), app), b"\x1b[1;5D");
        assert_eq!(sent(key(Key::Home, None, NONE), modes), b"\x1b[H");
        assert_eq!(sent(key(Key::End, None, NONE), app), b"\x1bOF");
        assert_eq!(sent(key(Key::PageUp, None, NONE), modes), b"\x1b[5~");
        assert_eq!(sent(key(Key::Delete, None, NONE), modes), b"\x1b[3~");
        assert_eq!(sent(key(Key::F1, None, NONE), modes), b"\x1bOP");
        assert_eq!(sent(key(Key::F5, None, NONE), modes), b"\x1b[15~");
        assert_eq!(sent(key(Key::F12, None, CTRL), modes), b"\x1b[24;5~");
        assert_eq!(sent(key(Key::C, Some('c'), CTRL), modes), [3]);
        assert_eq!(sent(key(Key::BracketLeft, Some('['), CTRL), modes), [0x1b]);
        assert_eq!(sent(key(Key::Space, Some(' '), CTRL), modes), [0]);
        let alt = Modifiers { alt: true, ..NONE };
        assert_eq!(sent(key(Key::B, Some('b'), alt), modes), b"\x1bb");
        let shift_tab = Modifiers {
            shift: true,
            ..NONE
        };
        assert_eq!(sent(key(Key::Tab, None, shift_tab), modes), b"\x1b[Z");
    }

    #[test]
    fn printable_and_system_keys_send_nothing_here() {
        let modes = Modes::default();
        assert!(sent(key(Key::A, Some('a'), NONE), modes).is_empty());
        let logo = Modifiers { logo: true, ..NONE };
        assert!(sent(key(Key::C, Some('c'), logo), modes).is_empty());
    }
}
