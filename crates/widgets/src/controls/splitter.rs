//! The [`Splitter`] control — two panes and a divider between them that the
//! pointer or the keys move, the panes re-laid out live as it goes.
//!
//! A splitter lays its panes side by side ([`Axis::Row`]) or stacked
//! ([`Axis::Column`]) with a bar between them. Where the bar stands is a
//! [`SplitAt`]: a share of the room the panes divide ([`SplitAt::Fraction`],
//! both panes growing with the splitter), or the leading or trailing pane's
//! extent ([`SplitAt::Start`], [`SplitAt::End`], that pane keeping its size
//! as the splitter resizes, the other taking the rest). A move keeps the kind
//! it was given.
//!
//! Dragging the bar moves it under the pointer, the grab point held; the
//! arrow keys move it by a step (Shift a larger one), Home and End to the
//! ends, and Enter folds the leading pane down to its minimum and back. The
//! panes never shrink below their minimums ([`Splitter::min`]). Each move
//! rewrites the two panes' sizes in place — a re-layout of the splitter's
//! box, no rebuild — and reports the new place through `on_change`.
//!
//! The bar is the one focusable node, a [`Role::Separator`] named by the
//! splitter's label: a share reports its percentage (0–100), a pinned pane its
//! extent in dp; assistive technology increments and decrements it like the
//! arrows. The bar shows the resize cursor, and lights under the pointer and
//! while dragged.
//!
//! ```
//! use viso_widgets::{SplitAt, splitter};
//! use viso_ui::{SemanticProjector, BuildCx, BindingTable, Component, LeafStyle, NodeStore, StateStore, TextEdits, VirtualLists};
//! use viso_ui::{BoxStyle, Sizing};
//!
//! let split = splitter("Editor / Preview")
//!     .at(SplitAt::Start(240.0))
//!     .min(120.0, 160.0)
//!     .panes(
//!         |cx| { cx.leaf(LeafStyle { size: Sizing::fill(), style: BoxStyle::NONE }); },
//!         |cx| { cx.leaf(LeafStyle { size: Sizing::fill(), style: BoxStyle::NONE }); },
//!     )
//!     .on_change(|_ev, at| {
//!         // remember where the user left it
//!         let _ = at;
//!     });
//!
//! let mut store = NodeStore::new();
//! let mut states = StateStore::new();
//! let mut bindings = BindingTable::new();
//! let mut lists = VirtualLists::new();
//! let mut text_edits = TextEdits::new();
//! let mut projectors = SemanticProjector::new();
//! let mut cx = BuildCx::with_reactive(&mut store, &mut states, &mut bindings, &mut lists, &mut text_edits, &mut projectors);
//! split.build(&mut cx);
//! ```

use std::rc::Rc;

use viso_ui::splitter::{OnSplit, SplitBar, SplitNodes, size_on};
pub use viso_ui::splitter::{SplitAt, SplitterStyle};
use viso_ui::{
    Align, Axis, BuildCx, Component, EventCx, FlexStyle, Justify, LeafStyle, Length, NodeId, Sizing,
};

type Pane = Box<dyn Fn(&mut BuildCx<'_>)>;

/// Two panes and a divider between them. Construct one with [`splitter`].
///
/// Invalidation: a move rewrites the two panes' sizes (`MEASURE | LAYOUT |
/// PAINT` on the panes) and the bar's semantic value; the bar's light swaps
/// its style (`PAINT`). Nothing is rebuilt.
pub struct Splitter {
    label: String,
    at: SplitAt,
    min: (f32, f32),
    style: SplitterStyle,
    panes: (Option<Pane>, Option<Pane>),
    on_change: Option<OnSplit>,
}

/// A splitter named `label`, its panes sharing the room evenly, side by side.
pub fn splitter(label: impl Into<String>) -> Splitter {
    Splitter {
        label: label.into(),
        at: SplitAt::default(),
        min: (0.0, 0.0),
        style: SplitterStyle::default(),
        panes: (None, None),
        on_change: None,
    }
}

impl Splitter {
    /// Build the leading and the trailing pane.
    pub fn panes(
        mut self,
        lead: impl Fn(&mut BuildCx<'_>) + 'static,
        trail: impl Fn(&mut BuildCx<'_>) + 'static,
    ) -> Self {
        self.panes = (Some(Box::new(lead)), Some(Box::new(trail)));
        self
    }

    /// Stand the bar at `at` (default an even share).
    pub fn at(mut self, at: SplitAt) -> Self {
        self.at = at;
        self
    }

    /// Keep the leading pane at least `lead` and the trailing one at least
    /// `trail` across (dp) when the bar moves.
    pub fn min(mut self, lead: f32, trail: f32) -> Self {
        self.min = (lead.max(0.0), trail.max(0.0));
        self
    }

    /// Call `handler` with where the bar stands after each move.
    pub fn on_change(mut self, handler: impl FnMut(&mut EventCx<'_>, SplitAt) + 'static) -> Self {
        let handler = std::cell::RefCell::new(handler);
        self.on_change = Some(Rc::new(move |ev: &mut EventCx<'_>, at| {
            if let Ok(mut f) = handler.try_borrow_mut() {
                f(ev, at);
            }
        }));
        self
    }

    /// Set the panes side by side ([`Axis::Row`]) or stacked
    /// ([`Axis::Column`]).
    pub fn axis(mut self, axis: Axis) -> Self {
        self.style.axis = axis;
        self
    }

    /// Replace the whole [`SplitterStyle`].
    pub fn style(mut self, style: SplitterStyle) -> Self {
        self.style = style;
        self
    }

    /// Set the splitter's own size within its parent (it fills it by default).
    pub fn size(mut self, size: Sizing) -> Self {
        self.style.size = size;
        self
    }
}

impl Component for Splitter {
    fn build(&self, cx: &mut BuildCx<'_>) {
        let style = self.style;
        let axis = style.axis;
        let pane = |cx: &mut BuildCx<'_>, build: &Option<Pane>| -> NodeId {
            cx.flex(
                FlexStyle {
                    axis,
                    align: Align::Stretch,
                    justify: Justify::Start,
                    size: size_on(axis, Length::fill(), Length::fill()),
                    ..FlexStyle::default()
                },
                |cx| {
                    if let Some(build) = build {
                        build(cx);
                    }
                },
            )
            .id()
        };
        let mut parts = None;
        let root = cx.flex(
            FlexStyle {
                axis,
                align: Align::Stretch,
                justify: Justify::Start,
                size: style.size,
                ..FlexStyle::default()
            },
            |cx| {
                let lead = pane(cx, &self.panes.0);
                let bar = cx
                    .leaf(LeafStyle {
                        size: size_on(axis, Length::Fixed(style.bar_size), Length::fill()),
                        style: style.bar,
                    })
                    .id();
                let trail = pane(cx, &self.panes.1);
                parts = Some((lead, bar, trail));
            },
        );
        let (lead, bar, trail) = parts.expect("the panes and the bar are built");
        let on_split = self
            .on_change
            .clone()
            .unwrap_or_else(|| Rc::new(|_: &mut EventCx<'_>, _| {}));
        SplitBar::attach(
            cx,
            SplitNodes {
                root: root.id(),
                lead,
                bar,
                trail,
            },
            &style,
            &self.label,
            self.min,
            self.at,
            on_split,
        );
    }
}
