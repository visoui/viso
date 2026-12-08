//! The prelude `KeyChord` at the native boundary: a key with modifiers, as
//! a view names a keyboard shortcut.

use super::{NativeValue, SchemaTy};
use crate::Agg;
use crate::value::Value;

/// A key with modifiers: the prelude `KeyChord`. `primary` is the
/// platform's accelerator, Command on Apple systems and Control elsewhere.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct KeyChord {
    pub key: ChordKey,
    pub primary: bool,
    pub shift: bool,
    pub alt: bool,
    pub control: bool,
}

/// A key a chord names: the prelude `Key`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ChordKey {
    /// A key that types this character: a letter, a digit, a symbol.
    Char(char),
    Enter,
    Escape,
    Tab,
    Backspace,
    Delete,
    Space,
    ArrowUp,
    ArrowDown,
    ArrowLeft,
    ArrowRight,
    Home,
    End,
    PageUp,
    PageDown,
    /// The function key of this number, `F1` being 1.
    Function(u8),
    Unidentified,
}

/// The prelude `Key`'s variants without a payload, from `enter` (1) to
/// `page_down` (14), in declaration order.
const NAMED: [ChordKey; 14] = [
    ChordKey::Enter,
    ChordKey::Escape,
    ChordKey::Tab,
    ChordKey::Backspace,
    ChordKey::Delete,
    ChordKey::Space,
    ChordKey::ArrowUp,
    ChordKey::ArrowDown,
    ChordKey::ArrowLeft,
    ChordKey::ArrowRight,
    ChordKey::Home,
    ChordKey::End,
    ChordKey::PageUp,
    ChordKey::PageDown,
];

/// The tags of the prelude `Key`'s variants with a payload, and of the last.
const CHAR: u32 = 0;
const FUNCTION: u32 = 15;
const UNIDENTIFIED: i64 = 16;

impl ChordKey {
    fn from_value(value: &Value) -> Option<ChordKey> {
        match value {
            Value::Int(UNIDENTIFIED) => Some(ChordKey::Unidentified),
            Value::Int(tag) => NAMED
                .get(usize::try_from(*tag).ok()?.checked_sub(1)?)
                .copied(),
            Value::Agg(agg) => {
                let field = agg.fields.first()?.as_int()?;
                match agg.tag {
                    CHAR => char::from_u32(u32::try_from(field).ok()?).map(ChordKey::Char),
                    FUNCTION => u8::try_from(field).ok().map(ChordKey::Function),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    fn into_value(self) -> Value {
        let payload =
            |tag: u32, field: i64| Value::Agg(Agg::new(tag, alloc::vec![Value::Int(field)].into()));
        match self {
            ChordKey::Char(c) => payload(CHAR, i64::from(u32::from(c))),
            ChordKey::Function(n) => payload(FUNCTION, i64::from(n)),
            ChordKey::Unidentified => Value::Int(UNIDENTIFIED),
            named => Value::Int(
                NAMED
                    .iter()
                    .position(|k| *k == named)
                    .map_or(UNIDENTIFIED, |i| i as i64 + 1),
            ),
        }
    }
}

impl NativeValue for KeyChord {
    const TY: SchemaTy = SchemaTy::Prelude("KeyChord");

    fn from_value(value: &Value) -> Option<KeyChord> {
        let Value::Agg(chord) = value else {
            return None;
        };
        let [key, primary, shift, alt, control] = &chord.fields[..] else {
            return None;
        };
        let flag = |v: &Value| v.as_int().map(|v| v != 0);
        Some(KeyChord {
            key: ChordKey::from_value(key)?,
            primary: flag(primary)?,
            shift: flag(shift)?,
            alt: flag(alt)?,
            control: flag(control)?,
        })
    }

    fn into_value(self) -> Value {
        Value::Agg(Agg::new(
            0,
            alloc::vec![
                self.key.into_value(),
                Value::bool(self.primary),
                Value::bool(self.shift),
                Value::bool(self.alt),
                Value::bool(self.control),
            ]
            .into(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_chord_goes_to_a_value_and_back() {
        for key in [
            ChordKey::Char('k'),
            ChordKey::Enter,
            ChordKey::PageDown,
            ChordKey::Function(12),
            ChordKey::Unidentified,
        ] {
            let chord = KeyChord {
                key,
                primary: true,
                shift: false,
                alt: true,
                control: false,
            };
            assert_eq!(KeyChord::from_value(&chord.into_value()), Some(chord));
        }
        assert_eq!(ChordKey::Escape.into_value(), Value::Int(2));
        assert_eq!(ChordKey::from_value(&Value::Int(0)), None);
    }
}
