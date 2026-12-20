//! The standard `HotkeyEditor` widget a `.vs` view names: the
//! [`HotkeyEditor`](viso_widgets::HotkeyEditor) widget, built in Rust for
//! the view.
//!
//! A press, Enter or Space starts recording; the next chord pressed becomes
//! the node's `chord` and is reported as `chord_changed`, Escape keeps the
//! old one and Backspace or Delete clears it. A `chord` the view sets
//! builds the field again holding it; the one it writes back as reported is
//! shown already.

use std::cell::Cell;
use std::rc::Rc;

use viso_behavior::Value;
use viso_ui::{BuildCx, Component, NodeId, StructureCx};
use viso_view::{RustWidget, WidgetEvents, WidgetImpl, chord_keys, chord_value};
use viso_widgets::{Shortcut, hotkey_editor};

use crate::rebuild::build_again;

/// The standard `HotkeyEditor` widget's implementation.
pub(crate) const HOTKEY_EDITOR: WidgetImpl = WidgetImpl {
    name: "HotkeyEditor",
    new: || Box::<Shown>::default(),
};

/// Its own properties' places, as the schema declares them.
const CHORD: usize = 0;
const LABEL: usize = 1;

/// Its own events' places.
const CHORD_CHANGED: usize = 0;

/// One hotkey editor a view shows.
#[derive(Default)]
struct Shown {
    chord: Rc<Cell<Option<Shortcut>>>,
    label: Option<String>,
    node: Option<NodeId>,
    /// Whether a property the last round gave builds it again.
    stale: bool,
    events: Option<WidgetEvents>,
}

impl Shown {
    fn make(&self, cx: &mut BuildCx<'_>) {
        let mut field = hotkey_editor(self.label.as_deref().unwrap_or("Shortcut"));
        if let Some(chord) = self.chord.get() {
            field = field.chord(chord);
        }
        let held = Rc::clone(&self.chord);
        let events = self.events.clone();
        field
            .on_change(move |ev, chord| {
                held.set(chord);
                if let Some(events) = events.as_ref().filter(|e| e.handles(CHORD_CHANGED)) {
                    let value = chord.map_or(Value::Nil, |c| chord_value(c.key, c.modifiers));
                    events.fire(ev, CHORD_CHANGED, value);
                }
            })
            .build(cx);
    }

    fn rebuild(&self, cx: &mut StructureCx<'_>) {
        if let Some(node) = self.node {
            build_again(cx, node, |cx| self.make(cx));
        }
    }
}

impl RustWidget for Shown {
    fn build(&mut self, cx: &mut BuildCx<'_>, node: NodeId, events: &WidgetEvents) {
        self.node = Some(node);
        self.events = Some(events.clone());
        self.make(cx);
    }

    fn set(&mut self, _: &mut StructureCx<'_>, property: usize, value: &Value) {
        match property {
            CHORD => {
                let chord = chord_keys(value).map(|(key, modifiers)| Shortcut::new(key, modifiers));
                if chord != self.chord.get() {
                    self.chord.set(chord);
                    self.stale = true;
                }
            }
            LABEL => {
                let label = value.as_str().unwrap_or_default();
                if self.label.as_deref() != Some(label) {
                    self.label = Some(label.to_owned());
                    self.stale = true;
                }
            }
            _ => {}
        }
    }

    fn settled(&mut self, cx: &mut StructureCx<'_>) {
        if std::mem::take(&mut self.stale) {
            self.rebuild(cx);
        }
    }
}
