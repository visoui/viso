//! A multi-select's parts — a field naming the chosen options, a list of
//! check boxes opening from it to choose any number of them — shared by the
//! `MultiSelect` widget and the view's `MultiSelect` node.
//!
//! It works as a [select](crate::select) whose list opens below the field
//! and stays open while choosing: a release on an option, or Enter or Space
//! on the highlighted one, flips it. The field names the chosen options
//! ("Red, Blue"), counts them past [`MultiSelectSpec::summary_after`]
//! ("4 chosen"), or shows the placeholder while none is. The list closed,
//! Space, Up, Down, Alt+Up, Alt+Down and F4 open it; open, Up and Down move
//! the highlight, Home and End to the first and last option, Page Up and
//! Page Down by a list's height, typing goes to the next option starting
//! with what was typed, and Escape, Tab, Alt+Up, Alt+Down and F4 close it,
//! as a press outside does.
//!
//! Semantics: the field is a `combobox` whose value is its caption, the list
//! a `group`, each option a `checkbox` announcing whether it is checked and
//! its place in the list.
//!
//! Invalidation: as a select's; a flip moves one option's check box and
//! shapes the field's caption again.

use std::cell::RefCell;
use std::rc::Rc;

use crate::part_writes::PartWrites;
use crate::select::{SelectKind, SelectOption, SelectSpec, SelectState, SelectStyle, build, line};
use crate::{BuildCx, EventCx, Length, NodeId, Sizing, StateId, StateValue, TextRequest};

/// What runs when the user flips an option, with the chosen indices,
/// ascending.
pub type ChosenChange = Rc<RefCell<dyn FnMut(&mut EventCx<'_>, &[usize])>>;

/// What a multi-select is built from.
#[derive(Debug, Clone, PartialEq)]
pub struct MultiSelectSpec {
    pub options: Vec<SelectOption>,
    /// The options chosen to start with.
    pub chosen: Vec<usize>,
    /// What the field shows while none is chosen.
    pub placeholder: Option<String>,
    /// The field's name for assistive technology.
    pub label: Option<String>,
    /// How many chosen options the field names before it counts them.
    pub summary_after: usize,
    /// The field's size within its parent.
    pub size: Sizing,
    pub style: SelectStyle,
}

impl Default for MultiSelectSpec {
    fn default() -> Self {
        MultiSelectSpec {
            options: Vec::new(),
            chosen: Vec::new(),
            placeholder: None,
            label: None,
            summary_after: 3,
            size: Sizing {
                width: Length::Fit,
                height: Length::Fit,
            },
            style: SelectStyle::default(),
        }
    }
}

/// The caption for the chosen options: their names, or a count past
/// `after`; `None` while none is chosen.
pub fn summary(names: &[String], chosen: &[bool], after: usize) -> Option<String> {
    let mut picked = names.iter().zip(chosen).filter(|(_, c)| **c);
    match picked.clone().count() {
        0 => None,
        n if n > after => Some(format!("{n} chosen")),
        _ => {
            let mut caption = String::new();
            for (i, (name, _)) in picked.by_ref().enumerate() {
                if i > 0 {
                    caption.push_str(", ");
                }
                caption.push_str(name);
            }
            Some(caption)
        }
    }
}

/// What a select is told to make it a multi-select.
pub(crate) struct ManySeed {
    chosen: Vec<usize>,
    after: usize,
    on_change: Option<ChosenChange>,
}

/// What a multi-select chooses, shared by its handlers.
pub(crate) struct Many {
    /// Each option's checked cell, which its check box shows.
    pub(crate) on: Vec<StateId>,
    chosen: RefCell<Vec<bool>>,
    names: Vec<String>,
    after: usize,
    /// The caption naming options, and the placeholder's.
    named: TextRequest,
    none: TextRequest,
    on_change: Option<ChosenChange>,
}

impl Many {
    pub(crate) fn new(cx: &mut BuildCx<'_>, select: &SelectSpec, seed: ManySeed) -> Many {
        let mut chosen = vec![false; select.options.len()];
        for i in seed.chosen {
            if let Some(c) = chosen.get_mut(i) {
                *c = true;
            }
        }
        let on = chosen
            .iter()
            .map(|&c| cx.state(StateValue::Bool(c)))
            .collect();
        let style = &select.style;
        Many {
            on,
            chosen: RefCell::new(chosen),
            names: select.options.iter().map(|o| o.label.clone()).collect(),
            after: seed.after,
            named: line("", style.ink, style),
            none: line(
                select.placeholder.as_deref().unwrap_or(" "),
                style.quiet,
                style,
            ),
            on_change: seed.on_change,
        }
    }

    /// The first chosen option.
    pub(crate) fn first(&self) -> Option<usize> {
        self.chosen.borrow().iter().position(|&c| c)
    }

    /// What the field shows.
    pub(crate) fn caption(&self) -> TextRequest {
        match summary(&self.names, &self.chosen.borrow(), self.after) {
            Some(text) => TextRequest {
                text,
                ..self.named.clone()
            },
            None => self.none.clone(),
        }
    }

    /// Flip option `row`.
    pub(crate) fn flip(&self, w: &mut dyn PartWrites, row: usize) {
        let on = {
            let mut chosen = self.chosen.borrow_mut();
            chosen[row] = !chosen[row];
            chosen[row]
        };
        w.set(self.on[row], StateValue::Bool(on));
    }

    /// Tell `on_change` what is chosen.
    pub(crate) fn tell(&self, ev: &mut EventCx<'_>) {
        if let Some(change) = &self.on_change {
            let indices = self.indices();
            (change.borrow_mut())(ev, &indices);
        }
    }

    fn indices(&self) -> Vec<usize> {
        let chosen = self.chosen.borrow();
        (0..chosen.len()).filter(|&i| chosen[i]).collect()
    }

    /// Choose the options at `indices`, and no others; whether that changed
    /// anything.
    fn set(&self, w: &mut dyn PartWrites, indices: &[usize]) -> bool {
        let mut chosen = self.chosen.borrow_mut();
        let mut wanted = vec![false; chosen.len()];
        for &i in indices {
            if let Some(w) = wanted.get_mut(i) {
                *w = true;
            }
        }
        let mut changed = false;
        for (i, (c, &on)) in chosen.iter_mut().zip(&wanted).enumerate() {
            if *c != on {
                *c = on;
                w.set(self.on[i], StateValue::Bool(on));
                changed = true;
            }
        }
        changed
    }
}

/// A built multi-select: what its handlers and the handles onto it share.
#[derive(Clone)]
pub struct MultiSelectParts(Rc<SelectState>);

impl MultiSelectParts {
    /// Builds a multi-select from `spec` into `cx`. A user's flip tells
    /// `on_change`.
    pub fn build(
        cx: &mut BuildCx<'_>,
        spec: &MultiSelectSpec,
        on_change: Option<ChosenChange>,
    ) -> MultiSelectParts {
        let select = SelectSpec {
            options: spec.options.clone(),
            selected: None,
            placeholder: spec.placeholder.clone(),
            label: spec.label.clone(),
            size: spec.size,
            style: SelectStyle {
                kind: SelectKind::DropDown,
                ..spec.style
            },
        };
        let seed = ManySeed {
            chosen: spec.chosen.clone(),
            after: spec.summary_after,
            on_change,
        };
        MultiSelectParts(build(cx, &select, None, None, Some(seed)))
    }

    /// The node holding the field and its list.
    pub fn root(&self) -> NodeId {
        self.0.wrapper
    }

    /// The chosen options' indices, ascending.
    pub fn chosen(&self) -> Vec<usize> {
        self.0.many.as_ref().map_or_else(Vec::new, Many::indices)
    }

    /// Choose the options at `indices`, and no others, without telling
    /// `on_change`.
    pub fn choose(&self, w: &mut dyn PartWrites, indices: &[usize]) {
        if let Some(many) = &self.0.many
            && many.set(w, indices)
        {
            self.0.show_many(w);
        }
    }

    /// Open the list.
    pub fn open(&self, ev: &mut EventCx<'_>) {
        self.0.open(ev, None);
    }

    /// Close the list.
    pub fn close(&self, ev: &mut EventCx<'_>) {
        self.0.close(ev);
    }

    /// Whether the list shows.
    pub fn is_open(&self) -> bool {
        self.0.open.get()
    }
}

#[cfg(test)]
mod tests {
    use super::summary;

    #[test]
    fn the_caption_names_the_chosen_or_counts_them() {
        let names: Vec<String> = ["Red", "Green", "Blue", "Gold"]
            .into_iter()
            .map(Into::into)
            .collect();
        assert_eq!(summary(&names, &[false; 4], 3), None);
        assert_eq!(
            summary(&names, &[true, false, true, false], 3).as_deref(),
            Some("Red, Blue")
        );
        assert_eq!(summary(&names, &[true; 4], 3).as_deref(), Some("4 chosen"));
    }
}
