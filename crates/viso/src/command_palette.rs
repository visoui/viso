//! The standard `CommandPalette` widget a `.vs` view names: the
//! [`CommandPalette`](viso_widgets::CommandPalette) widget, built in Rust
//! for the view.
//!
//! The node's `commands` fill a [`Commands`] registry. The palette lists the
//! enabled ones, the ones run lately first, and narrows them by a fuzzy
//! match as the user types; a command's `shortcut` runs it anywhere in the
//! window, when no focused node takes the key. Either way the command run
//! reports `triggered` with its id. `open` shows the palette over the
//! window; it closes itself on Escape, a press outside its panel or a
//! command picked, reporting `open_changed(false)` for `bind open` to write
//! back. A new `placeholder` or `label` builds it again.

use std::rc::Rc;

use viso_behavior::Value;
use viso_ui::{BuildCx, Component, NodeId, StructureCx};
use viso_view::{RustWidget, WidgetEvents, WidgetImpl};
use viso_widgets::{
    Command, CommandPaletteHandle, Commands, Shortcut, command, command_keys, command_palette,
};

/// The standard `CommandPalette` widget's implementation.
pub(crate) const COMMAND_PALETTE: WidgetImpl = WidgetImpl {
    name: "CommandPalette",
    new: || Box::<Shown>::default(),
};

/// Its own properties' places, as the schema declares them.
const COMMANDS: usize = 0;
const OPEN: usize = 1;
const PLACEHOLDER: usize = 2;
const LABEL: usize = 3;

/// Its own events' places.
const OPEN_CHANGED: usize = 0;
const TRIGGERED: usize = 1;

/// One command palette a view shows.
#[derive(Default)]
struct Shown {
    commands: Option<Commands>,
    placeholder: Option<String>,
    label: Option<String>,
    handle: Option<CommandPaletteHandle>,
    node: Option<NodeId>,
    events: Option<WidgetEvents>,
}

impl Shown {
    /// The palette as the node's properties say it, and the keys that run
    /// its commands.
    fn make(&mut self, cx: &mut BuildCx<'_>) {
        let commands = self.commands.get_or_insert_with(Commands::new).clone();
        let handle: CommandPaletteHandle = cx.handle();
        let mut palette = command_palette(&commands).handle(handle);
        if let Some(text) = &self.placeholder {
            palette = palette.placeholder(text.as_str());
        }
        if let Some(text) = &self.label {
            palette = palette.label(text.as_str());
        }
        if let Some(events) = self.events.clone().filter(|e| e.handles(OPEN_CHANGED)) {
            palette = palette.on_close(move |ev| {
                events.fire(ev, OPEN_CHANGED, Value::bool(false));
            });
        }
        palette.build(cx);
        command_keys(&commands).build(cx);
        self.handle = Some(handle);
    }

    /// Builds the palette again inside the node, open if it was.
    fn rebuild(&mut self, cx: &mut StructureCx<'_>) {
        let Some(node) = self.node else { return };
        let open = self.handle.is_some_and(|h| h.is_open(&*cx.states));
        let kids: Vec<NodeId> = cx.store.arena().children(node).collect();
        let mut scratch = Vec::new();
        for kid in kids {
            cx.store.free_tree(kid, &mut *cx.effects, &mut scratch);
        }
        let mut build =
            BuildCx::with_parent(cx.store, cx.states, cx.bindings, node).with_lists(cx.lists);
        self.make(&mut build);
        if open && let Some(handle) = self.handle {
            handle.show(cx, true);
        }
    }

    /// The registry holding `value`'s commands, in its order: those gone
    /// leave, the rest keep their place among those run lately.
    fn fill(&mut self, value: &Value) {
        let commands = self.commands.get_or_insert_with(Commands::new);
        let given: Vec<Command> = match value {
            Value::List(items) => items
                .iter()
                .filter_map(|c| self.events.as_ref().and_then(|e| palette_command(c, e)))
                .collect(),
            _ => Vec::new(),
        };
        for id in commands.ids() {
            if !given.iter().any(|c| *c.id() == id) {
                commands.remove(&id);
            }
        }
        for c in given {
            commands.add(c);
        }
    }
}

/// A `PaletteCommand` as a command whose run reports `triggered`.
fn palette_command(value: &Value, events: &WidgetEvents) -> Option<Command> {
    let [id, title, category, shortcut, enabled] = value.fields()? else {
        return None;
    };
    let id = id.as_str()?.to_owned();
    let mut c = command(id.as_str(), title.as_str().unwrap_or_default())
        .enabled(enabled.as_int().is_none_or(|n| n != 0));
    if let Some(category) = category.as_str().filter(|c| !c.is_empty()) {
        c = c.category(category);
    }
    if let Some((key, modifiers)) = viso_view::chord_keys(shortcut) {
        c = c.shortcut(Shortcut::new(key, modifiers));
    }
    let events = events.clone();
    let id: Rc<str> = id.into();
    Some(c.on_run(move |ev| {
        if events.handles(TRIGGERED) {
            events.fire(ev, TRIGGERED, Value::str(&*id));
        }
    }))
}

impl RustWidget for Shown {
    fn build(&mut self, cx: &mut BuildCx<'_>, node: NodeId, events: &WidgetEvents) {
        self.node = Some(node);
        self.events = Some(events.clone());
        self.make(cx);
    }

    fn set(&mut self, cx: &mut StructureCx<'_>, property: usize, value: &Value) {
        match property {
            COMMANDS => self.fill(value),
            OPEN => {
                if let Some(handle) = self.handle {
                    handle.show(cx, value.as_int().is_some_and(|n| n != 0));
                }
            }
            PLACEHOLDER | LABEL => {
                let text = value.as_str().unwrap_or_default().to_owned();
                let slot = if property == PLACEHOLDER {
                    &mut self.placeholder
                } else {
                    &mut self.label
                };
                if slot.as_deref() != Some(text.as_str()) {
                    *slot = Some(text);
                    self.rebuild(cx);
                }
            }
            _ => {}
        }
    }
}
