//! The [`Tour`] control — a guided walk through an interface, one bubble at
//! a time hung beside the node it explains.
//!
//! Each step names a target (a node built before the tour) and a title and
//! text. While the tour runs, its bubble is an anchored layer beside the
//! current step's target, flipped and shifted to stay in the window; it shows
//! the step's title and text, "2 of 5", and Back, Next (Done on the last) and
//! Skip buttons. The tour runs while its `Bool` cell is true — set it to start
//! the walk, from the first step; Skip, Done or Escape clears it and fires
//! `on_end` with whether the walk was finished. A step change re-anchors the
//! bubble and relabels it through a structure hook; nothing is rebuilt. The
//! bubble is a dialog named by the step's title, and takes the focus as each
//! step shows.
//!
//! ```
//! use viso_widgets::{tour, TourStep};
//! use viso_ui::{SemanticProjector, BuildCx, BindingTable, BoxStyle, Component, LeafStyle, NodeStore, Sizing, StateStore, StateValue, TextEdits, VirtualLists};
//!
//! let mut store = NodeStore::new();
//! let mut states = StateStore::new();
//! let mut bindings = BindingTable::new();
//! let mut lists = VirtualLists::new();
//! let mut text_edits = TextEdits::new();
//! let mut projectors = SemanticProjector::new();
//! let mut cx = BuildCx::with_reactive(&mut store, &mut states, &mut bindings, &mut lists, &mut text_edits, &mut projectors);
//! let running = cx.state(StateValue::Bool(true));
//! cx.flex(Default::default(), |cx| {
//!     let search = cx.leaf(LeafStyle { size: Sizing::fixed(120.0, 32.0), style: BoxStyle::NONE });
//!     tour(running)
//!         .step(TourStep::new(search, "Search", "Find anything from here."))
//!         .build(cx);
//! });
//! ```

use std::cell::RefCell;
use std::rc::Rc;

use viso_ui::{
    Align, Anchoring, Axis, BuildCx, ColorToken, Component, EventCx, FlexStyle, Handle, Inset,
    Justify, Key, Length, NodeId, Role, Semantics, Sizing, StateId, StateValue,
};

use super::pressable::{FlatLook, action, flat_button, line, outlined, pressed_key, stack};
use crate::text::label;

type OnEnd = Rc<RefCell<Option<Box<dyn FnMut(&mut EventCx<'_>, bool)>>>>;

/// One step of a [`Tour`]: the node it explains and what it says.
#[derive(Debug, Clone)]
pub struct TourStep {
    target: Handle,
    title: String,
    text: String,
}

impl TourStep {
    /// A step beside `target`, titled `title`, saying `text`.
    pub fn new(target: Handle, title: impl Into<String>, text: impl Into<String>) -> Self {
        TourStep {
            target,
            title: title.into(),
            text: text.into(),
        }
    }
}

/// A guided walk through an interface. See the [module docs](self).
pub struct Tour {
    running: StateId,
    steps: Vec<TourStep>,
    placement: Anchoring,
    on_end: OnEnd,
}

/// A tour that runs while the `Bool` cell `running` is true.
pub fn tour(running: StateId) -> Tour {
    Tour {
        running,
        steps: Vec::new(),
        placement: Anchoring::default(),
        on_end: Rc::new(RefCell::new(None)),
    }
}

impl Tour {
    /// Add `step` at the end.
    pub fn step(mut self, step: TourStep) -> Self {
        self.steps.push(step);
        self
    }

    /// Hang the bubble as `placement` says (defaults to below its target).
    pub fn placement(mut self, placement: Anchoring) -> Self {
        self.placement = placement;
        self
    }

    /// Call `handler` when the tour ends, with whether it was finished.
    pub fn on_end(self, handler: impl FnMut(&mut EventCx<'_>, bool) + 'static) -> Self {
        *self.on_end.borrow_mut() = Some(Box::new(handler));
        self
    }
}

struct Walk {
    running: StateId,
    at: StateId,
    len: usize,
    on_end: OnEnd,
}

impl Walk {
    fn now(&self, ev: &EventCx<'_>) -> usize {
        match ev.get(self.at) {
            Some(StateValue::Int(n)) => n.max(0) as usize,
            _ => 0,
        }
    }

    fn go(&self, ev: &mut EventCx<'_>, to: usize) {
        ev.set(self.at, StateValue::Int(to as i32));
    }

    fn end(&self, ev: &mut EventCx<'_>, finished: bool) {
        ev.set(self.running, StateValue::Bool(false));
        ev.set(self.at, StateValue::Int(0));
        if let Some(f) = self.on_end.borrow_mut().as_mut() {
            f(ev, finished);
        }
    }

    fn next(&self, ev: &mut EventCx<'_>) {
        let now = self.now(ev);
        if now + 1 >= self.len {
            self.end(ev, true);
        } else {
            self.go(ev, now + 1);
        }
    }
}

impl Component for Tour {
    fn build(&self, cx: &mut BuildCx<'_>) {
        if self.steps.is_empty() {
            return;
        }
        let at = cx.state(StateValue::Int(0));
        let walk = Rc::new(Walk {
            running: self.running,
            at,
            len: self.steps.len(),
            on_end: Rc::clone(&self.on_end),
        });
        let first = &self.steps[0];
        let mut parts = None;
        let bubble = cx.flex(
            FlexStyle {
                axis: Axis::Column,
                gap: 8.0,
                padding: Inset::all(14.0),
                align: Align::Stretch,
                justify: Justify::Start,
                size: Sizing {
                    width: Length::Fixed(280.0),
                    height: Length::Fit,
                },
                style: outlined(
                    ColorToken::Background.rgba(),
                    10.0,
                    1.0,
                    ColorToken::Primary.alpha(0.6),
                ),
            },
            |cx| {
                let title = label(first.title.as_str())
                    .font_size(16.0)
                    .weight(viso_ui::FontWeight(600))
                    .build_node(cx)
                    .id();
                let text = label(first.text.as_str())
                    .font_size(14.0)
                    .wrap()
                    .build_node(cx)
                    .id();
                let mut buttons = None;
                cx.flex(
                    FlexStyle {
                        size: Sizing {
                            width: Length::fill(),
                            height: Length::Fit,
                        },
                        ..stack(Axis::Row, 6.0, Align::Center)
                    },
                    |cx| {
                        let count = label(format!("1 of {}", self.steps.len()))
                            .font_size(12.0)
                            .color(ColorToken::Foreground.alpha(0.6))
                            .size(Sizing {
                                width: Length::fill(),
                                height: Length::Fit,
                            })
                            .build_node(cx)
                            .id();
                        let w = Rc::clone(&walk);
                        let skip = flat_button(
                            cx,
                            "Skip",
                            FlatLook::quiet(ColorToken::Foreground.rgba()),
                            Role::Button,
                            action(move |ev| w.end(ev, false)),
                        );
                        let w = Rc::clone(&walk);
                        let back = flat_button(
                            cx,
                            "Back",
                            FlatLook::quiet(ColorToken::Foreground.rgba()),
                            Role::Button,
                            action(move |ev| {
                                let now = w.now(ev);
                                w.go(ev, now.saturating_sub(1));
                            }),
                        );
                        let w = Rc::clone(&walk);
                        let next = flat_button(
                            cx,
                            "Next",
                            FlatLook::primary(),
                            Role::Button,
                            action(move |ev| w.next(ev)),
                        );
                        buttons = Some((count, skip.node.id(), back.node.id(), next));
                    },
                );
                parts = Some((title, text, buttons.expect("built")));
            },
        );
        cx.anchored(bubble, first.target, self.placement);
        cx.set_hidden(bubble, true);
        cx.focusable(bubble, true);
        let w = Rc::clone(&walk);
        cx.on_key(bubble, move |ev| match pressed_key(ev) {
            Some(Key::Escape) => {
                ev.stop_propagation();
                w.end(ev, false);
            }
            Some(Key::Right) => {
                ev.stop_propagation();
                w.next(ev);
            }
            Some(Key::Left) => {
                ev.stop_propagation();
                let now = w.now(ev);
                w.go(ev, now.saturating_sub(1));
            }
            _ => {}
        });
        let (title, text, (count, _skip, back, next)) = parts.expect("built");
        let steps: Vec<(NodeId, String, String)> = self
            .steps
            .iter()
            .map(|s| (s.target.id(), s.title.clone(), s.text.clone()))
            .collect();
        let (running, placement, bubble) = (self.running, self.placement, bubble.id());
        cx.structure(|s| {
            let show = move |s: &mut viso_ui::StructureCx<'_>| {
                let on = matches!(s.states.get(running), Some(StateValue::Bool(true)));
                s.store.set_hidden(bubble, !on);
                if !on {
                    return;
                }
                let i = match s.states.get(at) {
                    Some(StateValue::Int(n)) => (n.max(0) as usize).min(steps.len() - 1),
                    _ => 0,
                };
                let (target, t, body) = &steps[i];
                let ink = ColorToken::Foreground.rgba();
                s.store.set_anchor(bubble, Some((*target, placement)));
                s.store.set_text(title, line(t, 16.0, ink));
                let mut body_line = line(body, 14.0, ink);
                body_line.soft_wrap = true;
                s.store.set_text(text, body_line);
                s.store.set_text(
                    count,
                    line(
                        &format!("{} of {}", i + 1, steps.len()),
                        12.0,
                        ColorToken::Foreground.alpha(0.6),
                    ),
                );
                s.store.set_enabled(back, i > 0);
                let last = i + 1 == steps.len();
                s.store.set_text(
                    next.text,
                    line(
                        if last { "Done" } else { "Next" },
                        14.0,
                        ColorToken::OnPrimary.rgba(),
                    ),
                );
                s.store.set_semantics(
                    bubble,
                    Semantics::role(Role::Dialog)
                        .with_label(t.as_str())
                        .with_value(body.as_str()),
                );
                s.store.set_focused(Some(bubble));
            };
            show(s);
            s.store
                .add_structure_hook(bubble, [running, at], move |s, _| show(s));
        });
    }
}
