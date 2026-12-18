//! The [`FileTree`] control: a virtualized tree of folders and files.
//!
//! A `FileTree` shows a hierarchy as an indented list of rows: a folder's
//! chevron opens and closes it, the keyboard walks and opens the rows, and
//! one or several rows are selected. It is built for large trees: only the
//! rows on screen (and a few past either end) are mounted, as a virtual list
//! keyed by each node's [`NodeKey`], so an open or a close keeps every row
//! that stays.
//!
//! The tree is taken into one flat arena (a fixed-size entry a node and
//! every label in one buffer), with the rows it shows as a list of entries.
//! Opening a folder splices its rows in, closing it splices them out; the
//! selection, the cursor and the hovered row restyle only the rows mounted.
//! A folder's children can come later: one made with
//! [`TreeNode::unloaded`] asks for them through [`FileTree::on_load`] when
//! it first opens, and [`FileTreeHandle::set_children`] hands them over.
//!
//! ```
//! use viso_widgets::{file_tree, NodeKey, TreeNode};
//!
//! let control = file_tree(vec![TreeNode::dir(
//!     NodeKey(0),
//!     "src",
//!     vec![
//!         TreeNode::file(NodeKey(1), "main.rs"),
//!         TreeNode::file(NodeKey(2), "lib.rs"),
//!     ],
//! )])
//! .open(NodeKey(0))
//! .on_activate(|_, key| println!("open {key:?}"));
//! let _ = control;
//! ```
//!
//! See [`input`] for the pointer and the keys.

mod build;
mod command;
mod input;
mod model;
mod semantics;
mod tree;

use std::cell::RefCell;
use std::rc::Rc;

use viso_ui::{
    BoxStyle, BuildCx, ColorToken, Component, ControlHandle, EventCx, Rgba, Sizing, StateValue,
    VirtualListStyle,
};

pub use command::FileTreeHandle;
pub use model::{NodeKey, SelectOp, TreeNode};

use tree::{Built, Handlers, Tree};

/// How many rows a [`FileTree`] lets the user select at once.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SelectMode {
    /// One row at most: selecting one replaces the selection.
    #[default]
    Single,
    /// Any number: Shift selects a range, the primary modifier and Space
    /// add a row or take one away.
    Multi,
}

/// How a [`FileTree`] looks and lays out its rows.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FileTreeStyle {
    /// The tree's own size in its parent. Defaults to `Fill`.
    pub size: Sizing,
    /// Each row's height.
    pub row_height: f32,
    /// How far each level indents.
    pub indent: f32,
    /// The width of the chevron's column.
    pub arrow_width: f32,
    /// The gap between a row's parts.
    pub gap: f32,
    /// Rows mounted past either end of the viewport.
    pub overscan: u32,
    /// The viewport's own background and border.
    pub background: BoxStyle,
    /// A row's corner radius.
    pub radius: f32,
    /// The fill of the row under the pointer.
    pub hover: Rgba,
    /// The fill of a selected row while the tree holds the focus.
    pub selection: Rgba,
    /// The fill of a selected row while it does not.
    pub selection_idle: Rgba,
    /// The border of the cursor's row while the tree holds the focus.
    pub cursor: Rgba,
    /// That border's width.
    pub cursor_width: f32,
}

impl Default for FileTreeStyle {
    fn default() -> Self {
        FileTreeStyle {
            size: Sizing::fill(),
            row_height: 22.0,
            indent: 16.0,
            arrow_width: 16.0,
            gap: 2.0,
            overscan: VirtualListStyle::default().overscan,
            background: BoxStyle::NONE,
            radius: 4.0,
            hover: ColorToken::Foreground.alpha(0.045),
            selection: ColorToken::Primary.alpha(0.18),
            selection_idle: ColorToken::Foreground.alpha(0.08),
            cursor: ColorToken::Primary.rgba(),
            cursor_width: 1.0,
        }
    }
}

/// A virtualized tree of folders and files: see the [module docs](self).
pub struct FileTree {
    roots: RefCell<Vec<TreeNode>>,
    open: Vec<NodeKey>,
    selected: Vec<NodeKey>,
    select_mode: SelectMode,
    style: FileTreeStyle,
    label: String,
    handlers: RefCell<Handlers>,
    handle: Option<FileTreeHandle>,
}

/// A [`FileTree`] over `roots`, every folder closed, one row selectable.
pub fn file_tree(roots: Vec<TreeNode>) -> FileTree {
    FileTree {
        roots: RefCell::new(roots),
        open: Vec::new(),
        selected: Vec::new(),
        select_mode: SelectMode::default(),
        style: FileTreeStyle::default(),
        label: String::new(),
        handlers: RefCell::new(Handlers::default()),
        handle: None,
    }
}

impl FileTree {
    /// Open folder `key` from the start.
    pub fn open(mut self, key: NodeKey) -> Self {
        self.open.push(key);
        self
    }

    /// Select `key` from the start: the last one given in a single
    /// selection.
    pub fn select(mut self, key: NodeKey) -> Self {
        self.selected.push(key);
        self
    }

    /// How many rows can be selected at once (one by default).
    pub fn select_mode(mut self, mode: SelectMode) -> Self {
        self.select_mode = mode;
        self
    }

    /// Replace the whole [`FileTreeStyle`].
    pub fn style(mut self, style: FileTreeStyle) -> Self {
        self.style = style;
        self
    }

    /// The tree's own size in its parent (`Fill` by default).
    pub fn size(mut self, size: Sizing) -> Self {
        self.style.size = size;
        self
    }

    /// The tree's name to assistive technology.
    pub fn label(mut self, label: impl Into<String>) -> Self {
        self.label = label.into();
        self
    }

    /// Call `handler` with the selected keys whenever the selection changes.
    pub fn on_select(self, handler: impl FnMut(&mut EventCx<'_>, &[NodeKey]) + 'static) -> Self {
        self.handlers.borrow_mut().on_select = Some(Box::new(handler));
        self
    }

    /// Call `handler` with a file's key when it is opened: a double click,
    /// or Enter on its row.
    pub fn on_activate(self, handler: impl FnMut(&mut EventCx<'_>, NodeKey) + 'static) -> Self {
        self.handlers.borrow_mut().on_activate = Some(Box::new(handler));
        self
    }

    /// Call `handler` with a folder's key when one made with
    /// [`TreeNode::unloaded`] first opens; hand its children over with
    /// [`FileTreeHandle::set_children`].
    pub fn on_load(self, handler: impl FnMut(&mut EventCx<'_>, NodeKey) + 'static) -> Self {
        self.handlers.borrow_mut().on_load = Some(Box::new(handler));
        self
    }

    /// Call `handler` with the open folders' keys whenever the user (or the
    /// handle) opens or closes one.
    pub fn on_open(self, handler: impl FnMut(&mut EventCx<'_>, &[NodeKey]) + 'static) -> Self {
        self.handlers.borrow_mut().on_open = Some(Box::new(handler));
        self
    }

    /// Bind `handle`, minted with [`BuildCx::handle`] before the tree is
    /// built, so closures declared earlier can drive it.
    pub fn handle(mut self, handle: FileTreeHandle) -> Self {
        self.handle = Some(handle);
        self
    }

    /// Build the tree into `cx` and return its handle.
    pub fn build(mut self, cx: &mut BuildCx<'_>) -> FileTreeHandle {
        let handle = *self.handle.get_or_insert_with(|| cx.handle());
        Component::build(&self, cx);
        handle
    }
}

impl Component for FileTree {
    fn build(&self, cx: &mut BuildCx<'_>) {
        let tree = Rc::new(Tree::new(
            self.roots.take(),
            self.open.clone(),
            &self.selected,
            self.style,
            self.select_mode,
            self.handlers.take(),
        ));
        let revision = cx.state(StateValue::Int(0));
        let handle = build::build_list(cx, &tree, &self.label);
        let viewport = handle.id();
        cx.focusable(handle, true);
        cx.count_clicks(handle);
        let pointer = Rc::clone(&tree);
        cx.on_pointer(handle, move |ev| input::pointer(&pointer, ev));
        let keys = Rc::clone(&tree);
        cx.on_key(handle, move |ev| input::key(&keys, ev));
        let hook = Rc::clone(&tree);
        cx.structure(|s| {
            let canvas = s.lists.get(viewport).map_or(viewport, |list| list.canvas());
            tree.built.set(Some(Built {
                viewport,
                canvas,
                revision,
            }));
            // What was told before the list stood.
            tree::apply(&tree, s);
            s.store
                .add_structure_hook(viewport, [revision], move |s, _| tree::apply(&hook, s));
        });
        if let Some(bound) = self.handle {
            cx.bind_control(bound.id(), viewport, Rc::new(command::FileTreeParts(tree)));
        }
    }
}
