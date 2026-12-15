//! The [`TagField`] control — tokens typed into one field, each shown as a
//! removable chip before the caret.
//!
//! Typing a separator (a comma by default) or pressing Enter turns what is
//! typed into a tag; pasting `a, b, c` adds three. Backspace in an empty
//! field takes the last tag back, and each chip's cross (or Delete on a
//! focused chip) removes it. Blank and repeated tags are dropped, and
//! [`TagField::max`] caps how many it holds. Each change fires `on_change`
//! with the tags; the chips are rebuilt under the field's row through a
//! structure hook on a revision cell, the field itself kept, so the caret and
//! the IME composition survive.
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

use viso_ui::{
    Align, Axis, BuildCx, ColorToken, Component, DispatchPhase, EditIntent, EventCx, FlowStyle,
    Inset, Justify, Key, Length, NodeId, Role, Semantics, Sizing, StateId, StateValue,
};

use super::chip::chip;
use super::pressable::{outlined, pressed_key, stack};
use super::text_input::text_input;

type OnChange = Rc<RefCell<Option<Box<dyn FnMut(&mut EventCx<'_>, &[String])>>>>;

/// Tokens typed into one field. See the [module docs](self).
pub struct TagField {
    label: String,
    tags: Vec<String>,
    separator: char,
    max: Option<usize>,
    placeholder: String,
    on_change: OnChange,
}

/// A tag field named `label` for assistive technology, holding no tags.
pub fn tag_field(label: impl Into<String>) -> TagField {
    TagField {
        label: label.into(),
        tags: Vec::new(),
        separator: ',',
        max: None,
        placeholder: String::new(),
        on_change: Rc::new(RefCell::new(None)),
    }
}

/// The tags `typed` adds to `tags` when split at `separator`, the blank and
/// the repeated left out, within `max`; the text left after the last
/// separator, still being typed.
pub(crate) fn take_tags(
    tags: &mut Vec<String>,
    typed: &str,
    separator: char,
    max: Option<usize>,
    whole: bool,
) -> (bool, String) {
    let mut pieces: Vec<&str> = typed.split(separator).collect();
    let rest = if whole {
        String::new()
    } else {
        pieces.pop().unwrap_or("").to_owned()
    };
    let mut changed = false;
    for piece in pieces {
        let tag = piece.trim();
        if tag.is_empty() || tags.iter().any(|t| t == tag) {
            continue;
        }
        if max.is_some_and(|m| tags.len() >= m) {
            break;
        }
        tags.push(tag.to_owned());
        changed = true;
    }
    (changed, rest)
}

impl TagField {
    /// Start with `tags`.
    pub fn tags<S: Into<String>>(mut self, tags: impl IntoIterator<Item = S>) -> Self {
        self.tags = tags.into_iter().map(Into::into).collect();
        self
    }

    /// Split typed text into tags at `separator` (defaults to a comma).
    pub fn separator(mut self, separator: char) -> Self {
        self.separator = separator;
        self
    }

    /// Hold at most `max` tags.
    pub fn max(mut self, max: usize) -> Self {
        self.max = Some(max);
        self
    }

    /// Show `placeholder` while nothing is typed.
    pub fn placeholder(mut self, placeholder: impl Into<String>) -> Self {
        self.placeholder = placeholder.into();
        self
    }

    /// Call `handler` with the tags each time they change.
    pub fn on_change(self, handler: impl FnMut(&mut EventCx<'_>, &[String]) + 'static) -> Self {
        *self.on_change.borrow_mut() = Some(Box::new(handler));
        self
    }
}

struct Tags {
    tags: RefCell<Vec<String>>,
    typed: RefCell<String>,
    revision: StateId,
    field: std::cell::Cell<Option<NodeId>>,
    separator: char,
    max: Option<usize>,
    on_change: OnChange,
}

impl Tags {
    fn changed(&self, ev: &mut EventCx<'_>) {
        let rev = match ev.get(self.revision) {
            Some(StateValue::Int(n)) => n,
            _ => 0,
        };
        ev.set(self.revision, StateValue::Int(rev.wrapping_add(1)));
        let tags = self.tags.borrow().clone();
        if let Some(f) = self.on_change.borrow_mut().as_mut() {
            f(ev, &tags);
        }
    }

    /// Takes what is typed as tags, `whole` taking the text after the last
    /// separator too; clears the field of what it took.
    fn commit(&self, ev: &mut EventCx<'_>, whole: bool) {
        let typed = self.typed.borrow().clone();
        let (changed, rest) = take_tags(
            &mut self.tags.borrow_mut(),
            &typed,
            self.separator,
            self.max,
            whole,
        );
        if rest != typed
            && let Some(field) = self.field.get()
        {
            ev.edit(field, EditIntent::SelectAll);
            ev.edit(field, EditIntent::Insert(rest.clone()));
            *self.typed.borrow_mut() = rest;
        }
        if changed {
            self.changed(ev);
        }
    }

    fn remove(&self, ev: &mut EventCx<'_>, at: usize) {
        let removed = {
            let mut tags = self.tags.borrow_mut();
            (at < tags.len()).then(|| tags.remove(at))
        };
        if removed.is_some() {
            self.changed(ev);
            if let Some(field) = self.field.get() {
                ev.request_focus(field);
            }
        }
    }
}

impl Component for TagField {
    fn build(&self, cx: &mut BuildCx<'_>) {
        let revision = cx.state(StateValue::Int(0));
        let parts = Rc::new(Tags {
            tags: RefCell::new(self.tags.clone()),
            typed: RefCell::new(String::new()),
            revision,
            field: std::cell::Cell::new(None),
            separator: self.separator,
            max: self.max,
            on_change: Rc::clone(&self.on_change),
        });
        let mut holder = None;
        let root = cx.flow(
            FlowStyle {
                axis: Axis::Row,
                gap: 6.0,
                line_gap: 6.0,
                padding: Inset::all(6.0),
                align: Align::Center,
                justify: Justify::Start,
                size: Sizing {
                    width: Length::fill(),
                    height: Length::Fit,
                },
                style: outlined(
                    ColorToken::Foreground.alpha(0.04),
                    8.0,
                    1.0,
                    ColorToken::Foreground.alpha(0.2),
                ),
            },
            |cx| {
                let p = Rc::clone(&parts);
                let s = Rc::clone(&parts);
                let input = text_input(self.label.as_str())
                    .placeholder(self.placeholder.as_str())
                    .size(Sizing {
                        width: Length::Fixed(120.0),
                        height: Length::Fit,
                    })
                    .on_change(move |ev, text| {
                        *p.typed.borrow_mut() = text.to_owned();
                        if text.contains(p.separator) {
                            p.commit(ev, false);
                        }
                    })
                    .on_submit(move |ev| s.commit(ev, true));
                holder = Some(cx.flex(stack(Axis::Row, 0.0, Align::Center), |cx| {
                    input.build(cx);
                }));
            },
        );
        let holder = holder.expect("built");
        let field = cx.focusable_within(holder).map(|h| h.id());
        parts.field.set(field);
        cx.semantics(
            root,
            Semantics::role(Role::Group).with_label(self.label.as_str()),
        );
        // Backspace in an empty field takes the last tag back.
        let p = Rc::clone(&parts);
        cx.on_key(holder, move |ev| {
            if ev.phase() != DispatchPhase::Capture {
                return;
            }
            if pressed_key(ev) == Some(Key::Backspace) && p.typed.borrow().is_empty() {
                let last = p.tags.borrow().len();
                if last > 0 {
                    ev.stop_propagation();
                    p.remove(ev, last - 1);
                }
            }
        });
        let (root, holder) = (root.id(), holder.id());
        cx.structure(|s| {
            let show = move |s: &mut viso_ui::StructureCx<'_>| {
                let mut scratch = Vec::new();
                let old: Vec<NodeId> = s
                    .store
                    .arena()
                    .children(root)
                    .filter(|&c| c != holder)
                    .collect();
                for c in old {
                    s.store.free_tree(c, s.effects, &mut scratch);
                }
                let tags = parts.tags.borrow().clone();
                for (i, tag) in tags.iter().enumerate() {
                    let p = Rc::clone(&parts);
                    let node = {
                        let mut b = BuildCx::with_parent(s.store, s.states, s.bindings, root);
                        b.owned(|b| {
                            chip(tag.as_str())
                                .on_remove(move |ev| p.remove(ev, i))
                                .build(b);
                        });
                        s.store.arena().children(root).last()
                    };
                    if let Some(node) = node {
                        s.store.arena_detach(node);
                        s.store.arena_insert_before(root, node, Some(holder));
                    }
                }
                s.store.mark_dirty(
                    root,
                    viso_ui::DirtyClass::MEASURE
                        | viso_ui::DirtyClass::LAYOUT
                        | viso_ui::DirtyClass::PAINT
                        | viso_ui::DirtyClass::SEMANTICS,
                );
            };
            show(s);
            s.store
                .add_structure_hook(root, [revision], move |s, _| show(s));
        });
    }
}

#[cfg(test)]
mod tests {
    use super::take_tags;

    #[test]
    fn typed_text_splits_into_new_tags_and_keeps_the_rest() {
        let mut tags = vec!["rust".to_owned()];
        let (changed, rest) = take_tags(&mut tags, "ui, rust,, web,gpu", ',', None, false);
        assert!(changed);
        assert_eq!(tags, ["rust", "ui", "web"]);
        assert_eq!(rest, "gpu");
        let (changed, rest) = take_tags(&mut tags, "gpu", ',', Some(4), true);
        assert!(changed);
        assert_eq!(rest, "");
        assert_eq!(tags.len(), 4);
        let (changed, _) = take_tags(&mut tags, "more,", ',', Some(4), false);
        assert!(!changed, "the cap holds");
    }
}
