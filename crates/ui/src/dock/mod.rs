//! The [`Dock`] control — an IDE-style container of panels in splits and tab
//! groups, rearranged by dragging.
//!
//! A dock lays a set of panels out as a [`DockTree`]: binary splits along an
//! axis, each with a bar between its two sides, down to tab groups that show
//! one panel at a time. Dragging a bar resizes its two sides live; clicking a
//! tab, or Enter, Space and the arrows on a focused tab, shows its panel;
//! dragging a tab onto another group joins it, onto a group's edge splits the
//! group with the panel on that side, a hint showing where it would land.
//! Every such change is reported with the arrangement after it, so an app can
//! save it and hand it back with [`DockHandle::set_tree`].
//!
//! # The model
//!
//! The tree is the one source of truth, held by the control's parts. Each
//! panel's content is built once — from a builder, or a node the caller built
//! and hands over — into a host node that outlives every rearrangement: a
//! structural change parks the hosts on a hidden shelf, builds the splits and
//! tab groups again from the tree, and moves each host into its group, so a
//! panel keeps its subtree, its state and its scroll as it moves. Resizing
//! and switching tabs change nodes in place and build nothing.
//!
//! ```
//! use viso_ui::dock::{dock, DockNode, DockTree, PanelKey};
//! use viso_ui::{Axis, BoxStyle, LeafStyle, Sizing};
//!
//! let editor = PanelKey(0);
//! let sidebar = PanelKey(1);
//! let control = dock(DockTree::new(DockNode::split(
//!         Axis::Row,
//!         0.25,
//!         DockNode::panel(sidebar),
//!         DockNode::panel(editor),
//!     )))
//!     .titled_panel(sidebar, "Files", |cx| {
//!         cx.leaf(LeafStyle { size: Sizing::fill(), style: BoxStyle::NONE });
//!     })
//!     .titled_panel(editor, "main.rs", |cx| {
//!         cx.leaf(LeafStyle { size: Sizing::fill(), style: BoxStyle::NONE });
//!     });
//! let _ = control;
//! ```
//!
//! Floating panels ([`DockHandle::float`]) sit over the docked tree at a
//! rectangle, their tab dragged back onto a group to dock them again.
//!
//! Accessibility: the dock is a [`Region`](crate::Role::Region); a tab group
//! with a strip is a `TabList` of `Tab`s over a `TabPanel` per panel, each
//! named by its panel's title; a bar is a `Separator` reporting its share. The
//! drag has its programmatic equivalent in the handle.

mod build;
mod command;
mod drag;
mod reconcile;
mod semantics;
mod tree;

use std::collections::HashMap;
use std::rc::Rc;

use crate::{BoxStyle, BuildCx, ColorToken, Component, EventCx, NodeId, Sizing};

pub use command::DockHandle;
pub use reconcile::retitle;
pub use tree::{DockNode, DockTree, DropPart, Floating, PanelKey};

/// A panel's content builder: it builds the panel's subtree, once, into the
/// host the panel keeps through every rearrangement.
pub type PanelContent = Box<dyn Fn(&mut BuildCx<'_>)>;

/// What a change the user made to the arrangement calls, with the arrangement
/// after it.
pub type OnDockChange = Rc<dyn Fn(&mut EventCx<'_>, &DockTree)>;

/// The titles panels were given, keyed by panel: what a panel's tab shows and
/// what it announces.
pub(super) type Titles = HashMap<PanelKey, String>;

/// How a [`Dock`] looks and sizes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DockStyle {
    /// The control's own size request within its parent. Defaults to `Fill`.
    pub size: Sizing,
    /// The bar between a split's two sides, at rest.
    pub seam: BoxStyle,
    /// A tab group's strip of tabs.
    pub tab: BoxStyle,
}

impl Default for DockStyle {
    fn default() -> Self {
        DockStyle {
            size: Sizing::fill(),
            seam: BoxStyle::solid(ColorToken::Outline.rgba()),
            tab: BoxStyle::solid(ColorToken::Surface.rgba()),
        }
    }
}

/// Where a panel's content comes from.
enum Content {
    /// Built by this builder into a host of the dock's.
    Build(PanelContent),
    /// A node the caller built: the dock moves it, and keeps it as the host.
    Node(NodeId),
}

/// An IDE-style container of dockable, draggable panels.
///
/// Construct one with [`dock`] over an initial [`DockTree`], give each panel
/// its content with [`Dock::titled_panel`] (or [`Dock::adopt`] a node already
/// built), and [`Dock::build`] it. See the [module docs](self).
pub struct Dock {
    tree: DockTree,
    /// Each panel's content, in the order given.
    contents: Vec<(PanelKey, Content)>,
    titles: Titles,
    style: DockStyle,
    handle: Option<DockHandle>,
    on_change: Option<OnDockChange>,
}

/// A [`Dock`] over the arrangement `tree`, with no panel content yet.
pub fn dock(tree: DockTree) -> Dock {
    Dock {
        tree,
        contents: Vec::new(),
        titles: HashMap::new(),
        style: DockStyle::default(),
        handle: None,
        on_change: None,
    }
}

impl Dock {
    /// Builds the panel `key` with `content`, once. Giving a key twice keeps
    /// the later content.
    pub fn panel(mut self, key: PanelKey, content: impl Fn(&mut BuildCx<'_>) + 'static) -> Self {
        self.contents.retain(|(k, _)| *k != key);
        self.contents.push((key, Content::Build(Box::new(content))));
        self
    }

    /// Builds the panel `key` with `content`, titled `title`: what its tab
    /// shows and what names it to assistive technology.
    pub fn titled_panel(
        mut self,
        key: PanelKey,
        title: impl Into<String>,
        content: impl Fn(&mut BuildCx<'_>) + 'static,
    ) -> Self {
        self.titles.insert(key, title.into());
        self.panel(key, content)
    }

    /// Takes `node`, built already, as the panel `key`, titled `title`: the
    /// dock moves the node into the panel's group, and keeps it through every
    /// rearrangement. An empty title takes the node's accessible label.
    pub fn adopt(mut self, key: PanelKey, title: impl Into<String>, node: NodeId) -> Self {
        let title = title.into();
        if !title.is_empty() {
            self.titles.insert(key, title);
        }
        self.contents.retain(|(k, _)| *k != key);
        self.contents.push((key, Content::Node(node)));
        self
    }

    /// Replace the whole [`DockStyle`].
    pub fn style(mut self, style: DockStyle) -> Self {
        self.style = style;
        self
    }

    /// Set the control's own size request within its parent (defaults to `Fill`).
    pub fn size(mut self, size: Sizing) -> Self {
        self.style.size = size;
        self
    }

    /// Calls `on_change` with the arrangement after each change the user
    /// makes: a bar dragged or stepped, a tab shown, a panel dragged to
    /// another place. A change code makes through the handle calls nothing.
    pub fn on_change(mut self, on_change: impl Fn(&mut EventCx<'_>, &DockTree) + 'static) -> Self {
        self.on_change = Some(Rc::new(on_change));
        self
    }

    /// Bind `handle`, minted with [`BuildCx::handle`] before the dock is
    /// built, so closures declared earlier can drive it.
    pub fn handle(mut self, handle: DockHandle) -> Self {
        self.handle = Some(handle);
        self
    }

    /// Build the dock into `cx` and return its handle.
    pub fn build(mut self, cx: &mut BuildCx<'_>) -> DockHandle {
        let handle = *self.handle.get_or_insert_with(|| cx.handle());
        build::mount(cx, self.spec(), handle);
        handle
    }

    /// What the build reads, the panel builders lent.
    fn spec(&self) -> build::Spec<'_> {
        build::Spec {
            tree: self.tree.clone(),
            contents: self
                .contents
                .iter()
                .map(|(key, content)| {
                    let source = match content {
                        Content::Build(build) => build::Source::Build(build.as_ref()),
                        Content::Node(node) => build::Source::Node(*node),
                    };
                    (*key, source)
                })
                .collect(),
            titles: self.titles.clone(),
            style: self.style,
            on_change: self.on_change.clone(),
        }
    }
}

impl Component for Dock {
    fn build(&self, cx: &mut BuildCx<'_>) {
        let handle = self.handle.unwrap_or_else(|| cx.handle());
        build::mount(cx, self.spec(), handle);
    }
}
