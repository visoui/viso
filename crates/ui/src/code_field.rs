//! A verification-code field's parts — a row of cells, one character each,
//! that a code from a text message or an email is typed into — shared by
//! the `CodeField` widget and the view's `CodeField` node.
//!
//! One text field lies over the cells, drawing nothing: it takes the typing,
//! the input method, a paste and the system's autofill, so the keyboard,
//! the suggestion of a code just received (iOS's `oneTimeCode`, Android's
//! SMS code hint, the web's `one-time-code`) and every assistive technology
//! see one ordinary field; a PIN the user makes up asks for nothing
//! ([`CodeSpec::autofill`]). The cells show what it holds, a character each
//! (a dot each when [`CodeSpec::secure`]), and while it has the focus the
//! cell the next character goes into wears the active look and a caret.
//! It takes digits alone, or with [`InputKind::Text`] letters and digits,
//! up to [`CodeSpec::length`] of them.
//!
//! Typing always adds at the end and Backspace takes the last one away: a
//! press anywhere on the cells focuses the field with its caret at the end,
//! and the arrow, Home and End keys move nothing. A paste replaces the whole
//! code with what it holds of digits (or letters and digits), so a message
//! pasted whole gives its code. A secondary press, or a long press on a
//! touch screen, shows the edit menu to paste from.
//!
//! Each edit reports what the field holds; one that fills the last cell
//! reports the code as complete, as Enter does on a full field. Marked
//! invalid, the cells wear the error look, and turning invalid shakes them
//! (not while motion is reduced) with an error haptic; the owner clears the
//! code if it wants it typed again.
//!
//! Semantics: the field is a [`Role::TextField`] ([`Role::SecureField`] when
//! secure) named by [`CodeSpec::label`], its value the characters spaced
//! apart so a screen reader reads them one by one; the cells are mute.
//!
//! Invalidation: an edit re-shapes the cells whose character changed and
//! moves the active look (a `PAINT` of two cells' boxes, and the caret
//! shown or hidden); the shake moves the row's transform alone.

use std::borrow::Cow;
use std::cell::{Cell, OnceCell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use viso_runtime::{Key, primary_is_logo};

use crate::animation::{Keyframe, Keyframes, LookValue};
use crate::feedback::Haptic;
use crate::field_input::{asks_for_menu, field_input};
use crate::input::ImeEvent;
use crate::input_filter::{InputFilter, admit};
use crate::part_writes::PartWrites;
use crate::text_edit::{EditIntent, Motion};
use crate::{
    Align, Alignment2D, Autofill, Axis, Border, BoxStyle, BuildCx, ColorToken, DispatchPhase,
    EventCx, FieldLook, FieldSeed, FlexStyle, FontSize, FontWeight, Handle, InputKind,
    InteractionStyle, Justify, LeafStyle, Length, NodeId, PointerButtons, PointerPhase, Rgba, Role,
    Semantics, Sizing, StackStyle, StateId, StateValue, TextRequest, TextStyle, Vec2,
};

/// What runs with the code: as it changes, or once it is complete.
pub type Report = Box<dyn FnMut(&mut EventCx<'_>, &str)>;

/// The most cells a code field draws.
pub const MAX_LENGTH: usize = 12;

/// What a secure field's cell draws for each character.
const DOT: &str = "\u{2022}";

/// How a code field looks.
#[derive(Debug, Clone, PartialEq)]
pub struct CodeFieldStyle {
    /// A cell's box.
    pub cell: BoxStyle,
    /// The box of the cell the next character goes into, while the field
    /// has the focus.
    pub active: BoxStyle,
    /// Every cell's box while the code is marked invalid.
    pub invalid: BoxStyle,
    /// A cell's size.
    pub cell_size: Vec2,
    /// The room between two cells.
    pub gap: f32,
    pub font_size: f32,
    pub weight: FontWeight,
    pub ink: Rgba,
    /// The ink of the caret in the active cell.
    pub caret: Rgba,
}

impl Default for CodeFieldStyle {
    fn default() -> Self {
        let cell = BoxStyle {
            border: Border {
                width: 1.0,
                color: ColorToken::Outline.rgba(),
            },
            ..BoxStyle::solid(ColorToken::Muted.alpha(0.06)).with_radius(10.0)
        };
        CodeFieldStyle {
            cell,
            active: BoxStyle {
                border: Border {
                    width: 2.0,
                    color: ColorToken::Primary.rgba(),
                },
                ..cell
            },
            invalid: BoxStyle {
                fill: ColorToken::Error.alpha(0.06),
                border: Border {
                    width: 2.0,
                    color: ColorToken::Error.rgba(),
                },
                ..cell
            },
            cell_size: Vec2 { x: 44.0, y: 52.0 },
            gap: 8.0,
            font_size: 24.0,
            weight: FontWeight(600),
            ink: ColorToken::Foreground.rgba(),
            caret: ColorToken::Primary.rgba(),
        }
    }
}

/// What a code field's parts are built from.
#[derive(Debug, Clone, PartialEq)]
pub struct CodeSpec {
    /// How many characters the code has, a cell each: 1 to [`MAX_LENGTH`].
    pub length: usize,
    /// What it takes: [`InputKind::Digits`] digits alone, [`InputKind::Text`]
    /// letters and digits; the soft keyboard follows it.
    pub kind: InputKind,
    /// Whether each cell draws a dot for its character.
    pub secure: bool,
    /// What the system may fill it with: a one-time code (the default), or
    /// `None` for a PIN the user makes up.
    pub autofill: Option<Autofill>,
    /// Whether the code starts marked invalid, wearing the error look
    /// without shaking.
    pub invalid: bool,
    /// What the field starts holding.
    pub text: String,
    /// The field's name for assistive technology.
    pub label: String,
    /// Its size within its parent: the cells keep their size, centred in it.
    pub size: Sizing,
    pub style: CodeFieldStyle,
}

impl Default for CodeSpec {
    fn default() -> Self {
        CodeSpec {
            length: 6,
            kind: InputKind::Digits,
            secure: false,
            autofill: Some(Autofill::OneTimeCode),
            invalid: false,
            text: String::new(),
            label: "Code".to_owned(),
            size: FIT,
            style: CodeFieldStyle::default(),
        }
    }
}

const FIT: Sizing = Sizing {
    width: Length::Fit,
    height: Length::Fit,
};

type Shared = Rc<OnceCell<Rc<CodeState>>>;

fn with(shared: &Shared, f: impl FnOnce(&CodeState)) {
    if let Some(state) = shared.get() {
        f(state);
    }
}

fn glyph(text: &str, style: &CodeFieldStyle) -> TextRequest {
    TextRequest {
        text: text.to_owned(),
        font_size: FontSize::Fixed(style.font_size),
        color: style.ink,
        soft_wrap: false,
        locale: None,
        style: TextStyle {
            weight: style.weight,
            ..TextStyle::default()
        },
        spans: Vec::new(),
    }
}

/// The field's rule for what it takes: the kind's, and with letters, the
/// letters and digits alone.
fn look(spec: &CodeSpec, length: usize) -> FieldLook {
    let letters = !matches!(
        spec.kind,
        InputKind::Digits | InputKind::Integer | InputKind::Decimal | InputKind::Phone
    );
    FieldLook {
        secure: spec.secure,
        kind: if letters {
            InputKind::Text
        } else {
            InputKind::Digits
        },
        autofill: spec.autofill,
        max_length: Some(length as u32),
        filter: letters.then(|| {
            InputFilter::new(|piece| piece.chars().filter(|c| c.is_alphanumeric()).collect())
        }),
        ..FieldLook::default()
    }
}

/// One cell, which shows one character of the code.
struct CodeCell {
    /// Its text's node.
    text: NodeId,
    caret: NodeId,
    /// The cell its active look reads.
    active: StateId,
    /// What its text draws now.
    shows: RefCell<String>,
}

fn build(
    cx: &mut BuildCx<'_>,
    spec: &CodeSpec,
    on_change: Option<Report>,
    on_complete: Option<Report>,
) -> Rc<CodeState> {
    let style = &spec.style;
    let length = spec.length.clamp(1, MAX_LENGTH);
    let look = look(spec, length);
    let text = clean(&look, &spec.text);
    let shared: Shared = Rc::new(OnceCell::new());
    let invalid = cx.state(StateValue::Bool(spec.invalid));
    let mut cells = Vec::with_capacity(length);
    let mut parts = None;
    let root = cx.stack(
        StackStyle {
            align: Alignment2D::Center,
            size: spec.size,
            ..StackStyle::default()
        },
        |cx| {
            let row = cx.flex(
                FlexStyle {
                    axis: Axis::Row,
                    gap: style.gap,
                    align: Align::Center,
                    justify: Justify::Center,
                    size: FIT,
                    ..FlexStyle::default()
                },
                |cx| {
                    for i in 0..length {
                        let active = cx.state(StateValue::Bool(false));
                        let shows = shown_at(&text, i, spec.secure);
                        let mut leaves = None;
                        let node = cx.flex(
                            FlexStyle {
                                axis: Axis::Row,
                                align: Align::Center,
                                justify: Justify::Center,
                                size: Sizing::fixed(style.cell_size.x, style.cell_size.y),
                                style: style.cell,
                                ..FlexStyle::default()
                            },
                            |cx| {
                                let text = cx.leaf(LeafStyle {
                                    size: FIT,
                                    style: BoxStyle::NONE,
                                });
                                cx.text_request(text, glyph(&shows, style));
                                let caret = cx.leaf(LeafStyle {
                                    size: Sizing::fixed(2.0, (style.font_size * 1.15).round()),
                                    style: BoxStyle::solid(style.caret).with_radius(1.0),
                                });
                                cx.set_hidden(caret, true);
                                leaves = Some((text.id(), caret.id()));
                            },
                        );
                        cx.interaction_style(
                            node,
                            InteractionStyle {
                                resting: style.cell,
                                hover: style.active,
                                pressed: style.invalid,
                                pressed_cell: Some(invalid),
                                hover_cell: Some(active),
                            },
                        );
                        let (text, caret) = leaves.expect("built");
                        cells.push(CodeCell {
                            text,
                            caret,
                            active,
                            shows: RefCell::new(shows),
                        });
                    }
                },
            );
            let field = cx.text_input(
                LeafStyle {
                    size: Sizing::fill(),
                    style: BoxStyle::NONE,
                },
                glyph(&text, style),
                look.clone(),
            );
            cx.opacity(field, 0.0);
            parts = Some((row, field));
        },
    );
    let (row, field) = parts.expect("built");
    cx.focusable(field, true);
    cx.focus_ring(field, false);
    cx.semantics(field, semantics(spec.secure, &spec.label, &text));
    let s = Rc::clone(&shared);
    cx.on_pointer(field, move |ev| with(&s, |state| state.pointer(ev)));
    let s = Rc::clone(&shared);
    cx.on_key(field, move |ev| with(&s, |state| state.key(ev)));
    let state = Rc::new(CodeState {
        root: root.id(),
        row: row.id(),
        field: field.id(),
        cells,
        invalid_cell: invalid,
        length,
        secure: spec.secure,
        label: spec.label.clone(),
        shown: RefCell::new(text),
        echo: RefCell::new(None),
        focused: Cell::new(false),
        active: Cell::new(None),
        invalid: Cell::new(spec.invalid),
        look,
        style: spec.style.clone(),
        on_change: on_change.map(RefCell::new),
        on_complete: on_complete.map(RefCell::new),
    });
    let _ = shared.set(Rc::clone(&state));
    state
}

/// What of `text` a field shown by `look` holds: what its rules take of it.
fn clean(look: &FieldLook, text: &str) -> String {
    admit(look, "", 0, 0, Cow::Borrowed(text)).into_owned()
}

/// What cell `i` draws for `text`: its character, a dot for it, or nothing.
fn shown_at(text: &str, i: usize, secure: bool) -> String {
    match text.chars().nth(i) {
        Some(_) if secure => DOT.to_owned(),
        Some(c) => c.to_string(),
        None => String::new(),
    }
}

/// The field's semantics: named by `label`, its value `text`'s characters
/// spaced apart, none when secure.
fn semantics(secure: bool, label: &str, text: &str) -> Semantics {
    let role = if secure {
        Role::SecureField
    } else {
        Role::TextField
    };
    let semantics = Semantics::role(role).with_label(label);
    if secure || text.is_empty() {
        return semantics;
    }
    let mut spaced = String::with_capacity(text.len() * 2);
    for (i, c) in text.chars().enumerate() {
        if i > 0 {
            spaced.push(' ');
        }
        spaced.push(c);
    }
    semantics.with_value(spaced)
}

/// The shake an invalid code gives its cells.
fn shake() -> Keyframes {
    let at = |t: f32, x: f32| Keyframe::new(t, LookValue::Translate(Vec2 { x, y: 0.0 }));
    Keyframes::new(
        Duration::from_millis(420),
        [
            at(0.0, 0.0),
            at(0.14, -10.0),
            at(0.28, 9.0),
            at(0.42, -7.0),
            at(0.56, 5.0),
            at(0.7, -3.0),
            at(0.85, 1.5),
            at(1.0, 0.0),
        ],
    )
}

/// A code field, shared by its handlers.
struct CodeState {
    /// The stack the parts are built in.
    root: NodeId,
    /// The row of cells, which shakes.
    row: NodeId,
    /// The text field over the cells.
    field: NodeId,
    cells: Vec<CodeCell>,
    /// The cell the cells' invalid look reads.
    invalid_cell: StateId,
    length: usize,
    secure: bool,
    label: String,
    /// What the field holds now.
    shown: RefCell<String>,
    /// The text the field was given, whose change it does not take as
    /// typing.
    echo: RefCell<Option<String>>,
    focused: Cell<bool>,
    /// The cell wearing the active look.
    active: Cell<Option<usize>>,
    invalid: Cell<bool>,
    /// How the field takes and draws its text, for a seed of it.
    look: FieldLook,
    style: CodeFieldStyle,
    on_change: Option<RefCell<Report>>,
    on_complete: Option<RefCell<Report>>,
}

impl CodeState {
    /// How many characters the field holds.
    fn count(&self) -> usize {
        self.shown.borrow().chars().count()
    }

    /// Show what the field holds in the cells, the active look on the cell
    /// the next character goes into, and the field's value.
    fn show(&self, w: &mut dyn PartWrites) {
        let text = self.shown.borrow();
        for (i, cell) in self.cells.iter().enumerate() {
            let shows = shown_at(&text, i, self.secure);
            if *cell.shows.borrow() != shows {
                w.set_text(cell.text, glyph(&shows, &self.style));
                *cell.shows.borrow_mut() = shows;
            }
        }
        w.set_semantics(self.field, semantics(self.secure, &self.label, &text));
        drop(text);
        self.light(w);
    }

    /// Put the active look on the cell the next character goes into, the
    /// last when the code is full, while the field has the focus.
    fn light(&self, w: &mut dyn PartWrites) {
        let count = self.count();
        let to = self.focused.get().then(|| count.min(self.length - 1));
        let was = self.active.replace(to);
        if let Some(at) = was
            && was != to
        {
            let cell = &self.cells[at];
            w.set(cell.active, StateValue::Bool(false));
            w.set_hidden(cell.caret, true);
        }
        if let Some(at) = to {
            let cell = &self.cells[at];
            if was != to {
                w.set(cell.active, StateValue::Bool(true));
            }
            w.set_hidden(cell.caret, at < count);
        }
    }

    /// Put `text`, as far as the field takes it, in the field, unless it
    /// holds it.
    fn put(&self, w: &mut dyn PartWrites, text: &str) {
        let text = clean(&self.look, text);
        if *self.shown.borrow() == text {
            return;
        }
        *self.shown.borrow_mut() = text.clone();
        *self.echo.borrow_mut() = Some(text.clone());
        let seed = FieldSeed {
            request: glyph(&text, &self.style),
            valued: true,
            look: self.look.clone(),
        };
        w.replace_text(self.field, seed);
        self.show(w);
    }

    /// Mark the code invalid or not: turning invalid shakes the cells.
    fn mark(&self, w: &mut dyn PartWrites, invalid: bool) {
        if self.invalid.replace(invalid) == invalid {
            return;
        }
        w.set(self.invalid_cell, StateValue::Bool(invalid));
        if invalid {
            w.play(self.row, shake());
            w.haptic(Haptic::Error);
        }
    }

    /// The user changed what the field holds to `text`: report it, and the
    /// code once it fills the last cell.
    fn typed(&self, ev: &mut EventCx<'_>, text: &str) {
        *self.shown.borrow_mut() = text.to_owned();
        self.show(ev);
        if let Some(change) = &self.on_change {
            (change.borrow_mut())(ev, text);
        }
        if self.count() == self.length {
            self.complete(ev);
        }
    }

    /// Report the code as complete.
    fn complete(&self, ev: &mut EventCx<'_>) {
        let code = self.shown.borrow().clone();
        if let Some(complete) = &self.on_complete {
            (complete.borrow_mut())(ev, &code);
        }
    }

    /// Focus the field with its caret at the end, and with `menu` ask for
    /// its edit menu.
    fn focus_end(&self, ev: &mut EventCx<'_>, menu: bool) {
        ev.request_focus(self.field);
        ev.record_edit(EditIntent::Move {
            motion: Motion::DocEnd,
            extend: false,
        });
        if menu {
            ev.record_edit(EditIntent::ContextMenu {
                at: None,
                word: false,
            });
        }
        ev.stop_propagation();
    }

    fn pointer(&self, ev: &mut EventCx<'_>) {
        if ev.phase() != DispatchPhase::Target {
            return;
        }
        if ev.direct() {
            if ev.long_press().is_some() {
                self.focus_end(ev, true);
            } else if ev.pointer().is_some_and(|p| p.phase == PointerPhase::Up) && ev.still() {
                self.focus_end(ev, false);
            }
            return;
        }
        let Some(p) = ev.pointer().copied() else {
            return;
        };
        if asks_for_menu(&p, primary_is_logo()) {
            self.focus_end(ev, true);
        } else if p.phase == PointerPhase::Down && p.buttons.contains(PointerButtons::PRIMARY) {
            self.focus_end(ev, false);
        }
    }

    fn key(&self, ev: &mut EventCx<'_>) {
        if let Some(text) = ev.text_change() {
            // The first change after the field was given a text is that
            // text arriving, or else the user's own edit of it.
            let echoed = self.echo.take().as_deref() == Some(text);
            if !echoed {
                let text = text.to_owned();
                self.typed(ev, &text);
            }
            return;
        }
        if ev.focus_change().is_some() {
            self.focused.set(ev.focused() == Some(self.field));
            self.light(ev);
            return;
        }
        if let Some(k) = ev.key().copied()
            && k.pressed
        {
            let m = k.modifiers;
            let primary = if primary_is_logo() { m.logo } else { m.control };
            match k.shortcut_key() {
                // The caret stays at the end.
                Key::Left
                | Key::Right
                | Key::Up
                | Key::Down
                | Key::Home
                | Key::End
                | Key::PageUp
                | Key::PageDown => {
                    ev.stop_propagation();
                    return;
                }
                Key::A if primary => {
                    ev.stop_propagation();
                    return;
                }
                Key::Enter if self.count() == self.length => {
                    if !k.repeat {
                        self.complete(ev);
                    }
                    ev.stop_propagation();
                    return;
                }
                _ => {}
            }
        }
        // A paste is the whole code.
        if let Some(ImeEvent::Paste { text }) = ev.ime() {
            let text = text.clone();
            ev.record_edit(EditIntent::SelectAll);
            ev.record_edit(EditIntent::Paste(text));
            return;
        }
        field_input(ev, false);
    }
}

/// A code field's built parts: the handle that reads and sets its code and
/// marks it invalid. Cheap to clone.
#[derive(Clone)]
pub struct CodeParts(Rc<CodeState>);

impl CodeParts {
    /// Builds a code field's parts, as `spec` asks, under the current
    /// parent: `on_change` runs with what the field holds as it changes,
    /// `on_complete` with the code once every cell holds a character.
    pub fn build(
        cx: &mut BuildCx<'_>,
        spec: &CodeSpec,
        on_change: Option<Report>,
        on_complete: Option<Report>,
    ) -> CodeParts {
        CodeParts(build(cx, spec, on_change, on_complete))
    }

    /// The stack the parts are built in.
    pub fn root(&self) -> Handle {
        Handle::of(self.0.root)
    }

    /// The text field over the cells, which takes the focus.
    pub fn field(&self) -> Handle {
        Handle::of(self.0.field)
    }

    /// What the field holds.
    pub fn text(&self) -> String {
        self.0.shown.borrow().clone()
    }

    /// Whether every cell holds a character.
    pub fn is_complete(&self) -> bool {
        self.0.count() == self.0.length
    }

    /// Put `text` in the field, as much of it as the field takes, without
    /// reporting it.
    pub fn set_text(&self, w: &mut dyn PartWrites, text: &str) {
        self.0.put(w, text);
    }

    /// Mark the code invalid, or valid again: turning invalid shakes the
    /// cells.
    pub fn set_invalid(&self, w: &mut dyn PartWrites, invalid: bool) {
        self.0.mark(w, invalid);
    }

    /// Whether the code is marked invalid.
    pub fn is_invalid(&self) -> bool {
        self.0.invalid.get()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_code_takes_its_kind_of_characters_as_many_as_it_has_cells() {
        let digits = look(&CodeSpec::default(), 6);
        assert_eq!(clean(&digits, "Your code: 12-34 56 78"), "123456");
        let letters = look(
            &CodeSpec {
                kind: InputKind::Text,
                ..CodeSpec::default()
            },
            4,
        );
        assert_eq!(clean(&letters, "a1-B2 c3"), "a1B2");
    }

    #[test]
    fn the_value_read_out_is_the_characters_apart_and_none_when_secure() {
        assert_eq!(
            semantics(false, "Code", "1234").value.as_deref(),
            Some("1 2 3 4")
        );
        assert_eq!(semantics(true, "Code", "1234").value, None);
        assert_eq!(semantics(true, "Code", "1234").role, Role::SecureField);
        assert_eq!(shown_at("12", 1, true), DOT);
        assert_eq!(shown_at("12", 2, false), "");
    }
}
