//! The **red tree**: a navigable, position-aware view layered over the immutable
//! [`GreenNode`] tree.
//!
//! The green tree ([`super::cst`]) is offset-relative and parent-unaware — a
//! subtree carries only its own length so it can be shared and spliced. That is
//! exactly what a compiler wants for storage, but a formatter, an LSP, name
//! resolution, and the typed AST all need the opposite: absolute positions, a way
//! to walk *up* to a parent, and stable per-node identity. The red tree supplies
//! those without duplicating the tree — each red node is a thin handle carrying a
//! pointer to its green node plus the context the green node lacks: its parent,
//! its absolute start offset, and its index among the parent's children.
//!
//! This is the rust-analyzer red/green design. Red nodes are created on demand as
//! you navigate and kept in one arena per tree, so repeated
//! `children()`/`parent()` calls over the same subtree never re-walk it. Every
//! handle shares the arena and nodes name each other by index, so any handle
//! walks up to the root however long it outlives the others, and the tree goes
//! with its last handle. It is a cold-path editor/compiler structure, so the
//! `Rc` sharing and the interior-mutable arena are deliberate and allowed.
//!
//! Identity: two [`SyntaxNode`]s are the same tree position when they wrap the
//! same green node pointer at the same absolute offset — see [`SyntaxNode::eq`].
//! That is stronger than green equality (an identical subtree can appear twice)
//! and is what rename/goto/reference tooling keys on.

use std::cell::RefCell;
use std::fmt;
use std::rc::Rc;

use super::cst::{GreenChild, GreenNode, GreenToken};
use super::kind::SyntaxKind;
use super::span::{TextRange, TextSize};

/// No node: the root's parent, a token's child slot, a child list not laid out.
const NONE: u32 = u32::MAX;

/// The red nodes of one tree, each built once on first navigation and kept
/// while any handle into the tree lives. Nodes name each other by index, so
/// the tree owns them all and no `Rc` cycle keeps a dropped tree alive.
struct Arena {
    nodes: Vec<NodeData>,
    /// Every laid-out child list, one slot per green child: the child's node
    /// index, or [`NONE`] for a token.
    slots: Vec<u32>,
}

/// One red node: what a red node knows of its place in the tree.
struct NodeData {
    /// The green node this red node views. The single source of truth for kind,
    /// length, and children.
    green: Rc<GreenNode>,
    /// This node's absolute start offset in the source (the root's is zero).
    offset: TextSize,
    /// The parent's index, [`NONE`] for the root.
    parent: u32,
    /// This node's index among its parent's green children (`0` for the root).
    index_in_parent: u32,
    /// Where this node's child slots start in [`Arena::slots`], [`NONE`] until
    /// first navigated.
    children: u32,
}

/// A node in the red tree: a positioned, navigable handle onto a [`GreenNode`].
///
/// Cheap to clone (two `Rc` bumps). Cloning yields another handle to the *same*
/// tree position, not a copy of the subtree.
#[derive(Clone)]
pub struct SyntaxNode {
    tree: Rc<RefCell<Arena>>,
    id: u32,
    green: Rc<GreenNode>,
    offset: TextSize,
}

/// A leaf in the red tree: a positioned handle onto a [`GreenToken`].
///
/// A token has no children, so it is modeled as its parent node plus the index of
/// the green token in that parent's child list, together with its absolute offset.
/// The green token itself is read back by indexing the parent's green children.
#[derive(Clone)]
pub struct SyntaxToken {
    parent: SyntaxNode,
    /// The token's index among its parent's green children.
    index_in_parent: usize,
    /// The token's absolute start offset in the source.
    offset: TextSize,
}

/// A node or a token: the element type for mixed child/sibling iteration, so a
/// caller can walk every child in source order (trivia and tokens included) and
/// not just the interior nodes.
#[derive(Clone)]
pub enum SyntaxElement {
    /// An interior node.
    Node(SyntaxNode),
    /// A leaf token.
    Token(SyntaxToken),
}

fn index32(index: usize) -> u32 {
    u32::try_from(index).expect("a syntax tree holds fewer than 2^32 nodes")
}

impl SyntaxNode {
    /// Builds the root red node for a green tree. Its offset is zero, it has no
    /// parent, and its index is zero.
    pub fn new_root(green: Rc<GreenNode>) -> SyntaxNode {
        let root = NodeData {
            green: Rc::clone(&green),
            offset: TextSize::ZERO,
            parent: NONE,
            index_in_parent: 0,
            children: NONE,
        };
        SyntaxNode {
            tree: Rc::new(RefCell::new(Arena {
                nodes: vec![root],
                slots: Vec::new(),
            })),
            id: 0,
            green,
            offset: TextSize::ZERO,
        }
    }

    /// The handle of node `id` of this node's tree.
    fn at(&self, arena: &Arena, id: u32) -> SyntaxNode {
        let node = &arena.nodes[id as usize];
        SyntaxNode {
            tree: Rc::clone(&self.tree),
            id,
            green: Rc::clone(&node.green),
            offset: node.offset,
        }
    }

    /// The node's syntax kind.
    #[inline]
    pub fn kind(&self) -> SyntaxKind {
        self.green.kind()
    }

    /// The green node this red node views.
    #[inline]
    pub fn green(&self) -> &Rc<GreenNode> {
        &self.green
    }

    /// The node's absolute byte range in the source.
    #[inline]
    pub fn text_range(&self) -> TextRange {
        TextRange::new(self.offset, self.offset + self.green.text_len())
    }

    /// The node's index among its parent's children (`0` for the root).
    #[inline]
    pub fn index_in_parent(&self) -> usize {
        self.tree.borrow().nodes[self.id as usize].index_in_parent as usize
    }

    /// This node's parent, or `None` if it is the root.
    pub fn parent(&self) -> Option<SyntaxNode> {
        let arena = self.tree.borrow();
        let parent = arena.nodes[self.id as usize].parent;
        (parent != NONE).then(|| self.at(&arena, parent))
    }

    /// Reconstructs the node's source text (equals the original slice for this
    /// span; for the root, the whole source byte-for-byte).
    pub fn text(&self) -> String {
        self.green.text()
    }

    /// Runs `f` over the child slots, building the child nodes first: one walk
    /// of the green children accumulates each child's absolute offset.
    fn with_children<R>(&self, f: impl FnOnce(&Arena, &[u32]) -> R) -> R {
        let id = self.id as usize;
        if self.tree.borrow().nodes[id].children == NONE {
            let mut guard = self.tree.borrow_mut();
            let arena = &mut *guard;
            let start = index32(arena.slots.len());
            let mut offset = self.offset;
            for (index, child) in self.green.children().iter().enumerate() {
                let slot = match child {
                    GreenChild::Node(green) => {
                        let child = index32(arena.nodes.len());
                        arena.nodes.push(NodeData {
                            green: Rc::clone(green),
                            offset,
                            parent: self.id,
                            index_in_parent: index32(index),
                            children: NONE,
                        });
                        child
                    }
                    GreenChild::Token(_) => NONE,
                };
                arena.slots.push(slot);
                offset = offset + child.text_len();
            }
            arena.nodes[id].children = start;
        }
        let arena = self.tree.borrow();
        let start = arena.nodes[id].children as usize;
        f(
            &arena,
            &arena.slots[start..start + self.green.children().len()],
        )
    }

    /// The first child node among `slots`, in the order `pick` walks them.
    fn find_child(&self, pick: impl FnOnce(&[u32]) -> Option<&u32>) -> Option<SyntaxNode> {
        self.with_children(|arena, slots| pick(slots).map(|&id| self.at(arena, id)))
    }

    /// This node's interior child *nodes* in source order (tokens skipped). Use
    /// [`SyntaxNode::children_with_tokens`] to include tokens.
    pub fn children(&self) -> Vec<SyntaxNode> {
        self.with_children(|arena, slots| {
            slots
                .iter()
                .filter(|&&id| id != NONE)
                .map(|&id| self.at(arena, id))
                .collect()
        })
    }

    /// This node's children as [`SyntaxElement`]s in source order — nodes *and*
    /// tokens, so the walk is lossless.
    pub fn children_with_tokens(&self) -> Vec<SyntaxElement> {
        self.with_children(|arena, slots| {
            let mut offset = self.offset;
            let mut out = Vec::with_capacity(slots.len());
            for (index, (&id, green_child)) in slots.iter().zip(self.green.children()).enumerate() {
                out.push(if id == NONE {
                    SyntaxElement::Token(SyntaxToken {
                        parent: self.clone(),
                        index_in_parent: index,
                        offset,
                    })
                } else {
                    SyntaxElement::Node(self.at(arena, id))
                });
                offset = offset + green_child.text_len();
            }
            out
        })
    }

    /// The first interior child node, if any.
    pub fn first_child(&self) -> Option<SyntaxNode> {
        self.find_child(|slots| slots.iter().find(|&&id| id != NONE))
    }

    /// The last interior child node, if any.
    pub fn last_child(&self) -> Option<SyntaxNode> {
        self.find_child(|slots| slots.iter().rfind(|&&id| id != NONE))
    }

    /// The next sibling node after this one (skipping tokens), if any.
    pub fn next_sibling(&self) -> Option<SyntaxNode> {
        let index = self.index_in_parent();
        self.parent()?
            .find_child(|slots| slots[index + 1..].iter().find(|&&id| id != NONE))
    }

    /// The previous sibling node before this one (skipping tokens), if any.
    pub fn prev_sibling(&self) -> Option<SyntaxNode> {
        let index = self.index_in_parent();
        self.parent()?
            .find_child(|slots| slots[..index].iter().rfind(|&&id| id != NONE))
    }

    /// This node and its ancestors, innermost first, ending at the root.
    pub fn ancestors(&self) -> Ancestors {
        Ancestors {
            next: Some(self.clone()),
        }
    }

    /// Every descendant node in pre-order (this node first), tokens excluded.
    pub fn descendants(&self) -> Vec<SyntaxNode> {
        let mut out = Vec::new();
        self.collect_descendants(&mut out);
        out
    }

    fn collect_descendants(&self, out: &mut Vec<SyntaxNode>) {
        out.push(self.clone());
        for child in self.children() {
            child.collect_descendants(out);
        }
    }

    /// Every descendant element (nodes and tokens) in pre-order — the lossless
    /// walk. The node itself is included as the first element.
    pub fn descendants_with_tokens(&self) -> Vec<SyntaxElement> {
        let mut out = Vec::new();
        out.push(SyntaxElement::Node(self.clone()));
        self.collect_elements(&mut out);
        out
    }

    fn collect_elements(&self, out: &mut Vec<SyntaxElement>) {
        for element in self.children_with_tokens() {
            match element {
                SyntaxElement::Node(node) => {
                    out.push(SyntaxElement::Node(node.clone()));
                    node.collect_elements(out);
                }
                token @ SyntaxElement::Token(_) => out.push(token),
            }
        }
    }

    /// Whether two handles denote the same tree position: the same green node
    /// pointer at the same absolute offset. Stronger than green-value equality,
    /// which an identical repeated subtree would also satisfy.
    #[inline]
    pub fn ptr_eq(&self, other: &SyntaxNode) -> bool {
        self.offset == other.offset && Rc::ptr_eq(&self.green, &other.green)
    }
}

/// An iterator over a node and its ancestors, innermost first (see
/// [`SyntaxNode::ancestors`]).
pub struct Ancestors {
    next: Option<SyntaxNode>,
}

impl Iterator for Ancestors {
    type Item = SyntaxNode;

    fn next(&mut self) -> Option<SyntaxNode> {
        let current = self.next.take()?;
        self.next = current.parent();
        Some(current)
    }
}

impl PartialEq for SyntaxNode {
    #[inline]
    fn eq(&self, other: &SyntaxNode) -> bool {
        self.ptr_eq(other)
    }
}

impl Eq for SyntaxNode {}

impl fmt::Debug for SyntaxNode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}@{:?}", self.kind(), self.text_range())
    }
}

impl SyntaxToken {
    /// The green token this red token views, read back from the parent's children.
    fn green(&self) -> &GreenToken {
        match &self.parent.green.children()[self.index_in_parent] {
            GreenChild::Token(t) => t,
            GreenChild::Node(_) => {
                unreachable!("SyntaxToken index must point at a green token")
            }
        }
    }

    /// The token's syntax kind.
    #[inline]
    pub fn kind(&self) -> SyntaxKind {
        self.green().kind()
    }

    /// The token's source spelling.
    pub fn text(&self) -> String {
        self.green().text().to_string()
    }

    /// The token's absolute byte range in the source.
    #[inline]
    pub fn text_range(&self) -> TextRange {
        TextRange::new(self.offset, self.offset + self.green().text_len())
    }

    /// The token's index among its parent's children.
    #[inline]
    pub fn index_in_parent(&self) -> usize {
        self.index_in_parent
    }

    /// The node this token is a child of.
    #[inline]
    pub fn parent(&self) -> SyntaxNode {
        self.parent.clone()
    }
}

impl fmt::Debug for SyntaxToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{:?}@{:?} {:?}",
            self.kind(),
            self.text_range(),
            self.text()
        )
    }
}

impl SyntaxElement {
    /// The element's syntax kind (node or token).
    #[inline]
    pub fn kind(&self) -> SyntaxKind {
        match self {
            SyntaxElement::Node(n) => n.kind(),
            SyntaxElement::Token(t) => t.kind(),
        }
    }

    /// The element's absolute byte range.
    #[inline]
    pub fn text_range(&self) -> TextRange {
        match self {
            SyntaxElement::Node(n) => n.text_range(),
            SyntaxElement::Token(t) => t.text_range(),
        }
    }

    /// The node, if this element is one.
    pub fn as_node(&self) -> Option<&SyntaxNode> {
        match self {
            SyntaxElement::Node(n) => Some(n),
            SyntaxElement::Token(_) => None,
        }
    }

    /// The token, if this element is one.
    pub fn as_token(&self) -> Option<&SyntaxToken> {
        match self {
            SyntaxElement::Token(t) => Some(t),
            SyntaxElement::Node(_) => None,
        }
    }
}

impl fmt::Debug for SyntaxElement {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SyntaxElement::Node(n) => write!(f, "{n:?}"),
            SyntaxElement::Token(t) => write!(f, "{t:?}"),
        }
    }
}
