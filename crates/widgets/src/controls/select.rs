//! `Select` — a field showing one option of a list, the list opening from it
//! to choose another.
//!
//! The field shows the chosen option's label, or a placeholder before one is
//! chosen, and is as wide as the widest option. A press on it opens the list;
//! a release on an option chooses it, so a press, drag and release chooses in
//! one gesture, and a release where the list opened does not. The list opens
//! with the chosen option highlighted and scrolled into view; on Apple
//! systems ([`SelectKind::PopUp`]) it opens over the field with the chosen
//! option checked and level with it, elsewhere ([`SelectKind::DropDown`])
//! below the field, and a list taller than
//! [`SelectStyle::max_height`] scrolls. A press outside closes it unchanged.
//!
//! The keyboard, the list closed: Space, Alt+Down, Alt+Up and F4 open it (on
//! Apple systems Space, Up and Down); off Apple systems Up, Down, Home and
//! End choose the option before, after, first and last at once. The list
//! open: Up and Down move the highlight over the enabled options, Home and
//! End to the first and last, Page Up and Page Down by a list's height;
//! Enter and Space choose the highlighted option, Alt+Up, Alt+Down and F4 do
//! too, and Escape and Tab close the list unchanged. Typing, open or closed,
//! goes to the next option whose label starts with what was typed in the
//! last second ([`TYPE_AHEAD`]).
//!
//! Semantics: the field is a `combobox` announcing whether its list is
//! expanded, the list a `listbox`, each option an `option` announcing whether
//! it is selected and its place in the list.
//!
//! Invalidation: the list builds once with the field. Opening and closing
//! show and hide it; a highlight is a `PAINT` of one option's look, and a
//! choice shapes the field's label again.

use std::cell::RefCell;
use std::rc::Rc;

use viso_ui::select::{Change, SelectParts, SelectSpec};
use viso_ui::{BuildCx, Component, Controls, EventCx, Length, Sizing, StateId};

pub use viso_ui::select::{SelectKind, SelectOption, SelectStyle};

/// An option labelled `label`.
pub fn select_option(label: impl Into<String>) -> SelectOption {
    SelectOption::new(label)
}

/// A field choosing one of a list of options. Construct one with [`select`].
pub struct Select {
    options: Vec<SelectOption>,
    selected: Option<usize>,
    placeholder: Option<String>,
    label: Option<String>,
    size: Sizing,
    style: SelectStyle,
    on_change: Option<Change>,
    /// The handle `build` binds, when the app minted one up front.
    handle: Option<SelectHandle>,
    /// The int cell of the chosen index it shows and writes, when bound.
    cell: Option<StateId>,
}

/// A select of `options`, none chosen yet.
pub fn select<I>(options: I) -> Select
where
    I: IntoIterator,
    I::Item: Into<SelectOption>,
{
    Select {
        options: options.into_iter().map(Into::into).collect(),
        selected: None,
        placeholder: None,
        label: None,
        size: FIT,
        style: SelectStyle::default(),
        on_change: None,
        handle: None,
        cell: None,
    }
}

impl Select {
    /// Choose option `index` to start with.
    pub fn selected(mut self, index: usize) -> Self {
        self.selected = Some(index);
        self
    }

    /// Show `text` in the field until an option is chosen.
    pub fn placeholder(mut self, text: impl Into<String>) -> Self {
        self.placeholder = Some(text.into());
        self
    }

    /// Name the field for assistive technology.
    pub fn label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Set the field's size within its parent (default: its content's).
    pub fn size(mut self, size: Sizing) -> Self {
        self.size = size;
        self
    }

    /// Replace the whole [`SelectStyle`].
    pub fn style(mut self, style: SelectStyle) -> Self {
        self.style = style;
        self
    }

    /// Show and write int cell `cell` (a `State<i32>` or its id), the chosen
    /// option's index or `-1` for none, in place of a cell of its own: a
    /// write to it from elsewhere shows, without `on_change`; a user's choice
    /// writes it and tells `on_change` once.
    pub fn bind(mut self, cell: impl Into<StateId>) -> Self {
        self.cell = Some(cell.into());
        self
    }

    /// Run `change` with the option's index when the user chooses another.
    pub fn on_change(mut self, change: impl FnMut(&mut EventCx<'_>, usize) + 'static) -> Self {
        self.on_change = Some(Rc::new(RefCell::new(change)));
        self
    }

    /// Bind `handle`, minted with [`BuildCx::handle`](viso_ui::BuildCx::handle)
    /// before the control is built, so closures declared earlier can drive it.
    pub fn handle(mut self, handle: SelectHandle) -> Self {
        self.handle = Some(handle);
        self
    }

    /// Build the control into `cx` and return its handle.
    pub fn build(mut self, cx: &mut BuildCx<'_>) -> SelectHandle {
        let handle = *self.handle.get_or_insert_with(|| cx.handle());
        Component::build(&self, cx);
        handle
    }
}

impl Component for Select {
    fn build(&self, cx: &mut BuildCx<'_>) {
        let spec = SelectSpec {
            options: self.options.clone(),
            selected: self.selected,
            placeholder: self.placeholder.clone(),
            label: self.label.clone(),
            size: self.size,
            style: self.style,
        };
        let parts = SelectParts::build(cx, &spec, self.cell, self.on_change.clone());
        if let Some(bound) = self.handle {
            cx.bind_control(bound.0, parts.root(), Rc::new(parts));
        }
    }
}

const FIT: Sizing = Sizing {
    width: Length::Fit,
    height: Length::Fit,
};

viso_ui::control_handle! {
    /// A handle an application captures to read and set a built select's choice
    /// and open its list from its own handlers.
    ///
    /// `Copy`, an id alone: `build` returns it, or mint one first with
    /// [`BuildCx::handle`](viso_ui::BuildCx::handle) for closures declared
    /// before the control. Once the control is gone, every call is a no-op.
    pub struct SelectHandle;
}

impl SelectHandle {
    /// The chosen option's index.
    pub fn selected(self, cx: &impl Controls) -> Option<usize> {
        match cx.control::<SelectParts>(self.0) {
            Some(parts) => parts.selected(),
            None => None,
        }
    }

    /// Choose option `index`, or none, without telling `on_change`.
    pub fn select(self, ev: &mut EventCx<'_>, index: Option<usize>) {
        if let Some(parts) = ev.control::<SelectParts>(self.0) {
            parts.select(ev, index);
        }
    }

    /// Open the list.
    pub fn open(self, ev: &mut EventCx<'_>) {
        if let Some(parts) = ev.control::<SelectParts>(self.0) {
            parts.open(ev);
        }
    }

    /// Close the list unchanged.
    pub fn close(self, ev: &mut EventCx<'_>) {
        if let Some(parts) = ev.control::<SelectParts>(self.0) {
            parts.close(ev);
        }
    }

    /// Whether the list shows.
    pub fn is_open(self, cx: &impl Controls) -> bool {
        match cx.control::<SelectParts>(self.0) {
            Some(parts) => parts.is_open(),
            None => false,
        }
    }
}

impl crate::FormControl for Select {
    fn value(&self) -> crate::FieldValue<'_> {
        crate::FieldValue::Choice(self.selected)
    }

    fn reporting(self, mut report: crate::OnValue) -> Self {
        let own = self.on_change.clone();
        self.on_change(move |ev, i| {
            if let Some(own) = &own {
                (own.borrow_mut())(ev, i);
            }
            report(ev, crate::FieldValue::Choice(Some(i)));
        })
    }
}
