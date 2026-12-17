//! The [`MultiSelect`] control — a field naming the chosen options, opening
//! a list of check boxes to choose any number of them.
//!
//! The field lists what is chosen ("Red, Blue"), or a count past
//! [`MultiSelect::summary_after`], or the placeholder while nothing is. A
//! press, Space, Up or Down opens the list below it; each option there is a
//! check box, and the list stays open while choosing — a press outside,
//! Escape or Tab closes it. Each change fires `on_change` with the chosen
//! indices, ascending. The parts are [`viso_ui::multi_select`]'s, which the
//! view's `MultiSelect` node builds too.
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

use std::cell::RefCell;
use std::rc::Rc;

use viso_ui::multi_select::{ChosenChange, MultiSelectParts, MultiSelectSpec};
use viso_ui::select::SelectOption;
use viso_ui::{BuildCx, Component, EventCx, Sizing};

/// Any number of options chosen from a list. See the [module docs](self).
pub struct MultiSelect {
    spec: MultiSelectSpec,
    on_change: Option<ChosenChange>,
}

/// A multi-select named `label`, offering `options`, none chosen.
pub fn multi_select<S: Into<String>>(
    label: impl Into<String>,
    options: impl IntoIterator<Item = S>,
) -> MultiSelect {
    MultiSelect {
        spec: MultiSelectSpec {
            options: options
                .into_iter()
                .map(|o| SelectOption::new(o.into()))
                .collect(),
            placeholder: Some("None".into()),
            label: Some(label.into()),
            ..MultiSelectSpec::default()
        },
        on_change: None,
    }
}

impl MultiSelect {
    /// Start with the options at `indices` chosen.
    pub fn chosen(mut self, indices: impl IntoIterator<Item = usize>) -> Self {
        self.spec.chosen = indices.into_iter().collect();
        self
    }

    /// Show `placeholder` while nothing is chosen (defaults to "None").
    pub fn placeholder(mut self, placeholder: impl Into<String>) -> Self {
        self.spec.placeholder = Some(placeholder.into());
        self
    }

    /// Name the chosen options up to `after` of them, a count past it.
    pub fn summary_after(mut self, after: usize) -> Self {
        self.spec.summary_after = after;
        self
    }

    /// Size the field within its parent (default: as wide as its widest
    /// option).
    pub fn size(mut self, size: Sizing) -> Self {
        self.spec.size = size;
        self
    }

    /// Call `handler` with the chosen indices, ascending, on each change.
    pub fn on_change(mut self, handler: impl FnMut(&mut EventCx<'_>, &[usize]) + 'static) -> Self {
        self.on_change = Some(Rc::new(RefCell::new(handler)));
        self
    }
}

impl Component for MultiSelect {
    fn build(&self, cx: &mut BuildCx<'_>) {
        MultiSelectParts::build(cx, &self.spec, self.on_change.clone());
    }
}
