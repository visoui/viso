//! The [`AdaptiveNavigation`] control — an app's top-level destinations, as a
//! bottom bar, a rail or a sidebar by size class.
//!
//! Each destination is a caption, an optional icon and a page; the selected
//! destination's page fills the content area and the others fold away. How
//! the destinations are laid out follows the size class the environment gives
//! the control (the window's, or the nearest adaptive scope's), by default:
//!
//! - compact: a bar along the bottom, the destinations sharing its width,
//!   each icon above its caption;
//! - medium: a rail along the leading edge, the destinations stacked from
//!   the top, each icon above its caption;
//! - expanded: a sidebar along the leading edge, each icon beside its
//!   caption.
//!
//! A press on a destination selects it; so do the arrows while one has the
//! focus (along the bar, mirrored right to left, or up and down the rail and
//! the sidebar), Home and End going to the first and last. The destinations
//! are one Tab stop, landing on the selected one.
//!
//! Every page builds once. A size class change re-arranges the same nodes —
//! the bar moves to the other side of the content and turns its axis — so the
//! pages' state and the focus survive it.
//!
//! Semantics: a `group` holding a `tablist` of `tab`s named by their
//! captions, each announcing whether it is selected and its place, and a
//! `tabpanel` per destination.
//!
//! ```
//! use viso_widgets::adaptive_navigation;
//! use viso_ui::{SemanticProjector, BuildCx, BindingTable, LeafStyle, NodeStore, StateStore, TextEdits, VirtualLists};
//! use viso_ui::{BoxStyle, Sizing};
//!
//! let nav = adaptive_navigation()
//!     .destination("Home", |cx| { cx.leaf(LeafStyle { size: Sizing::fill(), style: BoxStyle::NONE }); })
//!     .destination("Search", |cx| { cx.leaf(LeafStyle { size: Sizing::fill(), style: BoxStyle::NONE }); })
//!     .on_change(|_ev, destination| { let _ = destination; });
//!
//! let mut store = NodeStore::new();
//! let mut states = StateStore::new();
//! let mut bindings = BindingTable::new();
//! let mut lists = VirtualLists::new();
//! let mut text_edits = TextEdits::new();
//! let mut projectors = SemanticProjector::new();
//! let mut cx = BuildCx::with_reactive(&mut store, &mut states, &mut bindings, &mut lists, &mut text_edits, &mut projectors);
//! let handle = nav.build(&mut cx);
//! ```

use std::cell::RefCell;
use std::rc::Rc;

pub use viso_ui::adaptive_navigation::{AdaptiveNavigationStyle, NavigationLayout};
use viso_ui::adaptive_navigation::{Destinations, NavNodes, NavigationButton};
use viso_ui::{
    Align, Axis, BoxStyle, BuildCx, Component, Controls, EventCx, FlexStyle, Inset, Justify, Role,
    Semantics, Sizing, StackStyle,
};

/// What runs with a destination selected.
type SharedSelect = Rc<RefCell<Option<Box<dyn FnMut(&mut EventCx<'_>, usize)>>>>;

/// A page's or an icon's builder.
type Builder = Box<dyn Fn(&mut BuildCx<'_>)>;

viso_ui::control_handle! {
    /// A handle an app captures to select a built [`AdaptiveNavigation`]'s
    /// destinations from an event handler.
    ///
    /// `Copy`, an id alone: `build` returns it, or mint one first with
    /// [`BuildCx::handle`](viso_ui::BuildCx::handle). Once the control is
    /// gone, every call is a no-op.
    pub struct DestinationHandle;
}

impl DestinationHandle {
    /// Select destination `destination`, reporting it; past the last one, a
    /// no-op.
    pub fn select(self, ev: &mut EventCx<'_>, destination: usize) {
        if let Some(parts) = ev.control::<Destinations>(self.0) {
            parts.select(ev, destination);
        }
    }

    /// The selected destination, `None` once the control is gone.
    pub fn selected(self, ev: &mut EventCx<'_>) -> Option<usize> {
        ev.control::<Destinations>(self.0)
            .and_then(|parts| parts.selected(ev))
    }

    /// How the destinations are laid out now, `None` once the control is
    /// gone or before its first arrangement.
    pub fn layout(self, ev: &mut EventCx<'_>) -> Option<NavigationLayout> {
        ev.control::<Destinations>(self.0)
            .and_then(|parts| parts.layout())
    }
}

/// One destination as declared.
struct Destination {
    caption: String,
    icon: Option<Builder>,
    page: Builder,
}

/// An app's top-level destinations, as a bottom bar, a rail or a sidebar by
/// size class. Construct one with [`adaptive_navigation`]; see the
/// [module docs](self).
pub struct AdaptiveNavigation {
    destinations: Vec<Destination>,
    selected: usize,
    style: AdaptiveNavigationStyle,
    on_change: SharedSelect,
    handle: Option<DestinationHandle>,
}

/// A control with no destinations yet, the first to be selected.
pub fn adaptive_navigation() -> AdaptiveNavigation {
    AdaptiveNavigation {
        destinations: Vec::new(),
        selected: 0,
        style: AdaptiveNavigationStyle::default(),
        on_change: Rc::new(RefCell::new(None)),
        handle: None,
    }
}

impl AdaptiveNavigation {
    /// Add a destination captioned `caption` whose page `page` builds.
    pub fn destination(
        mut self,
        caption: impl Into<String>,
        page: impl Fn(&mut BuildCx<'_>) + 'static,
    ) -> Self {
        self.destinations.push(Destination {
            caption: caption.into(),
            icon: None,
            page: Box::new(page),
        });
        self
    }

    /// Add a destination captioned `caption` beside the icon `icon` builds,
    /// whose page `page` builds.
    pub fn destination_with_icon(
        mut self,
        caption: impl Into<String>,
        icon: impl Fn(&mut BuildCx<'_>) + 'static,
        page: impl Fn(&mut BuildCx<'_>) + 'static,
    ) -> Self {
        self.destinations.push(Destination {
            caption: caption.into(),
            icon: Some(Box::new(icon)),
            page: Box::new(page),
        });
        self
    }

    /// Start with destination `destination` selected (default the first).
    pub fn selected(mut self, destination: usize) -> Self {
        self.selected = destination;
        self
    }

    /// Run `handler` with each destination selected.
    pub fn on_change(self, handler: impl FnMut(&mut EventCx<'_>, usize) + 'static) -> Self {
        *self.on_change.borrow_mut() = Some(Box::new(handler));
        self
    }

    /// Replace the whole [`AdaptiveNavigationStyle`].
    pub fn style(mut self, style: AdaptiveNavigationStyle) -> Self {
        self.style = style;
        self
    }

    /// Lay the destinations out as `compact`, `medium` and `expanded` say at
    /// each size class (default bar, rail, sidebar).
    pub fn layouts(
        mut self,
        compact: NavigationLayout,
        medium: NavigationLayout,
        expanded: NavigationLayout,
    ) -> Self {
        self.style.layouts = [compact, medium, expanded];
        self
    }

    /// Bind `handle`, minted with [`BuildCx::handle`](viso_ui::BuildCx::handle)
    /// before the control is built.
    pub fn handle(mut self, handle: DestinationHandle) -> Self {
        self.handle = Some(handle);
        self
    }

    /// Build the control into `cx` and return its handle.
    pub fn build(mut self, cx: &mut BuildCx<'_>) -> DestinationHandle {
        let handle = *self.handle.get_or_insert_with(|| cx.handle());
        Component::build(&self, cx);
        handle
    }
}

impl Component for AdaptiveNavigation {
    fn build(&self, cx: &mut BuildCx<'_>) {
        let style = self.style;
        let count = self.destinations.len();
        let initial = (count > 0).then(|| self.selected.min(count - 1));
        let fill = FlexStyle {
            axis: Axis::Column,
            gap: 0.0,
            padding: Inset::all(0.0),
            align: Align::Stretch,
            justify: Justify::Start,
            size: Sizing::fill(),
            style: BoxStyle::NONE,
        };
        let mut built = None;
        let root = cx.flex(
            FlexStyle {
                size: style.size,
                ..fill
            },
            |cx| {
                let content = cx.stack(
                    StackStyle {
                        size: Sizing::fill(),
                        ..Default::default()
                    },
                    |cx| {
                        for d in &self.destinations {
                            let page = cx.flex(fill, |cx| (d.page)(cx));
                            cx.semantics(
                                page,
                                Semantics::role(Role::TabPanel).with_label(d.caption.clone()),
                            );
                        }
                    },
                );
                let buttons: Vec<NavigationButton<'_>> = self
                    .destinations
                    .iter()
                    .map(|d| NavigationButton {
                        caption: &d.caption,
                        icon: d
                            .icon
                            .as_deref()
                            .map(|icon| icon as &dyn Fn(&mut BuildCx<'_>)),
                    })
                    .collect();
                built = Some((
                    content.id(),
                    Destinations::list(cx, &style, &buttons, initial),
                ));
            },
        );
        cx.semantics(root, Semantics::role(Role::Group));
        // The list is its own strip.
        let (content, (list, buttons)) = built.expect("built");
        let strip = list;
        let captions: Vec<(_, &str)> = buttons
            .iter()
            .zip(&self.destinations)
            .map(|(&b, d)| (b, d.caption.as_str()))
            .collect();
        let on_change = Rc::clone(&self.on_change);
        let destinations = Destinations::attach(
            cx,
            NavNodes {
                root: root.id(),
                strip,
                list,
                content,
            },
            &captions,
            style,
            initial,
            Rc::new(move |ev, to| {
                if let Some(f) = on_change.borrow_mut().as_mut() {
                    f(ev, to);
                }
            }),
        );
        if let Some(handle) = self.handle {
            cx.bind_control(handle.0, root.id(), Rc::new(destinations));
        }
    }
}
