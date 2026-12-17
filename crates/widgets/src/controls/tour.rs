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

use viso_ui::tour::{TourActions, TourBubble, TourStepShown};
use viso_ui::{Anchoring, BuildCx, Component, EventCx, Handle, NodeId, StateId, StateValue};

use super::pressable::action;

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
        let (skip, back, next) = (Rc::clone(&walk), Rc::clone(&walk), walk);
        let bubble = TourBubble::build(
            cx,
            self.steps[0].target.id(),
            self.placement,
            TourActions {
                skip: action(move |ev| skip.end(ev, false)),
                back: action(move |ev| {
                    let now = back.now(ev);
                    back.go(ev, now.saturating_sub(1));
                }),
                next: action(move |ev| next.next(ev)),
            },
        );
        let steps: Vec<(NodeId, String, String)> = self
            .steps
            .iter()
            .map(|s| (s.target.id(), s.title.clone(), s.text.clone()))
            .collect();
        let running = self.running;
        cx.structure(|s| {
            let show = move |s: &mut viso_ui::StructureCx<'_>| {
                if !matches!(s.states.get(running), Some(StateValue::Bool(true))) {
                    bubble.show(s.store, None);
                    return;
                }
                let i = match s.states.get(at) {
                    Some(StateValue::Int(n)) => (n.max(0) as usize).min(steps.len() - 1),
                    _ => 0,
                };
                let (target, title, text) = &steps[i];
                let step = TourStepShown {
                    title,
                    text,
                    at: i,
                    count: steps.len(),
                    target: *target,
                };
                bubble.show(s.store, Some(step));
            };
            show(s);
            s.store
                .add_structure_hook(bubble.node(), [running, at], move |s, _| show(s));
        });
    }
}
