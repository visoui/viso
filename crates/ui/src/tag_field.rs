//! A tag field's parts — tags typed into one field, each shown as a
//! removable chip before the caret — shared by the `TagField` widget and
//! the view's `TagField` node.
//!
//! Typing the separator (a comma by default) or pressing Enter turns what is
//! typed into a tag; pasting `a, b, c` adds three. Backspace in an empty
//! field takes the last tag back, and a release on a chip's cross, or Delete
//! or Backspace on a focused chip, removes it. Blank and repeated tags are
//! dropped, and [`TagFieldSpec::max`] caps how many it holds. A press on the
//! field's box away from the chips focuses the field.
//!
//! Semantics: the whole is a `group` named by [`TagFieldSpec::label`], its
//! field a `textfield` of the same name, each chip a `button` named by its
//! tag.
//!
//! Invalidation: a change of the tags frees the chips and builds them again
//! before the field, which is kept, so its caret and an input method's
//! composition survive; typing reshapes the field alone.

use std::cell::RefCell;
use std::rc::Rc;

use viso_runtime::Key;

use crate::field_input::{FieldEvent, field_input};
use crate::part_writes::PartWrites;
use crate::{
    Align, Axis, Border, BoxStyle, BuildCx, CheckMark, CheckShape, ColorToken, DirtyClass,
    DispatchPhase, EventCx, FieldLook, FieldSeed, FlowStyle, FontSize, Inset, Justify, LeafStyle,
    Length, NodeId, PointerButtons, PointerPhase, Role, Semantics, Sizing, StateId, StateValue,
    StructureCx, TextRequest, TextStyle,
};

/// What runs with the tags each time the user changes them.
pub type TagsChange = Rc<RefCell<dyn FnMut(&mut EventCx<'_>, &[String])>>;

/// The room the field takes after the chips.
const FIELD_WIDTH: f32 = 120.0;

/// What a tag field is built from.
#[derive(Debug, Clone, PartialEq)]
pub struct TagFieldSpec {
    /// The tags it starts with.
    pub tags: Vec<String>,
    /// Its name for assistive technology.
    pub label: String,
    /// What the field shows while nothing is typed.
    pub placeholder: String,
    /// The character typed text splits into tags at.
    pub separator: char,
    /// The most tags it holds.
    pub max: Option<usize>,
    /// Its size within its parent.
    pub size: Sizing,
}

impl Default for TagFieldSpec {
    fn default() -> Self {
        TagFieldSpec {
            tags: Vec::new(),
            label: String::new(),
            placeholder: String::new(),
            separator: ',',
            max: None,
            size: Sizing {
                width: Length::fill(),
                height: Length::Fit,
            },
        }
    }
}

/// The tags `typed` adds to `tags` when split at `separator`, the blank and
/// the repeated left out, within `max`; whether it added any, and the text
/// left after the last separator, still being typed (none when `whole`).
pub fn take_tags(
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

/// What of `tags` a field holds: the trimmed, the blank and the repeated
/// left out, within `max`.
fn held(tags: &[String], max: Option<usize>) -> Vec<String> {
    let mut out: Vec<String> = Vec::with_capacity(tags.len());
    for tag in tags {
        let tag = tag.trim();
        if tag.is_empty() || out.iter().any(|t| t == tag) {
            continue;
        }
        if max.is_some_and(|m| out.len() >= m) {
            break;
        }
        out.push(tag.to_owned());
    }
    out
}

/// The field's text at the body size, on one line.
fn line(text: &str) -> TextRequest {
    TextRequest {
        text: text.to_owned(),
        font_size: FontSize::Fixed(14.0),
        color: ColorToken::Foreground.rgba(),
        soft_wrap: false,
        locale: None,
        style: TextStyle::default(),
        spans: Vec::new(),
    }
}

/// A tag field, shared by its handlers.
struct TagState {
    root: NodeId,
    field: NodeId,
    tags: RefCell<Vec<String>>,
    /// The chips shown, a tag each, and the tags they show.
    chips: RefCell<Vec<(NodeId, String)>>,
    /// What the field holds.
    typed: RefCell<String>,
    /// The text the field was given, whose change it does not take as
    /// typing.
    echo: RefCell<Option<String>>,
    /// The cell whose change builds the chips again.
    revision: StateId,
    separator: char,
    max: Option<usize>,
    look: FieldLook,
    on_change: Option<TagsChange>,
}

impl TagState {
    /// Build the chips again from the tags.
    fn rebuild(&self, w: &mut dyn PartWrites) {
        let rev = match w.get(self.revision) {
            Some(StateValue::Int(n)) => n,
            _ => 0,
        };
        w.set(self.revision, StateValue::Int(rev.wrapping_add(1)));
    }

    fn tell(&self, ev: &mut EventCx<'_>) {
        if let Some(change) = &self.on_change {
            let tags = self.tags.borrow().clone();
            (change.borrow_mut())(ev, &tags);
        }
    }

    /// Put `text` in the field.
    fn put(&self, w: &mut dyn PartWrites, text: &str) {
        *self.typed.borrow_mut() = text.to_owned();
        *self.echo.borrow_mut() = Some(text.to_owned());
        let seed = FieldSeed {
            request: line(text),
            valued: true,
            look: self.look.clone(),
        };
        w.replace_text(self.field, seed);
    }

    /// Take what is typed as tags, `whole` taking the text after the last
    /// separator too; clear the field of what it took.
    fn commit(&self, ev: &mut EventCx<'_>, whole: bool) {
        let typed = self.typed.borrow().clone();
        let (changed, rest) = take_tags(
            &mut self.tags.borrow_mut(),
            &typed,
            self.separator,
            self.max,
            whole,
        );
        if rest != typed {
            self.put(ev, &rest);
        }
        if changed {
            self.rebuild(ev);
            self.tell(ev);
        }
    }

    /// Remove the tag chip `chip` shows, the focus back in the field.
    fn remove_chip(&self, ev: &mut EventCx<'_>, chip: NodeId) {
        let at = self.chips.borrow().iter().position(|&(c, _)| c == chip);
        if let Some(at) = at {
            self.remove(ev, at);
        }
    }

    /// Remove tag `at`, the focus back in the field.
    fn remove(&self, ev: &mut EventCx<'_>, at: usize) {
        let removed = {
            let mut tags = self.tags.borrow_mut();
            (at < tags.len()).then(|| tags.remove(at))
        };
        if removed.is_some() {
            self.rebuild(ev);
            self.tell(ev);
            ev.request_focus(self.field);
        }
    }

    fn key(&self, ev: &mut EventCx<'_>) {
        if let Some(text) = ev.text_change() {
            let echoed = self.echo.take().as_deref() == Some(text);
            if echoed {
                return;
            }
            let text = text.to_owned();
            let split = text.contains(self.separator);
            *self.typed.borrow_mut() = text;
            if split {
                self.commit(ev, false);
            }
            return;
        }
        if ev.phase() == DispatchPhase::Target
            && let Some(k) = ev.key().copied()
            && k.pressed
            && k.key == Key::Backspace
            && self.typed.borrow().is_empty()
        {
            let last = self.tags.borrow().len();
            if last > 0 {
                ev.stop_propagation();
                self.remove(ev, last - 1);
            }
            return;
        }
        if let Some(FieldEvent::Submitted) = field_input(ev, false) {
            self.commit(ev, true);
        }
    }

    /// Show a chip a tag before the field: the chips of the tags before and
    /// after a change stay, those between are freed and built anew.
    fn show(this: &Rc<TagState>, s: &mut StructureCx<'_>) {
        let tags = this.tags.borrow();
        let mut chips = this.chips.borrow_mut();
        let same = |c: &(NodeId, String), t: &String| c.1 == *t;
        let mut prefix = 0;
        while prefix < chips.len().min(tags.len()) && same(&chips[prefix], &tags[prefix]) {
            prefix += 1;
        }
        let mut suffix = 0;
        while suffix < (chips.len() - prefix).min(tags.len() - prefix)
            && same(
                &chips[chips.len() - 1 - suffix],
                &tags[tags.len() - 1 - suffix],
            )
        {
            suffix += 1;
        }
        let (gone, fresh) = (prefix..chips.len() - suffix, prefix..tags.len() - suffix);
        if gone.is_empty() && fresh.is_empty() {
            return;
        }
        let mut scratch = Vec::new();
        for &(c, _) in &chips[gone.clone()] {
            s.store.free_tree(c, s.effects, &mut scratch);
        }
        let before = chips.get(gone.end).map_or(this.field, |&(c, _)| c);
        let mut built = Vec::with_capacity(fresh.len());
        for tag in &tags[fresh] {
            let node = {
                let mut b = BuildCx::with_parent(s.store, s.states, s.bindings, this.root);
                chip(&mut b, this, tag)
            };
            s.store.arena_detach(node);
            s.store.arena_insert_before(this.root, node, Some(before));
            built.push((node, tag.clone()));
        }
        chips.splice(gone, built);
        s.store.mark_dirty(
            this.root,
            DirtyClass::MEASURE | DirtyClass::LAYOUT | DirtyClass::PAINT | DirtyClass::SEMANTICS,
        );
    }
}

/// A tag's chip: its tag on a body with a cross that removes it.
fn chip(cx: &mut BuildCx<'_>, state: &Rc<TagState>, tag: &str) -> NodeId {
    let node = cx.leaf(LeafStyle {
        size: Sizing {
            width: Length::Fit,
            height: Length::Fit,
        },
        style: BoxStyle::NONE,
    });
    cx.text_request(node, line(tag));
    cx.check_mark(
        node,
        CheckMark {
            shape: CheckShape::Chip { removable: true },
            checked: false,
        },
    );
    cx.semantics(node, Semantics::role(Role::Button).with_label(tag));
    cx.focusable(node, true);
    let id = node.id();
    let s = Rc::clone(state);
    cx.on_pointer(node, move |ev| {
        let Some(&p) = ev.pointer() else { return };
        if p.phase == PointerPhase::Up
            && p.buttons.contains(PointerButtons::PRIMARY)
            && ev.removes_at(p.x, p.y)
        {
            ev.stop_propagation();
            s.remove_chip(ev, id);
        }
    });
    let s = Rc::clone(state);
    cx.on_key(node, move |ev| {
        if let Some(k) = ev.key()
            && k.pressed
            && !k.repeat
            && matches!(k.key, Key::Delete | Key::Backspace)
        {
            ev.stop_propagation();
            s.remove_chip(ev, id);
        }
    });
    node.id()
}

/// A built tag field: what its handlers and the handles onto it share.
#[derive(Clone)]
pub struct TagFieldParts(Rc<TagState>);

impl TagFieldParts {
    /// Builds a tag field from `spec` into `cx`. A user's change of the tags
    /// tells `on_change`.
    pub fn build(
        cx: &mut BuildCx<'_>,
        spec: &TagFieldSpec,
        on_change: Option<TagsChange>,
    ) -> TagFieldParts {
        let revision = cx.state(StateValue::Int(0));
        let look = FieldLook {
            placeholder: spec.placeholder.clone(),
            ..FieldLook::default()
        };
        let mut field = None;
        let root = cx.flow(
            FlowStyle {
                axis: Axis::Row,
                gap: 6.0,
                line_gap: 6.0,
                padding: Inset::all(6.0),
                align: Align::Center,
                justify: Justify::Start,
                size: spec.size,
                style: BoxStyle {
                    border: Border {
                        width: 1.0,
                        color: ColorToken::Outline.rgba(),
                    },
                    ..BoxStyle::solid(ColorToken::Background.rgba()).with_radius(8.0)
                },
            },
            |cx| {
                field = Some(cx.text_input(
                    LeafStyle {
                        size: Sizing {
                            width: Length::Fixed(FIELD_WIDTH),
                            height: Length::Fit,
                        },
                        style: BoxStyle::NONE,
                    },
                    line(""),
                    look.clone(),
                ));
            },
        );
        let field = field.expect("built");
        cx.focusable(field, true);
        cx.semantics(
            field,
            Semantics::role(Role::TextField).with_label(spec.label.as_str()),
        );
        cx.semantics(
            root,
            Semantics::role(Role::Group).with_label(spec.label.as_str()),
        );
        let tags = held(&spec.tags, spec.max);
        let state = Rc::new(TagState {
            root: root.id(),
            field: field.id(),
            tags: RefCell::new(tags),
            chips: RefCell::new(Vec::new()),
            typed: RefCell::new(String::new()),
            echo: RefCell::new(None),
            revision,
            separator: spec.separator,
            max: spec.max,
            look,
            on_change,
        });
        cx.on_pointer(field, |ev| {
            field_input(ev, false);
        });
        let s = Rc::clone(&state);
        cx.on_key(field, move |ev| s.key(ev));
        let id = field.id();
        cx.on_pointer(root, move |ev| {
            if ev.phase() == DispatchPhase::Target
                && ev.pointer().is_some_and(|p| {
                    p.phase == PointerPhase::Down && p.buttons.contains(PointerButtons::PRIMARY)
                })
            {
                ev.request_focus(id);
            }
        });
        let s = Rc::clone(&state);
        cx.structure(|st| {
            TagState::show(&s, st);
            let hooked = Rc::clone(&s);
            st.store
                .add_structure_hook(s.root, [revision], move |st, _| TagState::show(&hooked, st));
        });
        TagFieldParts(state)
    }

    /// The node holding the chips and the field.
    pub fn root(&self) -> NodeId {
        self.0.root
    }

    /// The tags it holds.
    pub fn tags(&self) -> Vec<String> {
        self.0.tags.borrow().clone()
    }

    /// Hold `tags` instead, without telling `on_change`.
    pub fn set_tags(&self, w: &mut dyn PartWrites, tags: &[String]) {
        let tags = held(tags, self.0.max);
        if *self.0.tags.borrow() == tags {
            return;
        }
        *self.0.tags.borrow_mut() = tags;
        self.0.rebuild(w);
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
