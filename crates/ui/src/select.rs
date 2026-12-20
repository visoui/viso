//! A select's parts — a field showing one option of a list, the list
//! opening from it to choose another — shared by the `Select` widget and the
//! view's `Select` node.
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
//! Invalidation: the list's rows build the first time it opens, so a closed
//! select holds its field and an empty panel. Opening and closing show and
//! hide it; a highlight is a `PAINT` of one option's look, and a
//! choice shapes the field's label again.

use std::cell::{Cell, OnceCell, RefCell};
use std::num::NonZeroU32;
use std::rc::Rc;

use crate::ColorToken;
use crate::glyphs::{GLYPH, check, chevron_down, chevrons_up_down, glyph_slot};
use crate::menu::TYPE_AHEAD;
use crate::multi_select::{Many, ManySeed};
use crate::part_writes::PartWrites;
use crate::structure::StructureCx;
use crate::theme::LengthToken;
use crate::{
    Align, AnchorAlign, Anchoring, Axis, BoxRules, BoxStyle, BuildCx, CheckMark, CheckShape,
    DirtyClass, DispatchPhase, EventCx, FlexStyle, FontSize, Handle, ImeEvent, Inset,
    InteractionStyle, Justify, Key, KeyEvent, LeafStyle, Length, NodeId, PointerButtons,
    PointerPhase, Rgba, Role, ScrollStyle, SemanticState, Semantics, Shadow, Side, Sizing, Span,
    StateId, StateValue, TextOverflow, TextRequest, TextStyle, Vec2, primary_is_logo,
};

/// How far a release lands from the press that opened the list before it
/// chooses: closer, it is the click that opened it.
const SWEEP_SLOP: f32 = 6.0;

/// The room between an option's check and its label, and the field's label
/// and its chevron.
const GAP: f32 = 6.0;

/// What runs when the user chooses another option, with its index.
pub type Change = Rc<RefCell<dyn FnMut(&mut EventCx<'_>, usize)>>;

/// One option of a select: its label, and whether it can be chosen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectOption {
    pub label: String,
    pub enabled: bool,
}

impl SelectOption {
    /// An option labelled `label`.
    pub fn new(label: impl Into<String>) -> SelectOption {
        SelectOption {
            label: label.into(),
            enabled: true,
        }
    }

    /// Enable or disable it (default enabled): a disabled option shows dimmed
    /// and cannot be chosen.
    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }
}

impl From<&str> for SelectOption {
    fn from(label: &str) -> Self {
        SelectOption::new(label)
    }
}

impl From<String> for SelectOption {
    fn from(label: String) -> Self {
        SelectOption::new(label)
    }
}

/// What a select is built from.
#[derive(Debug, Clone, PartialEq)]
pub struct SelectSpec {
    pub options: Vec<SelectOption>,
    /// The option chosen to start with.
    pub selected: Option<usize>,
    /// What the field shows until an option is chosen.
    pub placeholder: Option<String>,
    /// The field's name for assistive technology.
    pub label: Option<String>,
    /// The field's size within its parent.
    pub size: Sizing,
    pub style: SelectStyle,
}

impl Default for SelectSpec {
    fn default() -> Self {
        SelectSpec {
            options: Vec::new(),
            selected: None,
            placeholder: None,
            label: None,
            size: FIT,
            style: SelectStyle::default(),
        }
    }
}

/// How a select looks.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SelectStyle {
    /// The field's box at rest.
    pub field: BoxStyle,
    /// The field's box under the pointer and while its list shows.
    pub field_hover: BoxStyle,
    /// The room inside the field.
    pub field_padding: Inset,
    /// The least width of the field.
    pub min_width: f32,
    pub font_size: f32,
    pub ink: Rgba,
    /// The ink of the placeholder and the chevron.
    pub quiet: Rgba,
    /// The panel the options sit in.
    pub panel: BoxStyle,
    pub shadow: Option<Shadow>,
    /// The room between the panel's edge and its options.
    pub padding: Inset,
    /// The room inside an option.
    pub item_padding: Inset,
    /// The highlighted option's box.
    pub highlight: BoxStyle,
    /// The opacity of a disabled option.
    pub disabled: f32,
    /// The greatest height of the panel; a longer list scrolls.
    pub max_height: f32,
    /// Which platform's way the select works.
    pub kind: SelectKind,
}

/// Which platform's way a [`Select`] works.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectKind {
    /// The Apple systems' pop-up button: the list opens over the field, the
    /// chosen option checked and level with the field's label, and Up and
    /// Down open it.
    PopUp,
    /// The drop-down list elsewhere: the list opens below the field, the
    /// chosen option highlighted, and Up and Down choose with it closed.
    DropDown,
}

impl SelectKind {
    /// The way of the platform the app runs on.
    pub fn native() -> Self {
        if primary_is_logo() {
            SelectKind::PopUp
        } else {
            SelectKind::DropDown
        }
    }
}

impl Default for SelectStyle {
    fn default() -> Self {
        let border = crate::Border {
            width: 1.0,
            color: ColorToken::Outline.rgba(),
        };
        SelectStyle {
            field: BoxStyle {
                border,
                ..BoxStyle::solid(ColorToken::Background.rgba()).with_radius(6.0)
            },
            field_hover: BoxStyle {
                border,
                ..BoxStyle::solid(ColorToken::Surface.rgba()).with_radius(6.0)
            },
            field_padding: Inset {
                left: 10.0,
                right: 8.0,
                top: 5.0,
                bottom: 5.0,
            },
            min_width: 120.0,
            font_size: 14.0,
            ink: ColorToken::Foreground.rgba(),
            quiet: ColorToken::Muted.rgba(),
            panel: BoxStyle {
                border: crate::Border {
                    width: 1.0,
                    color: ColorToken::Outline.rgba(),
                },
                ..BoxStyle::solid(ColorToken::Surface.rgba())
                    .with_radius(LengthToken::RadiusMedium.dp())
            },
            shadow: Some(Shadow::FLOATING),
            padding: Inset::all(5.0),
            item_padding: Inset {
                left: 8.0,
                right: 12.0,
                top: 5.0,
                bottom: 5.0,
            },
            highlight: BoxStyle::solid(ColorToken::Primary.alpha(0.14)).with_radius(5.0),
            disabled: 0.4,
            max_height: 320.0,
            kind: SelectKind::native(),
        }
    }
}

const FIT: Sizing = Sizing {
    width: Length::Fit,
    height: Length::Fit,
};

/// The select state the handlers built before it reach.
type Shared = Rc<OnceCell<Rc<SelectState>>>;

fn with(shared: &Shared, f: impl FnOnce(&SelectState)) {
    if let Some(state) = shared.get() {
        f(state);
    }
}

/// The text request of `text` in `ink` at the style's size, on one line.
pub(crate) fn line(text: &str, ink: Rgba, style: &SelectStyle) -> TextRequest {
    TextRequest {
        text: text.to_owned(),
        font_size: FontSize::Fixed(style.font_size),
        color: ink,
        soft_wrap: false,
        locale: None,
        style: TextStyle {
            max_lines: NonZeroU32::new(1),
            overflow: TextOverflow::Ellipsis,
            ..TextStyle::default()
        },
        spans: Vec::new(),
    }
}

pub(crate) fn build(
    cx: &mut BuildCx<'_>,
    select: &SelectSpec,
    cell: Option<StateId>,
    on_change: Option<Change>,
    many: Option<ManySeed>,
) -> Rc<SelectState> {
    let style = &select.style;
    let n = select.options.len();
    let many = many.map(|seed| Many::new(cx, select, seed));
    let (chosen, chosen_cell) = match cell {
        Some(cell) => {
            let held = crate::State::<i32>::from_id(cell).get(cx);
            (
                held.and_then(|i| usize::try_from(i).ok())
                    .filter(|&i| i < n),
                cell,
            )
        }
        None => {
            let chosen = select.selected.filter(|&i| i < n);
            (
                chosen,
                cx.state(StateValue::Int(chosen.map_or(-1, |i| i as i32))),
            )
        }
    };
    let shared: Shared = Rc::new(OnceCell::new());
    let open_cell = cx.state(StateValue::Bool(false));
    let hover_cell = cx.state(StateValue::Bool(false));
    let shown = |i: Option<usize>| match i {
        Some(i) => line(&select.options[i].label, style.ink, style),
        None => line(
            select.placeholder.as_deref().unwrap_or(" "),
            style.quiet,
            style,
        ),
    };
    let first = match &many {
        Some(many) => many.caption(),
        None => shown(chosen),
    };
    let mut parts = None;
    let wrapper = cx.flex(
        FlexStyle {
            axis: Axis::Column,
            align: Align::Stretch,
            size: select.size,
            ..FlexStyle::default()
        },
        |cx| {
            let mut text = None;
            let field = cx.flex(
                FlexStyle {
                    axis: Axis::Row,
                    gap: GAP,
                    padding: style.field_padding,
                    align: Align::Center,
                    justify: Justify::Start,
                    size: FIT,
                    style: style.field,
                },
                |cx| {
                    cx.flex(
                        FlexStyle {
                            axis: Axis::Column,
                            align: Align::Start,
                            size: Sizing {
                                width: Length::Fill { weight: 1.0 },
                                height: Length::Fit,
                            },
                            ..FlexStyle::default()
                        },
                        |cx| {
                            let room = style.min_width
                                - style.field_padding.left
                                - style.field_padding.right
                                - GAP
                                - GLYPH;
                            cx.leaf(LeafStyle {
                                size: Sizing::fixed(room.max(0.0), 0.0),
                                style: BoxStyle::NONE,
                            });
                            let leaf = cx.leaf(LeafStyle {
                                size: FIT,
                                style: BoxStyle::NONE,
                            });
                            let request = first.clone();
                            cx.semantics(
                                leaf,
                                Semantics::role(Role::Label).with_label(request.text.clone()),
                            );
                            cx.text_request(leaf, request);
                            text = Some(leaf.id());
                            // One unseen, flat leaf holding every label on a
                            // line of its own holds the field as wide as the
                            // widest.
                            let labels = select.options.iter().map(|o| o.label.as_str());
                            let all: Vec<&str> =
                                labels.chain(select.placeholder.as_deref()).collect();
                            if !all.is_empty() {
                                let sizer = cx.leaf(LeafStyle {
                                    size: Sizing {
                                        width: Length::Fit,
                                        height: Length::Fixed(0.0),
                                    },
                                    style: BoxStyle::NONE,
                                });
                                let mut request = line(&all.join("\n"), style.ink, style);
                                request.style.max_lines = None;
                                cx.text_request(sizer, request);
                                cx.structure(|s| {
                                    s.store.set_opacity(sizer.id(), 0.0);
                                    s.store.set_hittable(sizer.id(), false);
                                });
                            }
                        },
                    );
                    if style.kind == SelectKind::PopUp {
                        chevrons_up_down(cx, style.quiet);
                    } else {
                        chevron_down(cx, style.quiet);
                    }
                },
            );
            cx.unhit_below(field);
            let (panel, scroller, list, rows) = panel(cx, select, field, many.as_ref(), &shared);
            parts = Some((field, text.expect("built"), panel, scroller, list, rows));
        },
    );
    let (field, text, panel, scroller, list, options) = parts.expect("built");
    cx.focusable(field, true);
    let mut semantics = Semantics::role(Role::ComboBox);
    semantics.label = select.label.clone();
    if many.is_some() {
        semantics.value = Some(first.text.clone());
    }
    cx.semantics(field, semantics);
    cx.bind_semantic_state(field, move |cx| SemanticState {
        expanded: Some(matches!(cx.get(open_cell), Some(StateValue::Bool(true)))),
        ..SemanticState::default()
    });
    cx.interaction_style(
        field,
        InteractionStyle {
            resting: style.field,
            hover: style.field_hover,
            pressed: style.field_hover,
            pressed_cell: Some(open_cell),
            hover_cell: Some(hover_cell),
        },
    );
    let s = Rc::clone(&shared);
    cx.on_pointer(field, move |ev| {
        with(&s, |state| state.field_pointer(ev, hover_cell))
    });
    let s = Rc::clone(&shared);
    cx.on_key(wrapper, move |ev| with(&s, |state| state.key(ev)));
    let state = Rc::new(SelectState {
        wrapper: wrapper.id(),
        field: field.id(),
        panel: panel.id(),
        scroller,
        list,
        text,
        options,
        rows: RefCell::new(Vec::new()),
        spec: select.options.clone(),
        style: select.style,
        shared: Rc::clone(&shared),
        shown: (0..n)
            .map(|i| shown(Some(i)))
            .chain(std::iter::once(shown(None)))
            .collect(),
        chosen_cell,
        open_cell,
        chosen: Cell::new(chosen),
        lit: Cell::new(None),
        open: Cell::new(false),
        sweep: Cell::new(None),
        pressed: Cell::new(None),
        typed: RefCell::new(String::new()),
        typed_tick: Cell::new(0),
        over: many.is_none() && style.kind == SelectKind::PopUp,
        on_change,
        label: select.label.clone(),
        many,
    });
    let _ = shared.set(Rc::clone(&state));
    // The rows build the first time the list opens.
    let (rows, wrapper_id) = (Rc::clone(&state), wrapper.id());
    cx.structure(|s| {
        s.store
            .add_structure_hook(wrapper_id, [open_cell], move |s, _| rows.build_rows(s));
    });
    if cell.is_some() {
        let (shown, wrapper) = (Rc::clone(&state), wrapper.id());
        cx.structure(|s| {
            s.store
                .add_structure_hook(wrapper, [chosen_cell], move |s, _| {
                    let row = crate::State::<i32>::from_id(chosen_cell)
                        .get(s)
                        .and_then(|i| usize::try_from(i).ok())
                        .filter(|&i| i < shown.options.len());
                    shown.show(s, row, false);
                });
        });
    }
    state
}

/// Build the list's panel against `field`, its rows left for its first
/// opening: returns it, its scroll viewport, the column the rows go in and
/// the options.
fn panel(
    cx: &mut BuildCx<'_>,
    select: &SelectSpec,
    field: Handle,
    many: Option<&Many>,
    shared: &Shared,
) -> (Handle, NodeId, NodeId, Vec<Opt>) {
    let style = &select.style;
    let options = select
        .options
        .iter()
        .map(|option| Opt {
            lit: cx.state(StateValue::Bool(false)),
            enabled: option.enabled,
            key: option.label.to_lowercase(),
        })
        .collect();
    let mut scroller = None;
    let mut list = None;
    let panel = cx.flex(
        FlexStyle {
            axis: Axis::Column,
            align: Align::Stretch,
            padding: style.padding,
            size: FIT,
            style: style.panel,
            ..FlexStyle::default()
        },
        |cx| {
            let viewport = cx.scroll(
                ScrollStyle {
                    axis: Axis::Column,
                    size: FIT,
                    style: BoxStyle::NONE,
                    ..Default::default()
                },
                |cx| {
                    let column = cx.flex(
                        FlexStyle {
                            axis: Axis::Column,
                            align: Align::Stretch,
                            size: FIT,
                            ..FlexStyle::default()
                        },
                        |_| {},
                    );
                    list = Some(column.id());
                },
            );
            let room = style.max_height - style.padding.top - style.padding.bottom;
            cx.set_box_rules(
                viewport,
                BoxRules {
                    max_height: Span::dp(room.max(0.0)),
                    ..BoxRules::NONE
                },
            );
            scroller = Some(viewport.id());
        },
    );
    // Over the field, an option's label starts where the field's does.
    let offset = if style.kind == SelectKind::PopUp {
        style.field_padding.left - style.padding.left - style.item_padding.left - GLYPH - GAP
    } else {
        0.0
    };
    cx.anchored(
        panel,
        field,
        Anchoring {
            side: Side::Bottom,
            align: AnchorAlign::Start,
            match_anchor: true,
            offset,
            ..Anchoring::default()
        },
    );
    if let Some(shadow) = style.shadow {
        cx.shadow(panel, shadow);
    }
    cx.light_dismiss(panel);
    let s = Rc::clone(shared);
    cx.on_key(panel, move |ev| {
        if ev.dismissed() {
            with(&s, |state| state.close(ev));
        }
    });
    cx.set_hidden(panel, true);
    cx.focusable(panel, true);
    let role = if many.is_some() {
        Role::Group
    } else {
        Role::ListBox
    };
    let mut semantics = Semantics::role(role);
    semantics.label = select.label.clone();
    cx.semantics(panel, semantics);
    (
        panel,
        scroller.expect("built"),
        list.expect("built"),
        options,
    )
}

/// One option of the list.
struct Opt {
    /// The cell its highlighted look reads.
    lit: StateId,
    enabled: bool,
    /// Its label, lowercased, which typing matches.
    key: String,
}

/// One option's row, once the list has opened.
#[derive(Clone, Copy)]
struct Row {
    node: NodeId,
    /// Its check, over the field.
    mark: Option<NodeId>,
}

/// One option's row: a check glyph before its label over the field, a check
/// box drawing `boxed`'s state in a multi-select.
fn row(
    cx: &mut BuildCx<'_>,
    option: &SelectOption,
    style: &SelectStyle,
    lit: StateId,
    chosen: bool,
    boxed: Option<StateId>,
) -> (Row, Handle) {
    let mut mark = None;
    let node = cx.flex(
        FlexStyle {
            axis: Axis::Row,
            gap: GAP,
            padding: style.item_padding,
            align: Align::Center,
            justify: Justify::Start,
            size: Sizing {
                width: Length::Fill { weight: 1.0 },
                height: Length::Fit,
            },
            style: BoxStyle::NONE,
        },
        |cx| {
            if style.kind == SelectKind::PopUp {
                glyph_slot(cx, |cx| {
                    let glyph = check(cx, style.ink);
                    cx.set_hidden(glyph, !chosen);
                    mark = Some(glyph.id());
                });
            }
            let text = cx.leaf(LeafStyle {
                size: FIT,
                style: BoxStyle::NONE,
            });
            cx.text_request(text, line(&option.label, style.ink, style));
            if let Some(on) = boxed {
                let checked = crate::State::<bool>::from_id(on).get(cx).unwrap_or(false);
                cx.check_mark(
                    text,
                    CheckMark {
                        shape: CheckShape::Box,
                        checked,
                    },
                );
                // The box follows the cell through the label's state.
                cx.bind_semantic_state(text, move |cx| {
                    SemanticState::checked(matches!(cx.get(on), Some(StateValue::Bool(true))))
                });
            }
        },
    );
    cx.unhit_below(node);
    if !option.enabled {
        cx.structure(|s| {
            s.store.set_enabled(node.id(), false);
            s.store.set_hittable(node.id(), false);
            s.store.set_opacity(node.id(), style.disabled);
        });
    }
    cx.focusable(node, true);
    cx.interaction_style(
        node,
        InteractionStyle {
            resting: BoxStyle::NONE,
            hover: style.highlight,
            pressed: style.highlight,
            pressed_cell: None,
            hover_cell: Some(lit),
        },
    );
    let role = if boxed.is_some() {
        Role::CheckBox
    } else {
        Role::ListOption
    };
    cx.semantics(node, Semantics::role(role).with_label(option.label.clone()));
    (
        Row {
            node: node.id(),
            mark,
        },
        node,
    )
}

/// Which way a move of the highlight or the choice goes.
#[derive(Debug, Clone, Copy)]
enum Step {
    By(isize),
    First,
    Last,
}

/// A select, shared by its handlers.
pub(crate) struct SelectState {
    pub(crate) wrapper: NodeId,
    field: NodeId,
    panel: NodeId,
    scroller: NodeId,
    /// The column the rows go in.
    list: NodeId,
    /// The field's label.
    text: NodeId,
    options: Vec<Opt>,
    /// The options' rows: none until the list first opens.
    rows: RefCell<Vec<Row>>,
    /// What the rows are built from.
    spec: Vec<SelectOption>,
    style: SelectStyle,
    shared: Shared,
    /// What the field's label shows for each option, then for none.
    shown: Vec<TextRequest>,
    chosen_cell: StateId,
    open_cell: StateId,
    chosen: Cell<Option<usize>>,
    lit: Cell<Option<usize>>,
    pub(crate) open: Cell<bool>,
    /// Where the press that opened the list landed, until it lifts.
    sweep: Cell<Option<Vec2>>,
    /// The option a press landed on.
    pressed: Cell<Option<usize>>,
    typed: RefCell<String>,
    typed_tick: Cell<u32>,
    /// Whether it is a [`SelectKind::PopUp`].
    over: bool,
    on_change: Option<Change>,
    /// The field's name.
    label: Option<String>,
    /// What a multi-select chooses.
    pub(crate) many: Option<Many>,
}

impl SelectState {
    pub(crate) fn open(&self, ev: &mut EventCx<'_>, sweep: Option<Vec2>) {
        if self.open.replace(true) {
            return;
        }
        ev.set_hidden(self.panel, false);
        ev.set(self.open_cell, StateValue::Bool(true));
        ev.request_focus(self.panel);
        self.sweep.set(sweep);
        // A first opening places the list once its rows are built.
        if self.rows.borrow().is_empty() && !self.options.is_empty() {
            return;
        }
        ev.anchor_over(self.panel, self.over_row());
        let start = self.start();
        self.light(ev, start);
    }

    /// The row the list opens level with the field over: the chosen one.
    fn over_row(&self) -> Option<NodeId> {
        let chosen = self.chosen.get().filter(|_| self.over)?;
        self.node(chosen)
    }

    /// The option the list opens highlighted.
    fn start(&self) -> Option<usize> {
        let chosen = match &self.many {
            Some(many) => many.first(),
            None => self.chosen.get(),
        };
        chosen
            .filter(|&i| self.options[i].enabled)
            .or_else(|| self.end(Step::First))
    }

    /// Option `i`'s row, once built.
    fn node(&self, i: usize) -> Option<NodeId> {
        self.rows.borrow().get(i).map(|r| r.node)
    }

    /// Builds the rows when the list opens for the first time, then places
    /// it and highlights its start, as an opening with rows does.
    fn build_rows(&self, s: &mut StructureCx<'_>) {
        if !self.open.get() || !self.rows.borrow().is_empty() || self.options.is_empty() {
            return;
        }
        let n = self.spec.len();
        let mut rows = Vec::with_capacity(n);
        {
            let mut cx = BuildCx::with_parent(s.store, s.states, s.bindings, self.list);
            for (i, option) in self.spec.iter().enumerate() {
                let boxed = self.many.as_ref().map(|m| m.on[i]);
                let chosen = self.chosen.get() == Some(i);
                let lit = self.options[i].lit;
                let (built, node) = row(&mut cx, option, &self.style, lit, chosen, boxed);
                let shared = Rc::clone(&self.shared);
                cx.on_pointer(node, move |ev| {
                    with(&shared, |state| state.row_pointer(ev, i))
                });
                let position = Some((i as u32 + 1, n as u32));
                let chosen_cell = self.chosen_cell;
                match boxed {
                    Some(on) => cx.bind_semantic_state(node, move |cx| SemanticState {
                        position,
                        ..SemanticState::checked(matches!(cx.get(on), Some(StateValue::Bool(true))))
                    }),
                    None => cx.bind_semantic_state(node, move |cx| SemanticState {
                        selected: Some(matches!(
                            cx.get(chosen_cell),
                            Some(StateValue::Int(c)) if c == i as i32
                        )),
                        position,
                        ..SemanticState::default()
                    }),
                };
                rows.push(built);
            }
        }
        s.store.mark_dirty(
            self.list,
            DirtyClass::MEASURE | DirtyClass::LAYOUT | DirtyClass::PAINT | DirtyClass::SEMANTICS,
        );
        *self.rows.borrow_mut() = rows;
        s.store.set_anchor_over(self.panel, self.over_row());
        let start = self.start();
        self.lit.set(start);
        if let Some(r) = start {
            s.states.set(self.options[r].lit, StateValue::Bool(true));
            if let Some(node) = self.node(r) {
                s.store.set_focused(Some(node));
                s.scroll_into_view(node);
            }
        }
    }

    pub(crate) fn close(&self, ev: &mut EventCx<'_>) {
        if !self.open.replace(false) {
            return;
        }
        self.light(ev, None);
        ev.set_hidden(self.panel, true);
        ev.set(self.open_cell, StateValue::Bool(false));
        self.sweep.set(None);
        self.pressed.set(None);
        self.typed.borrow_mut().clear();
        ev.request_focus(self.field);
    }

    /// Highlight option `row`, or none; the focus follows it, so assistive
    /// technology reads the option.
    fn light(&self, ev: &mut EventCx<'_>, row: Option<usize>) {
        let was = self.lit.replace(row);
        if was == row {
            return;
        }
        if let Some(r) = was {
            ev.set(self.options[r].lit, StateValue::Bool(false));
        }
        if let Some(r) = row {
            ev.set(self.options[r].lit, StateValue::Bool(true));
            if let Some(node) = self.node(r) {
                ev.request_focus(node);
                ev.scroll_into_view(node);
            }
        }
    }

    /// Make option `row`, or none, the chosen one; the user's choice of
    /// another tells `on_change`.
    fn choose(&self, ev: &mut EventCx<'_>, row: Option<usize>, by_user: bool) {
        if !self.show(ev, row, true) {
            return;
        }
        if by_user && let (Some(row), Some(change)) = (row, &self.on_change) {
            (change.borrow_mut())(ev, row);
        }
    }

    /// Show option `row`, or none, as the chosen one, writing its cell when
    /// `write` says (not when the write came from it); whether it changed.
    fn show(&self, w: &mut dyn PartWrites, row: Option<usize>, write: bool) -> bool {
        let was = self.chosen.replace(row);
        if was == row {
            return false;
        }
        for (r, on) in [(was, false), (row, true)] {
            let mark = r.and_then(|r| self.rows.borrow().get(r).and_then(|row| row.mark));
            if let Some(mark) = mark {
                w.set_hidden(mark, !on);
            }
        }
        if write {
            w.set(
                self.chosen_cell,
                StateValue::Int(row.map_or(-1, |r| r as i32)),
            );
        }
        let shown = row.unwrap_or(self.options.len());
        w.set_text(self.text, self.shown[shown].clone());
        true
    }

    /// Show a multi-select's choice: the field's caption and its value.
    pub(crate) fn show_many(&self, w: &mut dyn PartWrites) {
        let Some(many) = &self.many else { return };
        let caption = many.caption();
        let mut semantics = Semantics::role(Role::ComboBox);
        semantics.label = self.label.clone();
        semantics.value = Some(caption.text.clone());
        w.set_semantics(self.field, semantics);
        w.set_semantics(
            self.text,
            Semantics::role(Role::Label).with_label(caption.text.clone()),
        );
        w.set_text(self.text, caption);
    }

    /// Choose option `row` and close the list; in a multi-select, flip it
    /// and keep the list open.
    fn pick(&self, ev: &mut EventCx<'_>, row: usize) {
        if !self.options[row].enabled {
            return;
        }
        if let Some(many) = &self.many {
            many.flip(ev, row);
            self.show_many(ev);
            many.tell(ev);
            return;
        }
        self.close(ev);
        self.choose(ev, Some(row), true);
    }

    /// The first or last enabled option.
    fn end(&self, step: Step) -> Option<usize> {
        let enabled = |&r: &usize| self.options[r].enabled;
        match step {
            Step::Last => (0..self.options.len()).rev().find(enabled),
            _ => (0..self.options.len()).find(enabled),
        }
    }

    /// The enabled option `step` goes to from `from`, stopping at the ends:
    /// the nearest enabled one at or past the place it lands, else before it.
    fn step(&self, from: Option<usize>, step: Step) -> Option<usize> {
        let n = self.options.len() as isize;
        let by = match step {
            Step::By(by) => by,
            _ => return self.end(step),
        };
        let Some(from) = from else {
            return self.end(if by > 0 { Step::First } else { Step::Last });
        };
        let to = (from as isize + by).clamp(0, n - 1);
        let enabled = |r: isize| self.options[r as usize].enabled;
        let ahead = if by > 0 {
            (to..n).find(|&r| enabled(r))
        } else {
            (0..=to).rev().find(|&r| enabled(r))
        };
        let back = || {
            if by > 0 {
                (from as isize..to).rev().find(|&r| enabled(r))
            } else {
                (to + 1..=from as isize).find(|&r| enabled(r))
            }
        };
        ahead.or_else(back).map(|r| r as usize)
    }

    /// How many options a page of the list holds.
    fn page(&self, ev: &EventCx<'_>) -> isize {
        let view = ev.rect_of(self.scroller).map_or(0.0, |r| r.h);
        let row = self
            .node(0)
            .and_then(|node| ev.rect_of(node))
            .map_or(0.0, |r| r.h);
        if row <= 0.0 {
            return 1;
        }
        ((view / row).floor() as isize - 1).max(1)
    }

    /// Whether the focus is on the open list: its panel or an option.
    fn in_list(&self, ev: &EventCx<'_>) -> bool {
        ev.focused()
            .is_some_and(|f| f == self.panel || self.rows.borrow().iter().any(|r| r.node == f))
    }

    fn field_pointer(&self, ev: &mut EventCx<'_>, hover: StateId) {
        if ev.phase() == DispatchPhase::Capture {
            return;
        }
        let Some(p) = ev.pointer().copied() else {
            return;
        };
        match p.phase {
            PointerPhase::Enter | PointerPhase::Leave => {
                ev.set(hover, StateValue::Bool(p.phase == PointerPhase::Enter));
            }
            PointerPhase::Down if p.buttons.contains(PointerButtons::PRIMARY) => {
                if self.open.get() {
                    self.close(ev);
                } else {
                    self.open(ev, Some(Vec2::new(p.x, p.y)));
                }
            }
            PointerPhase::Up => self.sweep.set(None),
            _ => {}
        }
    }

    fn row_pointer(&self, ev: &mut EventCx<'_>, row: usize) {
        if ev.phase() == DispatchPhase::Capture {
            return;
        }
        let Some(p) = ev.pointer().copied() else {
            return;
        };
        match p.phase {
            PointerPhase::Move | PointerPhase::Enter if self.lit.get() != Some(row) => {
                self.light(ev, Some(row));
            }
            PointerPhase::Down if p.buttons.contains(PointerButtons::PRIMARY) => {
                self.pressed.set(Some(row));
            }
            PointerPhase::Up if p.buttons.contains(PointerButtons::PRIMARY) => {
                let here = self.pressed.take() == Some(row);
                let swept = self
                    .sweep
                    .take()
                    .is_some_and(|o| (o.x - p.x).hypot(o.y - p.y) > SWEEP_SLOP);
                if here || swept {
                    self.pick(ev, row);
                }
            }
            _ => {}
        }
    }

    /// A key-handler dispatch on the select: a key or text from the field
    /// or the open list, or a wake.
    fn key(&self, ev: &mut EventCx<'_>) {
        if let Some(token) = ev.woken() {
            if token == self.typed_tick.get() {
                self.typed.borrow_mut().clear();
            }
            return;
        }
        let open = self.open.get();
        let ours = if open {
            self.in_list(ev)
        } else {
            ev.focused() == Some(self.field)
        };
        if !ours {
            return;
        }
        if let Some(ImeEvent::Commit { text }) = ev.ime() {
            let text = text.clone();
            if self.type_ahead(ev, &text) {
                ev.stop_propagation();
            }
            return;
        }
        let Some(k) = ev.key().copied() else {
            return;
        };
        let taken = if open {
            self.open_key(ev, k)
        } else {
            self.closed_key(ev, k)
        };
        if taken {
            ev.stop_propagation();
        }
    }

    fn open_key(&self, ev: &mut EventCx<'_>, k: KeyEvent) -> bool {
        let alt = k.modifiers.alt;
        let step = match k.key {
            Key::Up | Key::Down if alt => None,
            Key::Up => Some(Step::By(-1)),
            Key::Down => Some(Step::By(1)),
            Key::Home => Some(Step::First),
            Key::End => Some(Step::Last),
            Key::PageUp => Some(Step::By(-self.page(ev))),
            Key::PageDown => Some(Step::By(self.page(ev))),
            _ => None,
        };
        let taken = step.is_some()
            || matches!(
                k.key,
                Key::Up | Key::Down | Key::Enter | Key::Space | Key::Escape | Key::Tab | Key::F4
            );
        if !taken || !k.pressed {
            return taken;
        }
        if let Some(step) = step {
            let to = self.step(self.lit.get(), step);
            if to.is_some() {
                self.light(ev, to);
            }
            return true;
        }
        match k.key {
            // Mid-word, a space is typed.
            Key::Space if !self.typed.borrow().is_empty() => {}
            // A multi-select flips with Enter and Space, and closes with the
            // others.
            Key::Up | Key::Down | Key::F4 if self.many.is_some() => self.close(ev),
            Key::Enter | Key::Space | Key::Up | Key::Down | Key::F4 if !k.repeat => {
                match self.lit.get() {
                    Some(row) => self.pick(ev, row),
                    None => self.close(ev),
                }
            }
            Key::Escape | Key::Tab => self.close(ev),
            _ => {}
        }
        true
    }

    fn closed_key(&self, ev: &mut EventCx<'_>, k: KeyEvent) -> bool {
        let alt = k.modifiers.alt;
        let opens = match k.key {
            Key::Space => self.typed.borrow().is_empty(),
            Key::Up | Key::Down => alt || self.over || self.many.is_some(),
            Key::F4 => !self.over,
            _ => false,
        };
        if opens {
            if k.pressed && !k.repeat {
                self.open(ev, None);
            }
            return true;
        }
        if self.over || self.many.is_some() {
            return k.key == Key::Space;
        }
        let step = match k.key {
            Key::Up => Step::By(-1),
            Key::Down => Step::By(1),
            Key::Home => Step::First,
            Key::End => Step::Last,
            Key::Space => return true,
            _ => return false,
        };
        if k.pressed {
            let to = self.step(self.chosen.get(), step);
            if to.is_some() {
                self.choose(ev, to, true);
            }
        }
        true
    }

    /// Go to the next option whose label starts with what was typed in the
    /// last second: highlight it in the open list, choose it in the closed
    /// one. Whether the text was taken.
    fn type_ahead(&self, ev: &mut EventCx<'_>, text: &str) -> bool {
        // A closed multi-select chooses nothing by typing.
        if self.many.is_some() && !self.open.get() {
            return false;
        }
        let typed = {
            let mut typed = self.typed.borrow_mut();
            // A space starts nothing.
            if typed.is_empty() && text.trim().is_empty() {
                return false;
            }
            typed.extend(text.chars().flat_map(char::to_lowercase));
            typed.clone()
        };
        let tick = self.typed_tick.get().wrapping_add(1);
        self.typed_tick.set(tick);
        ev.wake_after(self.wrapper, TYPE_AHEAD, tick);
        let n = self.options.len();
        // One letter again and again steps through the options it starts.
        let mut chars = typed.chars();
        let first = chars.next();
        let repeated = first.is_some_and(|c| chars.all(|d| d == c));
        let prefix = if repeated {
            &typed[..first.map_or(0, char::len_utf8)]
        } else {
            &typed[..]
        };
        let at = if self.open.get() {
            self.lit.get()
        } else {
            self.chosen.get()
        };
        // A new search, or one letter again, starts past where it is; a
        // longer prefix may stay on it.
        let fresh = typed.len() == text.len();
        let from = match at {
            Some(r) if repeated || fresh => r + 1,
            Some(r) => r,
            None => 0,
        };
        let hit = (0..n)
            .map(|k| (from + k) % n.max(1))
            .find(|&r| self.options[r].enabled && self.options[r].key.starts_with(prefix));
        if hit.is_some() {
            if self.open.get() {
                self.light(ev, hit);
            } else {
                self.choose(ev, hit, true);
            }
        }
        true
    }
}

/// A built select: what its handlers and the handles onto it share.
#[derive(Clone)]
pub struct SelectParts(Rc<SelectState>);

impl SelectParts {
    /// Builds a select from `spec` into `cx`. Its choice lives in int cell
    /// `cell` when one is given (the chosen index, `-1` for none), which a
    /// write from elsewhere shows without `on_change`; else in a cell of its
    /// own. A user's choice writes the cell and tells `on_change`.
    pub fn build(
        cx: &mut BuildCx<'_>,
        spec: &SelectSpec,
        cell: Option<StateId>,
        on_change: Option<Change>,
    ) -> SelectParts {
        SelectParts(build(cx, spec, cell, on_change, None))
    }

    /// The node holding the field and its list.
    pub fn root(&self) -> NodeId {
        self.0.wrapper
    }

    /// The chosen option's index.
    pub fn selected(&self) -> Option<usize> {
        self.0.chosen.get()
    }

    /// Choose option `index`, or none, without telling `on_change`.
    pub fn select(&self, w: &mut dyn PartWrites, index: Option<usize>) {
        let index = index.filter(|&i| i < self.0.options.len());
        self.0.show(w, index, true);
    }

    /// Open the list.
    pub fn open(&self, ev: &mut EventCx<'_>) {
        self.0.open(ev, None);
    }

    /// Close the list unchanged.
    pub fn close(&self, ev: &mut EventCx<'_>) {
        self.0.close(ev);
    }

    /// Whether the list shows.
    pub fn is_open(&self) -> bool {
        self.0.open.get()
    }
}
