//! The [`TagField`] control — tokens typed into one field, each shown as a
//! removable chip before the caret.
//!
//! Typing a separator (a comma by default) or pressing Enter turns what is
//! typed into a tag; pasting `a, b, c` adds three. Backspace in an empty
//! field takes the last tag back, and each chip's cross (or Delete on a
//! focused chip) removes it. Blank and repeated tags are dropped, and
//! [`TagField::max`] caps how many it holds. Each change fires `on_change`
//! with the tags. The parts are [`viso_ui::tag_field`]'s, which the view's
//! `TagField` node builds too.
//!
//! ```
//! use viso_widgets::tag_field;
//! use viso_ui::{SemanticProjector, BuildCx, BindingTable, Component, NodeStore, StateStore, TextEdits, VirtualLists};
//!
//! let tags = tag_field("Labels").tags(["rust", "ui"]).on_change(|_ev, tags| {
//!     let _ = tags;
//! });
//!
//! let mut store = NodeStore::new();
//! let mut states = StateStore::new();
//! let mut bindings = BindingTable::new();
//! let mut lists = VirtualLists::new();
//! let mut text_edits = TextEdits::new();
//! let mut projectors = SemanticProjector::new();
//! let mut cx = BuildCx::with_reactive(&mut store, &mut states, &mut bindings, &mut lists, &mut text_edits, &mut projectors);
//! tags.build(&mut cx);
//! ```

use std::cell::RefCell;
use std::rc::Rc;

use viso_ui::tag_field::{TagFieldParts, TagFieldSpec, TagsChange};
use viso_ui::{BuildCx, Component, EventCx, Sizing};

/// Tokens typed into one field. See the [module docs](self).
pub struct TagField {
    spec: TagFieldSpec,
    on_change: Option<TagsChange>,
}

/// A tag field named `label` for assistive technology, holding no tags.
pub fn tag_field(label: impl Into<String>) -> TagField {
    TagField {
        spec: TagFieldSpec {
            label: label.into(),
            ..TagFieldSpec::default()
        },
        on_change: None,
    }
}

impl TagField {
    /// Start with `tags`.
    pub fn tags<S: Into<String>>(mut self, tags: impl IntoIterator<Item = S>) -> Self {
        self.spec.tags = tags.into_iter().map(Into::into).collect();
        self
    }

    /// Split typed text into tags at `separator` (defaults to a comma).
    pub fn separator(mut self, separator: char) -> Self {
        self.spec.separator = separator;
        self
    }

    /// Hold at most `max` tags.
    pub fn max(mut self, max: usize) -> Self {
        self.spec.max = Some(max);
        self
    }

    /// Show `placeholder` while nothing is typed.
    pub fn placeholder(mut self, placeholder: impl Into<String>) -> Self {
        self.spec.placeholder = placeholder.into();
        self
    }

    /// Size the field within its parent (default: the parent's width, as
    /// tall as its lines of chips).
    pub fn size(mut self, size: Sizing) -> Self {
        self.spec.size = size;
        self
    }

    /// Call `handler` with the tags each time they change.
    pub fn on_change(mut self, handler: impl FnMut(&mut EventCx<'_>, &[String]) + 'static) -> Self {
        self.on_change = Some(Rc::new(RefCell::new(handler)));
        self
    }
}

impl Component for TagField {
    fn build(&self, cx: &mut BuildCx<'_>) {
        TagFieldParts::build(cx, &self.spec, self.on_change.clone());
    }
}
