//! The [`Breadcrumb`] control — the path to where the user is, each step
//! before the last a link back to it.
//!
//! The steps lie in a row between separators; the last is the current place,
//! plain text announced as such. A press, Enter or Space on an earlier step
//! fires `on_select` with its index. A path longer than
//! [`Breadcrumb::max_shown`] keeps its first step and its last few, the middle
//! folded into an ellipsis button that unfolds it. The row is a navigation
//! landmark named "Breadcrumb". The `Breadcrumb` widget and the view's
//! `Breadcrumb` node both build it ([`BreadcrumbParts`]).
//!
//! ```
//! use viso_ui::breadcrumb::breadcrumb;
//! use viso_ui::{SemanticProjector, BuildCx, BindingTable, Component, NodeStore, StateStore, TextEdits, VirtualLists};
//!
//! let path = breadcrumb(["Home", "Library", "Data"]).on_select(|_ev, at| {
//!     let _ = at;
//! });
//!
//! let mut store = NodeStore::new();
//! let mut states = StateStore::new();
//! let mut bindings = BindingTable::new();
//! let mut lists = VirtualLists::new();
//! let mut text_edits = TextEdits::new();
//! let mut projectors = SemanticProjector::new();
//! let mut cx = BuildCx::with_reactive(&mut store, &mut states, &mut bindings, &mut lists, &mut text_edits, &mut projectors);
//! path.build(&mut cx);
//! ```

use std::cell::RefCell;
use std::rc::Rc;

use crate::press::{FlatLook, action, caption_leaf, flat_button, line, stack, weighted};
use crate::{
    Align, Axis, BuildCx, ColorToken, Component, EventCx, FontWeight, NodeId, Rgba, Role,
    Semantics, StateValue,
};

type OnSelect = Rc<RefCell<Option<Box<dyn FnMut(&mut EventCx<'_>, usize)>>>>;

/// The look of a [`Breadcrumb`].
#[derive(Debug, Clone, PartialEq)]
pub struct BreadcrumbStyle {
    /// The links' color.
    pub link: Rgba,
    /// The current step's color.
    pub current: Rgba,
    /// The separators' color.
    pub separator_ink: Rgba,
    /// What lies between steps.
    pub separator: String,
    /// The text size.
    pub font_size: f32,
}

impl Default for BreadcrumbStyle {
    fn default() -> Self {
        BreadcrumbStyle {
            link: ColorToken::Primary.rgba(),
            current: ColorToken::Foreground.rgba(),
            separator_ink: ColorToken::Foreground.alpha(0.45),
            separator: "/".into(),
            font_size: 14.0,
        }
    }
}

/// The path to the current place. See the [module docs](self).
pub struct Breadcrumb {
    steps: Vec<String>,
    max_shown: Option<usize>,
    style: BreadcrumbStyle,
    on_select: OnSelect,
}

/// A breadcrumb of `steps`, the last the current place.
pub fn breadcrumb<S: Into<String>>(steps: impl IntoIterator<Item = S>) -> Breadcrumb {
    Breadcrumb {
        steps: steps.into_iter().map(Into::into).collect(),
        max_shown: None,
        style: BreadcrumbStyle::default(),
        on_select: Rc::new(RefCell::new(None)),
    }
}

/// Which steps show folded: the range of hidden middle steps, if any, when
/// `len` steps show at most `max` (at least three: the first, the ellipsis
/// and the last).
pub fn folded(len: usize, max: Option<usize>) -> Option<std::ops::Range<usize>> {
    let max = max?.max(3);
    if len <= max {
        return None;
    }
    // The first step, the ellipsis, and the last `max - 2` steps.
    let tail = max - 2;
    Some(1..len - tail)
}

impl Breadcrumb {
    /// Fold the middle once more than `max` steps would show (at least three).
    pub fn max_shown(mut self, max: usize) -> Self {
        self.max_shown = Some(max);
        self
    }

    /// Call `handler` with the index of an earlier step when it is chosen.
    pub fn on_select(self, handler: impl FnMut(&mut EventCx<'_>, usize) + 'static) -> Self {
        *self.on_select.borrow_mut() = Some(Box::new(handler));
        self
    }

    /// Replace the whole [`BreadcrumbStyle`].
    pub fn style(mut self, style: BreadcrumbStyle) -> Self {
        self.style = style;
        self
    }
}

impl Component for Breadcrumb {
    fn build(&self, cx: &mut BuildCx<'_>) {
        self.build_parts(cx);
    }
}

impl Breadcrumb {
    /// Builds the breadcrumb, returning its row.
    pub fn build_parts(&self, cx: &mut BuildCx<'_>) -> NodeId {
        let style = &self.style;
        let fold = folded(self.steps.len(), self.max_shown);
        let unfolded = cx.state(StateValue::Bool(fold.is_none()));
        let mut hidden: Vec<NodeId> = Vec::new();
        let mut ellipsis = None;
        let last = self.steps.len().saturating_sub(1);
        let mut link = FlatLook::quiet(style.link);
        link.font_size = style.font_size;
        let root = cx.flex(stack(Axis::Row, 4.0, Align::Center), |cx| {
            for (i, step) in self.steps.iter().enumerate() {
                let folded_here = fold.as_ref().is_some_and(|r| r.contains(&i));
                if fold.as_ref().is_some_and(|r| r.start == i) {
                    let flat = flat_button(
                        cx,
                        "…",
                        link,
                        Role::Button,
                        action(move |ev| {
                            ev.set(unfolded, StateValue::Bool(true));
                        }),
                    );
                    cx.semantics(
                        flat.node,
                        Semantics::role(Role::Button).with_label("Show the whole path"),
                    );
                    let sep = caption_leaf(
                        cx,
                        line(&style.separator, style.font_size, style.separator_ink),
                    );
                    ellipsis = Some([flat.node.id(), sep.id()]);
                }
                let node = if i == last {
                    let n = caption_leaf(
                        cx,
                        weighted(step, style.font_size, style.current, FontWeight(600)),
                    );
                    cx.semantics(
                        n,
                        Semantics::role(Role::Label)
                            .with_label(step.as_str())
                            .with_value("current page"),
                    );
                    n
                } else {
                    let report = Rc::clone(&self.on_select);
                    let flat = flat_button(
                        cx,
                        step,
                        link,
                        Role::Link,
                        action(move |ev| {
                            if let Some(f) = report.borrow_mut().as_mut() {
                                f(ev, i);
                            }
                        }),
                    );
                    flat.node
                };
                let sep = (i != last).then(|| {
                    caption_leaf(
                        cx,
                        line(&style.separator, style.font_size, style.separator_ink),
                    )
                });
                if folded_here {
                    cx.set_hidden(node, true);
                    hidden.push(node.id());
                    if let Some(sep) = sep {
                        cx.set_hidden(sep, true);
                        hidden.push(sep.id());
                    }
                }
            }
        });
        cx.semantics(
            root,
            Semantics::role(Role::Navigation).with_label("Breadcrumb"),
        );
        if let Some(ellipsis) = ellipsis {
            cx.structure(|s| {
                s.store
                    .add_structure_hook(root.id(), [unfolded], move |s, _| {
                        let open = matches!(s.states.get(unfolded), Some(StateValue::Bool(true)));
                        for &id in &hidden {
                            s.store.set_hidden(id, !open);
                        }
                        for &id in &ellipsis {
                            s.store.set_hidden(id, open);
                        }
                        if open && let Some(&first) = hidden.first() {
                            s.store.set_focused(Some(first));
                        }
                    });
            });
        }
        root.id()
    }
}

#[cfg(test)]
mod tests {
    use super::folded;

    #[test]
    fn a_long_path_keeps_its_first_and_last_steps() {
        assert_eq!(folded(3, Some(4)), None);
        assert_eq!(folded(6, Some(4)), Some(1..4));
        assert_eq!(folded(6, Some(1)), Some(1..5), "three at the least");
        assert_eq!(folded(10, None), None);
    }
}
