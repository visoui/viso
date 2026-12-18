//! The [`AdaptiveSplit`] control — a list beside its detail, collapsing to a
//! stack where the room is narrow.
//!
//! Where the size class at the control is wide enough (expanded by default),
//! the list pane stands at its own width with the detail pane filling the
//! rest, a divider between them. Narrower, the two panes stack, one in front
//! at a time: the list, until the detail is shown, which brings it in over
//! the list as the platform's navigation does; a back gesture (Escape or
//! Backspace while focus is in the control, or the system back action)
//! returns to the list. Whether the detail is shown is kept across size
//! classes, so a window narrowed with the detail shown keeps it in front.
//!
//! The size class is the one the environment gives the control: the window's,
//! or the nearest adaptive scope's. Both panes build once; a size class
//! change relinks them between the side-by-side row and the stack without
//! rebuilding, so their state, scroll and focus survive. Focus in a pane the
//! stack folds away moves to the pane in front: back where it was when that
//! pane last had it, else its first focusable node.
//!
//! An app shows the detail and goes back through a [`SplitHandle`], from a
//! list row's handler say, and hears each change through
//! [`AdaptiveSplit::on_change`].
//!
//! ```
//! use viso_widgets::adaptive_split;
//! use viso_ui::{SemanticProjector, BuildCx, BindingTable, LeafStyle, NodeStore, StateStore, TextEdits, VirtualLists};
//! use viso_ui::{BoxStyle, Sizing};
//!
//! let split = adaptive_split()
//!     .list(|cx| { cx.leaf(LeafStyle { size: Sizing::fill(), style: BoxStyle::NONE }); })
//!     .detail(|cx| { cx.leaf(LeafStyle { size: Sizing::fill(), style: BoxStyle::NONE }); });
//!
//! let mut store = NodeStore::new();
//! let mut states = StateStore::new();
//! let mut bindings = BindingTable::new();
//! let mut lists = VirtualLists::new();
//! let mut text_edits = TextEdits::new();
//! let mut projectors = SemanticProjector::new();
//! let mut cx = BuildCx::with_reactive(&mut store, &mut states, &mut bindings, &mut lists, &mut text_edits, &mut projectors);
//! let handle = split.build(&mut cx);
//! ```

use std::cell::RefCell;
use std::rc::Rc;

use viso_ui::adaptive::SizeClass;
pub use viso_ui::adaptive_split::SplitPane;
use viso_ui::adaptive_split::{PaneNodes, PaneSplit, PaneStyle};
use viso_ui::{
    Align, Axis, BoxStyle, BuildCx, ColorToken, Component, Controls, EventCx, FlexStyle, Inset,
    Justify, LeafStyle, Length, PageTransition, Rgba, Role, Semantics, Sizing, StackStyle,
};

/// What runs with the detail shown or the list returned to.
type SharedPane = Rc<RefCell<Option<Box<dyn FnMut(&mut EventCx<'_>, SplitPane)>>>>;

/// A pane's content builder.
type PaneBuilder = Box<dyn Fn(&mut BuildCx<'_>)>;

viso_ui::control_handle! {
    /// A handle an app captures to drive a built [`AdaptiveSplit`]: show the
    /// detail, return to the list, and ask whether the panes stack. Call it
    /// from an event handler.
    ///
    /// `Copy`, an id alone: `build` returns it, or mint one first with
    /// [`BuildCx::handle`](viso_ui::BuildCx::handle) for closures declared
    /// before the control. Once the control is gone, every call is a no-op.
    pub struct SplitHandle;
}

impl SplitHandle {
    /// Show the detail: in front, over the list, while the panes stack.
    pub fn show_detail(self, ev: &mut EventCx<'_>) {
        if let Some(split) = ev.control::<PaneSplit>(self.0) {
            split.show(ev, SplitPane::Detail);
        }
    }

    /// Return to the list: in front again while the panes stack.
    pub fn show_list(self, ev: &mut EventCx<'_>) {
        if let Some(split) = ev.control::<PaneSplit>(self.0) {
            split.show(ev, SplitPane::List);
        }
    }

    /// Whether the panes stack at the size class the control has now, `false`
    /// once it is gone.
    pub fn stacked(self, ev: &mut EventCx<'_>) -> bool {
        ev.control::<PaneSplit>(self.0)
            .is_some_and(|split| split.stacked() == Some(true))
    }
}

/// How an [`AdaptiveSplit`] looks and where it stacks.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AdaptiveSplitStyle {
    /// The control's own size within its parent (default `Fill` both ways).
    pub size: Sizing,
    /// The list pane's width beside the detail.
    pub list_width: f32,
    /// The divider between the panes side by side, and its width.
    pub divider: Rgba,
    pub divider_width: f32,
    /// The narrowest size class the panes stand side by side at; narrower,
    /// they stack.
    pub side_by_side: SizeClass,
    /// How the stacked panes trade places: the platform's own way by default.
    pub transition: PageTransition,
}

impl Default for AdaptiveSplitStyle {
    fn default() -> Self {
        let panes = PaneStyle::default();
        AdaptiveSplitStyle {
            size: Sizing::fill(),
            list_width: panes.list_width,
            divider: ColorToken::Outline.rgba(),
            divider_width: 1.0,
            side_by_side: panes.side_by_side,
            transition: panes.transition,
        }
    }
}

/// A list beside its detail, collapsing to a stack where the room is narrow.
/// Construct one with [`adaptive_split`]; see the [module docs](self).
pub struct AdaptiveSplit {
    list: Option<PaneBuilder>,
    detail: Option<PaneBuilder>,
    detail_shown: bool,
    style: AdaptiveSplitStyle,
    on_change: SharedPane,
    handle: Option<SplitHandle>,
}

/// A split with empty panes, the list in front.
pub fn adaptive_split() -> AdaptiveSplit {
    AdaptiveSplit {
        list: None,
        detail: None,
        detail_shown: false,
        style: AdaptiveSplitStyle::default(),
        on_change: Rc::new(RefCell::new(None)),
        handle: None,
    }
}

impl AdaptiveSplit {
    /// Build the list pane's content with `pane`.
    pub fn list(mut self, pane: impl Fn(&mut BuildCx<'_>) + 'static) -> Self {
        self.list = Some(Box::new(pane));
        self
    }

    /// Build the detail pane's content with `pane`.
    pub fn detail(mut self, pane: impl Fn(&mut BuildCx<'_>) + 'static) -> Self {
        self.detail = Some(Box::new(pane));
        self
    }

    /// Start with the detail shown (default the list in front).
    pub fn detail_shown(mut self, shown: bool) -> Self {
        self.detail_shown = shown;
        self
    }

    /// Run `handler` with the pane shown in front each time the detail is
    /// shown or the list returned to, by the handle or a back gesture.
    pub fn on_change(self, handler: impl FnMut(&mut EventCx<'_>, SplitPane) + 'static) -> Self {
        *self.on_change.borrow_mut() = Some(Box::new(handler));
        self
    }

    /// Replace the whole [`AdaptiveSplitStyle`].
    pub fn style(mut self, style: AdaptiveSplitStyle) -> Self {
        self.style = style;
        self
    }

    /// Stand the panes side by side from size class `class` up (default
    /// expanded).
    pub fn side_by_side(mut self, class: SizeClass) -> Self {
        self.style.side_by_side = class;
        self
    }

    /// Bind `handle`, minted with [`BuildCx::handle`](viso_ui::BuildCx::handle)
    /// before the control is built.
    pub fn handle(mut self, handle: SplitHandle) -> Self {
        self.handle = Some(handle);
        self
    }

    /// Build the control into `cx` and return its handle.
    pub fn build(mut self, cx: &mut BuildCx<'_>) -> SplitHandle {
        let handle = *self.handle.get_or_insert_with(|| cx.handle());
        Component::build(&self, cx);
        handle
    }
}

impl Component for AdaptiveSplit {
    fn build(&self, cx: &mut BuildCx<'_>) {
        let style = self.style;
        let fill = FlexStyle {
            axis: Axis::Column,
            gap: 0.0,
            padding: Inset::all(0.0),
            align: Align::Stretch,
            justify: Justify::Start,
            size: Sizing::fill(),
            style: BoxStyle::NONE,
        };
        let pane = |cx: &mut BuildCx<'_>, content: &Option<PaneBuilder>| {
            let node = cx.flex(fill, |cx| {
                if let Some(content) = content {
                    content(cx);
                }
            });
            cx.semantics(node, Semantics::role(Role::Group));
            node.id()
        };
        let mut nodes = None;
        let root = cx.flex(
            FlexStyle {
                axis: Axis::Row,
                size: style.size,
                ..fill
            },
            |cx| {
                let list = pane(cx, &self.list);
                let divider = cx.leaf(LeafStyle {
                    size: Sizing {
                        width: Length::Fixed(style.divider_width),
                        height: Length::fill(),
                    },
                    style: BoxStyle::NONE,
                });
                let detail = pane(cx, &self.detail);
                let stack = cx.stack(
                    StackStyle {
                        size: Sizing::fill(),
                        ..Default::default()
                    },
                    |_| {},
                );
                nodes = Some((list, divider.id(), detail, stack.id()));
            },
        );
        cx.semantics(root, Semantics::role(Role::Group));
        let (list, divider, detail, stack) = nodes.expect("built");
        let on_change = Rc::clone(&self.on_change);
        let split = PaneSplit::attach(
            cx,
            PaneNodes {
                root: root.id(),
                list,
                divider,
                detail,
                stack,
            },
            PaneStyle {
                list_width: style.list_width,
                side_by_side: style.side_by_side,
                transition: style.transition,
            },
            style.divider,
            if self.detail_shown {
                SplitPane::Detail
            } else {
                SplitPane::List
            },
            Rc::new(move |ev, pane| {
                if let Some(f) = on_change.borrow_mut().as_mut() {
                    f(ev, pane);
                }
            }),
        );
        if let Some(handle) = self.handle {
            cx.bind_control(handle.0, root.id(), Rc::new(split));
        }
    }
}
