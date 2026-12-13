//! The [`SpeedDial`] control — a floating action button that opens a column
//! of labelled actions above it.
//!
//! The main button toggles the dial: open, its actions show stacked above it
//! (each a caption beside a round button), and the main button's plus turns
//! into a cross. A press on an action runs it and shuts the dial; Escape shuts
//! it too and gives the focus back to the main button. The main button is
//! announced as expanded or not; each action is a button named by its
//! caption.
//!
//! ```
//! use viso_widgets::speed_dial;
//! use viso_ui::{SemanticProjector, BuildCx, BindingTable, Component, NodeStore, StateStore, TextEdits, VirtualLists};
//!
//! let create = speed_dial("Create")
//!     .action("Photo", |_ev| {})
//!     .action("Note", |_ev| {});
//!
//! let mut store = NodeStore::new();
//! let mut states = StateStore::new();
//! let mut bindings = BindingTable::new();
//! let mut lists = VirtualLists::new();
//! let mut text_edits = TextEdits::new();
//! let mut projectors = SemanticProjector::new();
//! let mut cx = BuildCx::with_reactive(&mut store, &mut states, &mut bindings, &mut lists, &mut text_edits, &mut projectors);
//! create.build(&mut cx);
//! ```

use std::rc::Rc;

use viso_ui::{
    Align, Axis, BoxStyle, BuildCx, ColorToken, Component, EventCx, Key, NodeId, Role,
    SemanticState, Semantics, Sizing, StateValue,
};

use super::pressable::{Action, FlatLook, action, flat_button_keys, line, pressed_key, stack};
use crate::text::label;

/// A floating button opening labelled actions. See the [module docs](self).
pub struct SpeedDial {
    label: String,
    actions: Vec<(String, Action)>,
}

/// A speed dial named `label` for assistive technology, with no actions yet.
pub fn speed_dial(label: impl Into<String>) -> SpeedDial {
    SpeedDial {
        label: label.into(),
        actions: Vec::new(),
    }
}

impl SpeedDial {
    /// Add an action captioned `caption`, running `run` when chosen.
    pub fn action(
        mut self,
        caption: impl Into<String>,
        run: impl FnMut(&mut EventCx<'_>) + 'static,
    ) -> Self {
        self.actions.push((caption.into(), action(run)));
        self
    }
}

/// A round button's look, `side` across.
fn round(side: f32, fill: viso_ui::Rgba, ink: viso_ui::Rgba) -> FlatLook {
    let mut look = FlatLook::primary();
    look.ink = ink;
    look.resting = BoxStyle::solid(fill).with_radius(side / 2.0);
    look.hover = BoxStyle::solid(ColorToken::PrimaryHover.rgba()).with_radius(side / 2.0);
    look.pressed = BoxStyle::solid(ColorToken::PrimaryPressed.rgba()).with_radius(side / 2.0);
    look.size = Sizing::fixed(side, side);
    look.font_size = side * 0.45;
    look
}

impl Component for SpeedDial {
    fn build(&self, cx: &mut BuildCx<'_>) {
        let open = cx.state(StateValue::Bool(false));
        let main_node: Rc<std::cell::Cell<Option<NodeId>>> = Rc::default();
        let shut = {
            let main = Rc::clone(&main_node);
            move |ev: &mut EventCx<'_>| -> bool {
                if pressed_key(ev) == Some(Key::Escape)
                    && matches!(ev.get(open), Some(StateValue::Bool(true)))
                {
                    ev.set(open, StateValue::Bool(false));
                    if let Some(main) = main.get() {
                        ev.request_focus(main);
                    }
                    ev.stop_propagation();
                    return true;
                }
                false
            }
        };
        let mut list = None;
        let mut glyph = None;
        let root = cx.flex(stack(Axis::Column, 12.0, Align::End), |cx| {
            let l = cx.flex(stack(Axis::Column, 10.0, Align::End), |cx| {
                for (caption, run) in &self.actions {
                    cx.flex(stack(Axis::Row, 10.0, Align::Center), |cx| {
                        label(caption.as_str())
                            .font_size(13.0)
                            .color(ColorToken::Foreground.rgba())
                            .build(cx);
                        let run = Rc::clone(run);
                        let flat = flat_button_keys(
                            cx,
                            "•",
                            round(
                                40.0,
                                ColorToken::Primary.rgba(),
                                ColorToken::OnPrimary.rgba(),
                            ),
                            Role::Button,
                            action(move |ev| {
                                ev.set(open, StateValue::Bool(false));
                                (run.borrow_mut())(ev);
                            }),
                            shut.clone(),
                        );
                        cx.semantics(
                            flat.node,
                            Semantics::role(Role::Button).with_label(caption.as_str()),
                        );
                    });
                }
            });
            cx.set_hidden(l, true);
            list = Some(l.id());
            let flat = flat_button_keys(
                cx,
                "+",
                round(
                    56.0,
                    ColorToken::Primary.rgba(),
                    ColorToken::OnPrimary.rgba(),
                ),
                Role::Button,
                action(move |ev| {
                    let now = matches!(ev.get(open), Some(StateValue::Bool(true)));
                    ev.set(open, StateValue::Bool(!now));
                }),
                shut.clone(),
            );
            cx.semantics(
                flat.node,
                Semantics::role(Role::Button).with_label(self.label.as_str()),
            );
            cx.bind_semantic_state(flat.node, move |cx| SemanticState {
                expanded: Some(matches!(cx.get(open), Some(StateValue::Bool(true)))),
                ..SemanticState::default()
            });
            main_node.set(Some(flat.node.id()));
            glyph = Some(flat.text);
        });
        cx.semantics(root, Semantics::role(Role::Group));
        let (list, glyph) = (list.expect("built"), glyph.expect("built"));
        cx.structure(|s| {
            s.store.add_structure_hook(root.id(), [open], move |s, _| {
                let is_open = matches!(s.states.get(open), Some(StateValue::Bool(true)));
                s.store.set_hidden(list, !is_open);
                s.store.set_text(
                    glyph,
                    line(
                        if is_open { "×" } else { "+" },
                        56.0 * 0.45,
                        ColorToken::OnPrimary.rgba(),
                    ),
                );
            });
        });
    }
}
