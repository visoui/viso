//! The [`SpeedDial`]: a floating action button that opens a column of
//! labelled actions above it.
//!
//! The main button toggles the dial: open, its actions show stacked above it
//! (each a caption beside a round button, the whole row pressed as one), and
//! the main button's plus turns into a cross. A press on an action runs it
//! and shuts the dial; Escape shuts it too and gives the focus back to the
//! main button. The main button is announced as expanded or not; each action
//! is a button named by its caption. The widgets' `SpeedDial` and the view's `SpeedDial` node both
//! build it.
//!
//! ```
//! use viso_ui::speed_dial::speed_dial;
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

use std::cell::Cell;
use std::rc::Rc;

use crate::press::{
    Action, FlatLook, action, caption_leaf, flat_button_keys, line, on_press_keys, pressed_key,
    stack,
};
use crate::{
    Align, Axis, BoxStyle, BuildCx, ColorToken, Component, EventCx, FlexStyle, Inset,
    InteractionStyle, Justify, Key, NodeId, Rgba, Role, SemanticState, Semantics, Sizing,
    StateValue,
};

/// The main button's side, in dp.
const MAIN_SIDE: f32 = 56.0;
/// An action's button's side, in dp.
const ACTION_SIDE: f32 = 40.0;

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
fn round(side: f32, fill: Rgba, ink: Rgba) -> FlatLook {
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
        self.build_parts(cx);
    }
}

impl SpeedDial {
    /// Builds the dial, returning its column.
    pub fn build_parts(&self, cx: &mut BuildCx<'_>) -> NodeId {
        let open = cx.state(StateValue::Bool(false));
        let main_node: Rc<Cell<Option<NodeId>>> = Rc::default();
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
        let (fill, ink) = (ColorToken::Primary.rgba(), ColorToken::OnPrimary.rgba());
        let mut list = None;
        let mut glyph = None;
        let root = cx.flex(stack(Axis::Column, 12.0, Align::End), |cx| {
            // The actions' buttons stand centred over the main one.
            let inset = (MAIN_SIDE - ACTION_SIDE) / 2.0;
            let column = FlexStyle {
                padding: Inset {
                    left: 0.0,
                    top: 0.0,
                    right: inset,
                    bottom: 0.0,
                },
                ..stack(Axis::Column, 10.0, Align::End)
            };
            let l = cx.flex(column, |cx| {
                for (caption, run) in &self.actions {
                    let (pressed, hovered) = (
                        cx.state(StateValue::Bool(false)),
                        cx.state(StateValue::Bool(false)),
                    );
                    let row = cx.flex(stack(Axis::Row, 10.0, Align::Center), |cx| {
                        caption_leaf(cx, line(caption, 13.0, ColorToken::Foreground.rgba()));
                        let look = round(ACTION_SIDE, fill, ink);
                        let dot = cx.flex(
                            FlexStyle {
                                axis: Axis::Row,
                                gap: 0.0,
                                padding: Inset::all(0.0),
                                align: Align::Center,
                                justify: Justify::Center,
                                size: look.size,
                                style: look.resting,
                            },
                            |cx| {
                                caption_leaf(cx, line("•", look.font_size, ink));
                            },
                        );
                        cx.interaction_style(
                            dot,
                            InteractionStyle {
                                resting: look.resting,
                                hover: look.hover,
                                pressed: look.pressed,
                                pressed_cell: Some(pressed),
                                hover_cell: Some(hovered),
                            },
                        );
                    });
                    let run = Rc::clone(run);
                    on_press_keys(
                        cx,
                        row,
                        action(move |ev| {
                            ev.set(open, StateValue::Bool(false));
                            (run.borrow_mut())(ev);
                        }),
                        Some((pressed, hovered)),
                        shut.clone(),
                    );
                    cx.semantics(
                        row,
                        Semantics::role(Role::Button).with_label(caption.as_str()),
                    );
                }
            });
            cx.set_hidden(l, true);
            list = Some(l.id());
            let flat = flat_button_keys(
                cx,
                "+",
                round(MAIN_SIDE, fill, ink),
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
                    line(if is_open { "×" } else { "+" }, MAIN_SIDE * 0.45, ink),
                );
            });
        });
        root.id()
    }
}
