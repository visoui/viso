//! The [`MultiSelect`] control — a field naming the chosen options, opening
//! a list of check boxes to choose any number of them.
//!
//! The field is a button whose caption lists what is chosen ("Red, Blue"),
//! or a count past [`MultiSelect::summary_after`], or the placeholder when
//! nothing is. A press, Enter or Space opens the list in a popup anchored to
//! it; each option there is a check box, and the list stays open while
//! choosing — a press outside or Escape closes it. Each change fires
//! `on_change` with the chosen indices, ascending; the caption follows
//! through a structure hook.
//!
//! ```
//! use viso_widgets::multi_select;
//! use viso_ui::{SemanticProjector, BuildCx, BindingTable, Component, NodeStore, StateStore, TextEdits, VirtualLists};
//!
//! let colors = multi_select("Colors", ["Red", "Green", "Blue"])
//!     .chosen([0, 2])
//!     .on_change(|_ev, chosen| {
//!         let _ = chosen;
//!     });
//!
//! let mut store = NodeStore::new();
//! let mut states = StateStore::new();
//! let mut bindings = BindingTable::new();
//! let mut lists = VirtualLists::new();
//! let mut text_edits = TextEdits::new();
//! let mut projectors = SemanticProjector::new();
//! let mut cx = BuildCx::with_reactive(&mut store, &mut states, &mut bindings, &mut lists, &mut text_edits, &mut projectors);
//! colors.build(&mut cx);
//! ```

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use viso_ui::{
    Align, Axis, BuildCx, ColorToken, Component, EventCx, NodeId, Role, Semantics, StateValue,
};

use super::checkbox::checkbox;
use super::popup::{PopupHandle, popup};
use super::pressable::{FlatLook, action, flat_button, line, outlined, stack};

type OnChange = Rc<RefCell<Option<Box<dyn FnMut(&mut EventCx<'_>, &[usize])>>>>;

/// Any number of options chosen from a list. See the [module docs](self).
pub struct MultiSelect {
    label: String,
    options: Rc<[String]>,
    chosen: Vec<bool>,
    placeholder: String,
    summary_after: usize,
    on_change: OnChange,
}

/// A multi-select named `label`, offering `options`, none chosen.
pub fn multi_select<S: Into<String>>(
    label: impl Into<String>,
    options: impl IntoIterator<Item = S>,
) -> MultiSelect {
    let options: Rc<[String]> = options.into_iter().map(Into::into).collect();
    MultiSelect {
        label: label.into(),
        chosen: vec![false; options.len()],
        options,
        placeholder: "None".into(),
        summary_after: 3,
        on_change: Rc::new(RefCell::new(None)),
    }
}

/// The caption for the chosen options: their names, or a count past `after`.
pub(crate) fn summary(options: &[String], chosen: &[bool], after: usize, none: &str) -> String {
    let names: Vec<&str> = options
        .iter()
        .zip(chosen)
        .filter(|(_, c)| **c)
        .map(|(o, _)| o.as_str())
        .collect();
    match names.len() {
        0 => none.to_owned(),
        n if n > after => format!("{n} chosen"),
        _ => names.join(", "),
    }
}

impl MultiSelect {
    /// Start with the options at `indices` chosen.
    pub fn chosen(mut self, indices: impl IntoIterator<Item = usize>) -> Self {
        for i in indices {
            if let Some(c) = self.chosen.get_mut(i) {
                *c = true;
            }
        }
        self
    }

    /// Show `placeholder` while nothing is chosen (defaults to "None").
    pub fn placeholder(mut self, placeholder: impl Into<String>) -> Self {
        self.placeholder = placeholder.into();
        self
    }

    /// Name the chosen options up to `after` of them, a count past it.
    pub fn summary_after(mut self, after: usize) -> Self {
        self.summary_after = after;
        self
    }

    /// Call `handler` with the chosen indices, ascending, on each change.
    pub fn on_change(self, handler: impl FnMut(&mut EventCx<'_>, &[usize]) + 'static) -> Self {
        *self.on_change.borrow_mut() = Some(Box::new(handler));
        self
    }
}

struct Chosen {
    chosen: RefCell<Vec<bool>>,
    revision: viso_ui::StateId,
    on_change: OnChange,
}

impl Chosen {
    fn set(&self, ev: &mut EventCx<'_>, at: usize, on: bool) {
        let indices: Vec<usize> = {
            let mut chosen = self.chosen.borrow_mut();
            if chosen.get(at) == Some(&on) {
                return;
            }
            chosen[at] = on;
            chosen
                .iter()
                .enumerate()
                .filter(|(_, c)| **c)
                .map(|(i, _)| i)
                .collect()
        };
        let rev = match ev.get(self.revision) {
            Some(StateValue::Int(n)) => n,
            _ => 0,
        };
        ev.set(self.revision, StateValue::Int(rev.wrapping_add(1)));
        if let Some(f) = self.on_change.borrow_mut().as_mut() {
            f(ev, &indices);
        }
    }
}

impl Component for MultiSelect {
    fn build(&self, cx: &mut BuildCx<'_>) {
        let revision = cx.state(StateValue::Int(0));
        let parts = Rc::new(Chosen {
            chosen: RefCell::new(self.chosen.clone()),
            revision,
            on_change: Rc::clone(&self.on_change),
        });
        let handle: PopupHandle = cx.handle();
        let caption: Rc<Cell<Option<NodeId>>> = Rc::new(Cell::new(None));
        let field_node: Rc<Cell<Option<NodeId>>> = Rc::new(Cell::new(None));
        let mut look = FlatLook::quiet(ColorToken::Foreground.rgba());
        look.resting = outlined(
            ColorToken::Background.rgba(),
            6.0,
            1.0,
            ColorToken::Foreground.alpha(0.25),
        );
        let first = summary(
            &self.options,
            &self.chosen,
            self.summary_after,
            &self.placeholder,
        );
        let (c, f, label) = (
            Rc::clone(&caption),
            Rc::clone(&field_node),
            self.label.clone(),
        );
        let options = Rc::clone(&self.options);
        let p = Rc::clone(&parts);
        popup()
            .handle(handle)
            .anchor(move |cx| {
                let flat = flat_button(
                    cx,
                    &first,
                    look,
                    Role::Button,
                    action(move |ev| handle.toggle(ev)),
                );
                cx.semantics(
                    flat.node,
                    Semantics::role(Role::Button).with_label(label.as_str()),
                );
                c.set(Some(flat.text));
                f.set(Some(flat.node.id()));
            })
            .content(move |cx| {
                cx.flex(stack(Axis::Column, 4.0, Align::Start), |cx| {
                    for (i, option) in options.iter().enumerate() {
                        let p = Rc::clone(&p);
                        let on = p.chosen.borrow()[i];
                        checkbox(option.as_str())
                            .checked(on)
                            .on_change(move |ev, on| p.set(ev, i, on))
                            .build(cx);
                    }
                });
            })
            .build(cx);
        let (options, after, none) = (
            Rc::clone(&self.options),
            self.summary_after,
            self.placeholder.clone(),
        );
        let Some(text) = caption.get() else { return };
        let field = field_node.get();
        let label = self.label.clone();
        cx.structure(|s| {
            s.store.add_structure_hook(text, [revision], move |s, _| {
                let shown = summary(&options, &parts.chosen.borrow(), after, &none);
                s.store
                    .set_text(text, line(&shown, 14.0, ColorToken::Foreground.rgba()));
                if let Some(field) = field {
                    s.store.set_semantics(
                        field,
                        Semantics::role(Role::Button)
                            .with_label(label.as_str())
                            .with_value(shown.as_str()),
                    );
                }
            });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::summary;

    #[test]
    fn the_caption_names_the_chosen_or_counts_them() {
        let options: Vec<String> = ["Red", "Green", "Blue", "Gold"]
            .into_iter()
            .map(Into::into)
            .collect();
        assert_eq!(summary(&options, &[false; 4], 3, "None"), "None");
        assert_eq!(
            summary(&options, &[true, false, true, false], 3, "None"),
            "Red, Blue"
        );
        assert_eq!(summary(&options, &[true; 4], 3, "None"), "4 chosen");
    }
}
