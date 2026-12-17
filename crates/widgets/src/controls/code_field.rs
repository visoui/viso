//! `CodeField` — a verification-code field: a row of cells, a character
//! each, that a one-time code is typed, pasted or autofilled into.
//!
//! One text field lies over the cells, drawing nothing, so the keyboard,
//! the system's offer of a code just received (iOS's `oneTimeCode`,
//! Android's SMS code hint, the web's `one-time-code`) and assistive
//! technology see one ordinary field; the cells show what it holds, and
//! while it has the focus the cell the next character goes into wears the
//! active look and a caret. It takes digits, or with
//! [`input`](CodeField::input) [`InputKind::Text`] letters and digits, up to
//! its [`length`](CodeField::length). Typing adds at the end and Backspace
//! steps back; a paste replaces the code with the digits it holds.
//!
//! `on_change` hears each edit; `on_complete` hears the code once the last
//! cell fills, or on Enter with every cell full. A code the app finds wrong
//! is marked with [`CodeFieldHandle::set_invalid`]: the cells wear the error
//! look and shake (not while motion is reduced), with an error haptic; the
//! app clears it with [`CodeFieldHandle::set_text`] when it wants it typed
//! again.
//!
//! Semantics: one text field (a secure one when
//! [`secure`](CodeField::secure)) named by its [`label`](CodeField::label),
//! its value the characters spaced apart so a screen reader reads them one
//! by one. Invalidation: an edit re-shapes the cells that changed and moves
//! the active look; the shake moves the row's transform alone. The parts
//! are [`viso_ui::code_field`]'s, shared with the view's `CodeField` node.
//!
//! ```
//! use viso_widgets::{CodeFieldHandle, code_field};
//! use viso_ui::{SemanticProjector, BuildCx, BindingTable, NodeStore, StateStore, TextEdits, VirtualLists};
//!
//! let mut store = NodeStore::new();
//! let mut states = StateStore::new();
//! let mut bindings = BindingTable::new();
//! let mut lists = VirtualLists::new();
//! let mut text_edits = TextEdits::new();
//! let mut projectors = SemanticProjector::new();
//! let mut cx = BuildCx::with_reactive(&mut store, &mut states, &mut bindings, &mut lists, &mut text_edits, &mut projectors);
//!
//! // Its own handler marks a wrong code through its handle, minted first.
//! let handle: CodeFieldHandle = cx.handle();
//! code_field()
//!     .length(6)
//!     .label("Verification code")
//!     .on_complete(move |ev, code| {
//!         if code != "246810" {
//!             handle.set_invalid(ev, true);
//!         }
//!     })
//!     .on_change(move |ev, _| handle.set_invalid(ev, false))
//!     .handle(handle)
//!     .build(&mut cx);
//! assert_eq!(handle.text(&cx), "");
//! ```

use std::cell::RefCell;
use std::rc::Rc;

pub use viso_ui::code_field::CodeFieldStyle;
use viso_ui::code_field::{CodeParts, CodeSpec};
use viso_ui::part_writes::PartWrites;
use viso_ui::{BuildCx, Component, Controls, EventCx, InputKind, Sizing};

/// What runs with the code.
type Report = Rc<RefCell<dyn FnMut(&mut EventCx<'_>, &str)>>;

/// The parts' report running `report`.
fn relay(report: &Option<Report>) -> Option<viso_ui::code_field::Report> {
    let report = report.clone()?;
    Some(Box::new(move |ev: &mut EventCx<'_>, text: &str| {
        (report.borrow_mut())(ev, text)
    }))
}

/// A verification-code field. Construct one with [`code_field`].
pub struct CodeField {
    spec: CodeSpec,
    on_change: Option<Report>,
    on_complete: Option<Report>,
    /// The handle `build` binds, when the app minted one up front.
    handle: Option<CodeFieldHandle>,
}

/// An empty field of six digits, named "Code".
pub fn code_field() -> CodeField {
    CodeField {
        spec: CodeSpec::default(),
        on_change: None,
        on_complete: None,
        handle: None,
    }
}

impl CodeField {
    /// Take a code of `length` characters, a cell each (default 6; 1 to
    /// [`MAX_LENGTH`](viso_ui::code_field::MAX_LENGTH)).
    pub fn length(mut self, length: usize) -> Self {
        self.spec.length = length;
        self
    }

    /// Take what `kind` asks: [`InputKind::Digits`] digits alone (the
    /// default), [`InputKind::Text`] letters and digits.
    pub fn input(mut self, kind: InputKind) -> Self {
        self.spec.kind = kind;
        self
    }

    /// Draw a dot in each cell for its character.
    pub fn secure(mut self, secure: bool) -> Self {
        self.spec.secure = secure;
        self
    }

    /// Ask the system to fill it with `autofill` (default: a one-time
    /// code); `None` for a PIN the user makes up.
    pub fn autofill(mut self, autofill: Option<viso_ui::Autofill>) -> Self {
        self.spec.autofill = autofill;
        self
    }

    /// Start with `text` in the field, as much of it as it takes.
    pub fn text(mut self, text: impl Into<String>) -> Self {
        self.spec.text = text.into();
        self
    }

    /// Name the field for assistive technology (default "Code").
    pub fn label(mut self, label: impl Into<String>) -> Self {
        self.spec.label = label.into();
        self
    }

    /// Set the field's size within its parent: the cells keep theirs,
    /// centred in it (default: the cells' own).
    pub fn size(mut self, size: Sizing) -> Self {
        self.spec.size = size;
        self
    }

    /// Replace the whole [`CodeFieldStyle`].
    pub fn style(mut self, style: CodeFieldStyle) -> Self {
        self.spec.style = style;
        self
    }

    /// Run `change` with what the field holds as it changes.
    pub fn on_change(mut self, change: impl FnMut(&mut EventCx<'_>, &str) + 'static) -> Self {
        self.on_change = Some(Rc::new(RefCell::new(change)));
        self
    }

    /// Run `complete` with the code once every cell holds a character: as
    /// the last one is typed, a paste or an autofill fills them, or Enter
    /// is pressed on a full field.
    pub fn on_complete(mut self, complete: impl FnMut(&mut EventCx<'_>, &str) + 'static) -> Self {
        self.on_complete = Some(Rc::new(RefCell::new(complete)));
        self
    }

    /// Bind `handle`, minted with [`BuildCx::handle`](viso_ui::BuildCx::handle)
    /// before the control is built, so closures declared earlier can drive it.
    pub fn handle(mut self, handle: CodeFieldHandle) -> Self {
        self.handle = Some(handle);
        self
    }

    /// Build the control into `cx` and return its handle.
    pub fn build(mut self, cx: &mut BuildCx<'_>) -> CodeFieldHandle {
        let handle = *self.handle.get_or_insert_with(|| cx.handle());
        Component::build(&self, cx);
        handle
    }
}

impl Component for CodeField {
    fn build(&self, cx: &mut BuildCx<'_>) {
        let parts = CodeParts::build(
            cx,
            &self.spec,
            relay(&self.on_change),
            relay(&self.on_complete),
        );
        if let Some(bound) = self.handle {
            cx.bind_control(bound.0, parts.root().id(), Rc::new(CodeFieldParts(parts)));
        }
    }
}

viso_ui::control_handle! {
    /// A handle an application captures to read a built code field's code,
    /// set it, mark it invalid and focus it from its own handlers.
    ///
    /// `Copy`, an id alone: `build` returns it, or mint one first with
    /// [`BuildCx::handle`](viso_ui::BuildCx::handle) for closures declared
    /// before the control. Once the control is gone, every call is a no-op.
    pub struct CodeFieldHandle;
}

impl CodeFieldHandle {
    /// What the field holds.
    pub fn text(self, cx: &impl Controls) -> String {
        match cx.control::<CodeFieldParts>(self.0) {
            Some(parts) => parts.0.text(),
            None => String::new(),
        }
    }

    /// Whether every cell holds a character.
    pub fn is_complete(self, cx: &impl Controls) -> bool {
        cx.control::<CodeFieldParts>(self.0)
            .is_some_and(|parts| parts.0.is_complete())
    }

    /// Put `text` in the field, as much of it as it takes, without telling
    /// `on_change`: `""` clears it.
    pub fn set_text(self, ev: &mut EventCx<'_>, text: &str) {
        if let Some(parts) = ev.control::<CodeFieldParts>(self.0) {
            parts.0.set_text(ev as &mut dyn PartWrites, text);
        }
    }

    /// Mark the code invalid, or valid again: turning invalid shakes the
    /// cells.
    pub fn set_invalid(self, ev: &mut EventCx<'_>, invalid: bool) {
        if let Some(parts) = ev.control::<CodeFieldParts>(self.0) {
            parts.0.set_invalid(ev as &mut dyn PartWrites, invalid);
        }
    }

    /// Whether the code is marked invalid.
    pub fn is_invalid(self, cx: &impl Controls) -> bool {
        cx.control::<CodeFieldParts>(self.0)
            .is_some_and(|parts| parts.0.is_invalid())
    }

    /// Give the field the focus, bringing up the keyboard.
    pub fn focus(self, ev: &mut EventCx<'_>) {
        if let Some(parts) = ev.control::<CodeFieldParts>(self.0) {
            ev.request_focus(parts.0.field().id());
        }
    }
}

/// What a built control's handlers and its [`CodeFieldHandle`] share.
#[derive(Clone)]
struct CodeFieldParts(CodeParts);
