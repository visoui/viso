//! The [`HotkeyEditor`] control — a field that records a key chord.
//!
//! A press, Enter or Space on the field starts recording ("Type a shortcut…");
//! the next key pressed with or without modifiers — a modifier alone does not
//! count — becomes its [`Shortcut`], shown the way the platform writes it
//! (⇧⌘K on Apple systems, Ctrl+Shift+K elsewhere), and fires `on_change`.
//! Escape while recording keeps the old chord; Backspace or Delete while
//! recording clears it, firing `on_change` with `None`. A chord the
//! application refuses — [`HotkeyEditor::accept`] returning false, a reserved
//! one, say — is not taken and recording goes on. While not recording, the
//! keys travel on as for any button.
//!
//! ```
//! use viso_widgets::hotkey_editor;
//! use viso_ui::{SemanticProjector, BuildCx, BindingTable, Component, NodeStore, StateStore, TextEdits, VirtualLists};
//!
//! let field = hotkey_editor("Open palette").on_change(|_ev, chord| {
//!     let _ = chord;
//! });
//!
//! let mut store = NodeStore::new();
//! let mut states = StateStore::new();
//! let mut bindings = BindingTable::new();
//! let mut lists = VirtualLists::new();
//! let mut text_edits = TextEdits::new();
//! let mut projectors = SemanticProjector::new();
//! let mut cx = BuildCx::with_reactive(&mut store, &mut states, &mut bindings, &mut lists, &mut text_edits, &mut projectors);
//! field.build(&mut cx);
//! ```

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use viso_ui::{ColorToken, Component, EventCx, Key, Modifiers, Role, Semantics, StateValue};

use super::menu::Shortcut;
use super::pressable::{FlatLook, action, flat_button_keys, line, outlined};

type OnChange = Rc<RefCell<Option<Box<dyn FnMut(&mut EventCx<'_>, Option<Shortcut>)>>>>;
type Accept = Rc<dyn Fn(Shortcut) -> bool>;

/// A field recording a key chord. See the [module docs](self).
pub struct HotkeyEditor {
    label: String,
    chord: Option<Shortcut>,
    accept: Accept,
    on_change: OnChange,
}

/// A hotkey editor named `label` for assistive technology, holding no chord.
pub fn hotkey_editor(label: impl Into<String>) -> HotkeyEditor {
    HotkeyEditor {
        label: label.into(),
        chord: None,
        accept: Rc::new(|_| true),
        on_change: Rc::new(RefCell::new(None)),
    }
}

/// Whether `key` is a modifier alone, which never ends a chord.
pub(crate) fn is_modifier(key: Key) -> bool {
    matches!(
        key,
        Key::ShiftLeft
            | Key::ShiftRight
            | Key::ControlLeft
            | Key::ControlRight
            | Key::AltLeft
            | Key::AltRight
            | Key::LogoLeft
            | Key::LogoRight
            | Key::CapsLock
    )
}

/// What a recording field does with a press of `key` with `modifiers`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Recorded {
    /// Keep recording.
    Wait,
    /// Stop, keeping the old chord.
    Cancel,
    /// Stop, holding no chord.
    Clear,
    /// Stop, holding this chord.
    Chord(Shortcut),
}

pub(crate) fn record(key: Key, modifiers: Modifiers) -> Recorded {
    let bare = modifiers == Modifiers::default();
    match key {
        k if is_modifier(k) => Recorded::Wait,
        Key::Escape if bare => Recorded::Cancel,
        Key::Backspace | Key::Delete if bare => Recorded::Clear,
        k => Recorded::Chord(Shortcut::new(k, modifiers)),
    }
}

impl HotkeyEditor {
    /// Start holding `chord`.
    pub fn chord(mut self, chord: Shortcut) -> Self {
        self.chord = Some(chord);
        self
    }

    /// Take only the chords `accept` returns true for.
    pub fn accept(mut self, accept: impl Fn(Shortcut) -> bool + 'static) -> Self {
        self.accept = Rc::new(accept);
        self
    }

    /// Call `handler` with each new chord, or `None` once cleared.
    pub fn on_change(
        self,
        handler: impl FnMut(&mut EventCx<'_>, Option<Shortcut>) + 'static,
    ) -> Self {
        *self.on_change.borrow_mut() = Some(Box::new(handler));
        self
    }
}

impl Component for HotkeyEditor {
    fn build(&self, cx: &mut viso_ui::BuildCx<'_>) {
        let recording = cx.state(StateValue::Bool(false));
        let revision = cx.state(StateValue::Int(0));
        let chord = Rc::new(Cell::new(self.chord));
        let shown = |c: Option<Shortcut>| c.map(Shortcut::text).unwrap_or_else(|| "None".into());
        let mut look = FlatLook::quiet(ColorToken::Foreground.rgba());
        look.resting = outlined(
            ColorToken::Background.rgba(),
            6.0,
            1.0,
            ColorToken::Foreground.alpha(0.25),
        );
        look.size = viso_ui::Sizing::fixed(160.0, 30.0);
        let (c, accept, on_change) = (
            Rc::clone(&chord),
            Rc::clone(&self.accept),
            Rc::clone(&self.on_change),
        );
        let keys = move |ev: &mut EventCx<'_>| -> bool {
            if !matches!(ev.get(recording), Some(StateValue::Bool(true))) {
                return false;
            }
            let Some(k) = ev.key().copied() else {
                return false;
            };
            ev.stop_propagation();
            if !k.pressed || k.repeat {
                return true;
            }
            let next = match record(k.key, k.modifiers) {
                Recorded::Wait => return true,
                Recorded::Cancel => None,
                Recorded::Clear => Some(None),
                Recorded::Chord(s) if accept(s) => Some(Some(s)),
                Recorded::Chord(_) => return true,
            };
            ev.set(recording, StateValue::Bool(false));
            if let Some(next) = next {
                c.set(next);
                let rev = match ev.get(revision) {
                    Some(StateValue::Int(n)) => n,
                    _ => 0,
                };
                ev.set(revision, StateValue::Int(rev.wrapping_add(1)));
                if let Some(f) = on_change.borrow_mut().as_mut() {
                    f(ev, next);
                }
            } else {
                let rev = match ev.get(revision) {
                    Some(StateValue::Int(n)) => n,
                    _ => 0,
                };
                ev.set(revision, StateValue::Int(rev.wrapping_add(1)));
            }
            true
        };
        let flat = flat_button_keys(
            cx,
            &shown(self.chord),
            look,
            Role::Button,
            action(move |ev| {
                ev.set(recording, StateValue::Bool(true));
                // A click records too, so the keys must come here.
                if let Some(node) = ev.node() {
                    ev.request_focus(node);
                }
            }),
            keys,
        );
        let (node, text, name) = (flat.node.id(), flat.text, self.label.clone());
        cx.semantics(
            flat.node,
            Semantics::role(Role::Button)
                .with_label(self.label.as_str())
                .with_value(shown(self.chord)),
        );
        cx.structure(|s| {
            s.store
                .add_structure_hook(node, [recording, revision], move |s, _| {
                    let on = matches!(s.states.get(recording), Some(StateValue::Bool(true)));
                    let now = if on {
                        "Type a shortcut…".to_owned()
                    } else {
                        shown(chord.get())
                    };
                    let ink = if on {
                        ColorToken::Primary.rgba()
                    } else {
                        ColorToken::Foreground.rgba()
                    };
                    s.store.set_text(text, line(&now, 14.0, ink));
                    s.store.set_semantics(
                        node,
                        Semantics::role(Role::Button)
                            .with_label(name.as_str())
                            .with_value(now.as_str()),
                    );
                });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_chord_needs_a_key_beyond_its_modifiers() {
        let cmd = Modifiers {
            logo: true,
            ..Modifiers::default()
        };
        assert_eq!(record(Key::LogoLeft, cmd), Recorded::Wait);
        assert_eq!(
            record(Key::K, cmd),
            Recorded::Chord(Shortcut::new(Key::K, cmd))
        );
        assert_eq!(record(Key::Escape, Modifiers::default()), Recorded::Cancel);
        assert_eq!(
            record(Key::Backspace, Modifiers::default()),
            Recorded::Clear
        );
        assert!(matches!(record(Key::Backspace, cmd), Recorded::Chord(_)));
    }
}
