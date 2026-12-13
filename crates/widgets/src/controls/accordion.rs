//! The [`Accordion`] control — stacked sections, each a header that shows
//! or hides its body.
//!
//! Each header is a focusable button announcing whether its section is
//! expanded, its chevron turning as it opens. A press, Enter or Space flips
//! its section; Up and Down move between headers, Home and End to the first
//! and last. By default one section is open at a time — opening one shuts
//! the others — and [`Accordion::multiple`] lets any number stay open. Each
//! section's open state is a `Bool` cell: a flip hides or shows its body and
//! turns its chevron through a structure hook, nothing rebuilt.
//!
//! ```
//! use viso_widgets::{accordion, label};
//! use viso_ui::{SemanticProjector, BuildCx, BindingTable, Component, NodeStore, StateStore, TextEdits, VirtualLists};
//!
//! let faq = accordion()
//!     .section("Shipping", label("Two to five days."))
//!     .section("Returns", label("Thirty days, no questions."))
//!     .open(0);
//!
//! let mut store = NodeStore::new();
//! let mut states = StateStore::new();
//! let mut bindings = BindingTable::new();
//! let mut lists = VirtualLists::new();
//! let mut text_edits = TextEdits::new();
//! let mut projectors = SemanticProjector::new();
//! let mut cx = BuildCx::with_reactive(&mut store, &mut states, &mut bindings, &mut lists, &mut text_edits, &mut projectors);
//! faq.build(&mut cx);
//! ```

use std::cell::RefCell;
use std::rc::Rc;

use viso_ui::{
    Align, Axis, BoxStyle, BuildCx, CheckMark, CheckShape, ColorToken, Component, EventCx,
    FlexStyle, Inset, Justify, Key, Length, NodeId, Rgba, Role, SemanticState, Semantics, Sizing,
    StateId, StateValue,
};

use super::pressable::{action, on_press_keys, pressed_key};
use crate::text::label;

/// A section's open-state callback: its index and whether it is now open.
type OnToggle = Rc<RefCell<Option<Box<dyn FnMut(&mut EventCx<'_>, usize, bool)>>>>;

/// The look of an [`Accordion`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AccordionStyle {
    /// Its own size request. Defaults to filling its width, fitting its height.
    pub size: Sizing,
    /// The headers' text and chevrons.
    pub ink: Rgba,
    /// The headers' text size.
    pub font_size: f32,
    /// Each header's box at rest.
    pub header: BoxStyle,
    /// The room round each body.
    pub body_padding: Inset,
    /// The line between sections.
    pub divider: Rgba,
}

impl Default for AccordionStyle {
    fn default() -> Self {
        AccordionStyle {
            size: Sizing {
                width: Length::fill(),
                height: Length::Fit,
            },
            ink: ColorToken::Foreground.rgba(),
            font_size: 15.0,
            header: BoxStyle::NONE,
            body_padding: Inset {
                left: 12.0,
                top: 4.0,
                right: 12.0,
                bottom: 12.0,
            },
            divider: ColorToken::Foreground.alpha(0.12),
        }
    }
}

struct Section {
    title: String,
    body: Box<dyn Component>,
    open: bool,
}

/// Stacked sections each shown or hidden by its header. See the
/// [module docs](self).
pub struct Accordion {
    sections: Vec<Section>,
    multiple: bool,
    style: AccordionStyle,
    on_toggle: OnToggle,
}

/// An accordion with no sections yet.
pub fn accordion() -> Accordion {
    Accordion {
        sections: Vec::new(),
        multiple: false,
        style: AccordionStyle::default(),
        on_toggle: Rc::new(RefCell::new(None)),
    }
}

impl Accordion {
    /// Add a section titled `title` showing `body` while open.
    pub fn section(mut self, title: impl Into<String>, body: impl Component + 'static) -> Self {
        self.sections.push(Section {
            title: title.into(),
            body: Box::new(body),
            open: false,
        });
        self
    }

    /// Start with section `index` open.
    pub fn open(mut self, index: usize) -> Self {
        if !self.multiple {
            for s in &mut self.sections {
                s.open = false;
            }
        }
        if let Some(s) = self.sections.get_mut(index) {
            s.open = true;
        }
        self
    }

    /// Let any number of sections be open at once (defaults to one).
    pub fn multiple(mut self, multiple: bool) -> Self {
        self.multiple = multiple;
        self
    }

    /// Call `handler` with a section's index and whether it is now open, each
    /// time one opens or shuts.
    pub fn on_toggle(self, handler: impl FnMut(&mut EventCx<'_>, usize, bool) + 'static) -> Self {
        *self.on_toggle.borrow_mut() = Some(Box::new(handler));
        self
    }

    /// Replace the whole [`AccordionStyle`].
    pub fn style(mut self, style: AccordionStyle) -> Self {
        self.style = style;
        self
    }
}

/// What the headers share: each section's cell and header, for moving the
/// focus and shutting the others.
struct Parts {
    cells: Vec<StateId>,
    headers: Vec<NodeId>,
    multiple: bool,
    on_toggle: OnToggle,
}

impl Parts {
    fn flip(&self, ev: &mut EventCx<'_>, at: usize) {
        let open = !matches!(ev.get(self.cells[at]), Some(StateValue::Bool(true)));
        if open && !self.multiple {
            for (i, &cell) in self.cells.iter().enumerate() {
                if i != at && matches!(ev.get(cell), Some(StateValue::Bool(true))) {
                    ev.set(cell, StateValue::Bool(false));
                    self.report(ev, i, false);
                }
            }
        }
        ev.set(self.cells[at], StateValue::Bool(open));
        self.report(ev, at, open);
    }

    fn report(&self, ev: &mut EventCx<'_>, at: usize, open: bool) {
        if let Some(f) = self.on_toggle.borrow_mut().as_mut() {
            f(ev, at, open);
        }
    }

    /// Moves the focus for the arrow keys, Home and End; whether it did.
    fn travel(&self, ev: &mut EventCx<'_>, at: usize, key: Key) -> bool {
        let last = self.headers.len().saturating_sub(1);
        let to = match key {
            Key::Down => (at + 1).min(last),
            Key::Up => at.saturating_sub(1),
            Key::Home => 0,
            Key::End => last,
            _ => return false,
        };
        ev.stop_propagation();
        ev.request_focus(self.headers[to]);
        true
    }
}

impl Component for Accordion {
    fn build(&self, cx: &mut BuildCx<'_>) {
        let style = self.style;
        let cells: Vec<StateId> = self
            .sections
            .iter()
            .map(|s| cx.state(StateValue::Bool(s.open)))
            .collect();
        let mut built = Vec::with_capacity(self.sections.len());
        let root = cx.flex(
            FlexStyle {
                axis: Axis::Column,
                gap: 0.0,
                padding: Inset::all(0.0),
                align: Align::Stretch,
                justify: Justify::Start,
                size: style.size,
                style: BoxStyle::NONE,
            },
            |cx| {
                for (i, section) in self.sections.iter().enumerate() {
                    if i > 0 {
                        cx.leaf(viso_ui::LeafStyle {
                            size: Sizing {
                                width: Length::fill(),
                                height: Length::Fixed(1.0),
                            },
                            style: BoxStyle::solid(style.divider),
                        });
                    }
                    let mut chevron = None;
                    let header = cx.flex(
                        FlexStyle {
                            axis: Axis::Row,
                            gap: 8.0,
                            padding: Inset::all(12.0),
                            align: Align::Center,
                            justify: Justify::Start,
                            size: Sizing {
                                width: Length::fill(),
                                height: Length::Fit,
                            },
                            style: style.header,
                        },
                        |cx| {
                            label(section.title.as_str())
                                .font_size(style.font_size)
                                .color(style.ink)
                                .size(Sizing {
                                    width: Length::fill(),
                                    height: Length::Fit,
                                })
                                .build(cx);
                            let c = cx.leaf(viso_ui::LeafStyle {
                                size: Sizing::fixed(16.0, 16.0),
                                style: BoxStyle::NONE,
                            });
                            chevron = Some(c);
                        },
                    );
                    let body = cx.flex(
                        FlexStyle {
                            axis: Axis::Column,
                            gap: 0.0,
                            padding: style.body_padding,
                            align: Align::Stretch,
                            justify: Justify::Start,
                            size: Sizing {
                                width: Length::fill(),
                                height: Length::Fit,
                            },
                            style: BoxStyle::NONE,
                        },
                        |cx| section.body.build(cx),
                    );
                    cx.set_hidden(body, !section.open);
                    cx.semantics(
                        header,
                        Semantics::role(Role::Button).with_label(section.title.as_str()),
                    );
                    let chevron = chevron.expect("built");
                    cx.check_mark(
                        chevron,
                        CheckMark {
                            shape: CheckShape::Chevron,
                            checked: section.open,
                        },
                    );
                    built.push((header, chevron.id(), body.id()));
                }
            },
        );
        cx.semantics(root, Semantics::role(Role::Group));
        let parts = Rc::new(Parts {
            cells: cells.clone(),
            headers: built.iter().map(|b| b.0.id()).collect(),
            multiple: self.multiple,
            on_toggle: Rc::clone(&self.on_toggle),
        });
        let count = built.len() as u32;
        for (i, &(header, chevron, body)) in built.iter().enumerate() {
            let cell = cells[i];
            cx.bind_semantic_state(header, move |cx| SemanticState {
                expanded: Some(matches!(cx.get(cell), Some(StateValue::Bool(true)))),
                position: Some((i as u32 + 1, count)),
                ..SemanticState::default()
            });
            cx.structure(|s| {
                s.store.add_structure_hook(root.id(), [cell], move |s, _| {
                    let open = matches!(s.states.get(cell), Some(StateValue::Bool(true)));
                    s.store.set_hidden(body, !open);
                    s.store.set_check_mark(
                        chevron,
                        Some(CheckMark {
                            shape: CheckShape::Chevron,
                            checked: open,
                        }),
                    );
                });
            });
            let p = Rc::clone(&parts);
            let keys = Rc::clone(&parts);
            on_press_keys(
                cx,
                header,
                action(move |ev| p.flip(ev, i)),
                None,
                move |ev| pressed_key(ev).is_some_and(|key| keys.travel(ev, i, key)),
            );
        }
    }
}
