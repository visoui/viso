//! The [`PropertyInspector`] control — named properties in groups, each
//! edited by the control its kind takes.
//!
//! Each row is a name beside its editor: a toggle for a flag, a number field
//! for a number (within its range, by its step), a text field for text, a
//! select for one of several choices, a swatch for a color that opens a color
//! picker in a popover. Groups have headings. Every edit fires `on_change`
//! with the property's key and its new [`PropertyValue`]; the editors keep
//! their own state, so an edit repaints its own control alone. Each editor is
//! labelled by its row's name.
//!
//! ```
//! use viso_widgets::{property_inspector, PropertyValue};
//! use viso_ui::{SemanticProjector, BuildCx, BindingTable, Component, NodeStore, StateStore, TextEdits, VirtualLists};
//!
//! let inspector = property_inspector()
//!     .group("Layout")
//!     .property("width", "Width", PropertyValue::number(240.0, 0.0, 2000.0, 1.0))
//!     .property("wrap", "Wrap", PropertyValue::Bool(true))
//!     .group("Text")
//!     .property("title", "Title", PropertyValue::Text("Hello".into()))
//!     .on_change(|_ev, key, value| {
//!         let _ = (key, value);
//!     });
//!
//! let mut store = NodeStore::new();
//! let mut states = StateStore::new();
//! let mut bindings = BindingTable::new();
//! let mut lists = VirtualLists::new();
//! let mut text_edits = TextEdits::new();
//! let mut projectors = SemanticProjector::new();
//! let mut cx = BuildCx::with_reactive(&mut store, &mut states, &mut bindings, &mut lists, &mut text_edits, &mut projectors);
//! inspector.build(&mut cx);
//! ```

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use viso_ui::{
    Align, Axis, BoxStyle, BuildCx, ColorToken, Component, EventCx, FlexStyle, Inset, Justify,
    LeafStyle, Length, NodeId, Rgba, Role, Semantics, Sizing, StateValue,
};

use super::color_picker::color_picker;
use super::number_field::number_field;
use super::popup::{PopupHandle, popover};
use super::pressable::{action, on_press_keys, outlined, stack};
use super::select::{select, select_option};
use super::text_input::text_input;
use super::toggle::toggle;
use crate::text::label;

type OnChange = Rc<RefCell<Option<Box<dyn FnMut(&mut EventCx<'_>, &str, &PropertyValue)>>>>;

/// A property's value, which picks its editor.
#[derive(Debug, Clone, PartialEq)]
pub enum PropertyValue {
    /// A flag, edited by a toggle with no caption of its own.
    Bool(bool),
    /// A number within `min..=max`, stepped by `step`, edited by a number
    /// field.
    Number {
        value: f64,
        min: f64,
        max: f64,
        step: f64,
    },
    /// Text, edited by a text field.
    Text(String),
    /// One of `options`, edited by a select.
    Choice { options: Vec<String>, chosen: usize },
    /// A color, edited by a color picker its swatch opens.
    Color(Rgba),
}

impl PropertyValue {
    /// A number within `min..=max`, stepped by `step`.
    pub fn number(value: f64, min: f64, max: f64, step: f64) -> Self {
        PropertyValue::Number {
            value,
            min,
            max,
            step,
        }
    }

    /// One of `options`, `chosen` first.
    pub fn choice<S: Into<String>>(options: impl IntoIterator<Item = S>, chosen: usize) -> Self {
        PropertyValue::Choice {
            options: options.into_iter().map(Into::into).collect(),
            chosen,
        }
    }
}

enum Entry {
    Group(String),
    Property {
        key: Rc<str>,
        name: String,
        value: PropertyValue,
    },
}

/// Named properties in groups. See the [module docs](self).
pub struct PropertyInspector {
    entries: Vec<Entry>,
    name_width: f32,
    on_change: OnChange,
}

/// An inspector with no properties yet.
pub fn property_inspector() -> PropertyInspector {
    PropertyInspector {
        entries: Vec::new(),
        name_width: 120.0,
        on_change: Rc::new(RefCell::new(None)),
    }
}

impl PropertyInspector {
    /// Start a group headed `title`.
    pub fn group(mut self, title: impl Into<String>) -> Self {
        self.entries.push(Entry::Group(title.into()));
        self
    }

    /// Add the property `key`, shown as `name`, holding `value`.
    pub fn property(
        mut self,
        key: impl Into<String>,
        name: impl Into<String>,
        value: PropertyValue,
    ) -> Self {
        self.entries.push(Entry::Property {
            key: key.into().into(),
            name: name.into(),
            value,
        });
        self
    }

    /// Set the width of the names' column (defaults to 120).
    pub fn name_width(mut self, width: f32) -> Self {
        self.name_width = width;
        self
    }

    /// Call `handler` with a property's key and new value on each edit.
    pub fn on_change(
        self,
        handler: impl FnMut(&mut EventCx<'_>, &str, &PropertyValue) + 'static,
    ) -> Self {
        *self.on_change.borrow_mut() = Some(Box::new(handler));
        self
    }
}

/// Reports `value` for `key` through `on_change`.
fn report(on_change: &OnChange, ev: &mut EventCx<'_>, key: &str, value: PropertyValue) {
    if let Some(f) = on_change.borrow_mut().as_mut() {
        f(ev, key, &value);
    }
}

impl Component for PropertyInspector {
    fn build(&self, cx: &mut BuildCx<'_>) {
        let fill_width = Sizing {
            width: Length::fill(),
            height: Length::Fit,
        };
        let root = cx.flex(
            FlexStyle {
                axis: Axis::Column,
                gap: 6.0,
                padding: Inset::all(8.0),
                align: Align::Stretch,
                justify: Justify::Start,
                size: fill_width,
                style: BoxStyle::NONE,
            },
            |cx| {
                for entry in &self.entries {
                    match entry {
                        Entry::Group(title) => {
                            let h = label(title.as_str())
                                .font_size(12.0)
                                .weight(viso_ui::FontWeight(600))
                                .color(ColorToken::Foreground.alpha(0.6))
                                .build_node(cx);
                            let mut sem = Semantics::role(Role::Heading).with_label(title.as_str());
                            sem.heading_level = Some(3);
                            cx.semantics(h, sem);
                        }
                        Entry::Property { key, name, value } => {
                            cx.flex(
                                FlexStyle {
                                    size: fill_width,
                                    ..stack(Axis::Row, 8.0, Align::Center)
                                },
                                |cx| {
                                    label(name.as_str())
                                        .font_size(13.0)
                                        .size(Sizing {
                                            width: Length::Fixed(self.name_width),
                                            height: Length::Fit,
                                        })
                                        .ellipsis()
                                        .build(cx);
                                    self.editor(cx, key, name, value);
                                },
                            );
                        }
                    }
                }
            },
        );
        cx.semantics(root, Semantics::role(Role::Group).with_label("Properties"));
    }
}

impl PropertyInspector {
    fn editor(&self, cx: &mut BuildCx<'_>, key: &Rc<str>, name: &str, value: &PropertyValue) {
        let (k, c) = (Rc::clone(key), Rc::clone(&self.on_change));
        match value {
            PropertyValue::Bool(on) => {
                toggle(name)
                    .caption_hidden()
                    .on(*on)
                    .on_change(move |ev, on| report(&c, ev, &k, PropertyValue::Bool(on)))
                    .build(cx);
            }
            &PropertyValue::Number {
                value,
                min,
                max,
                step,
            } => {
                number_field(name)
                    .value(value)
                    .range(min, max)
                    .step(step)
                    .on_change(move |ev, value| {
                        report(
                            &c,
                            ev,
                            &k,
                            PropertyValue::Number {
                                value,
                                min,
                                max,
                                step,
                            },
                        )
                    })
                    .build(cx);
            }
            PropertyValue::Text(text) => {
                text_input(name)
                    .value(text.as_str())
                    .size(Sizing {
                        width: Length::fill(),
                        height: Length::Fit,
                    })
                    .on_change(move |ev, text| {
                        report(&c, ev, &k, PropertyValue::Text(text.to_owned()))
                    })
                    .build(cx);
            }
            PropertyValue::Choice { options, chosen } => {
                let names: Rc<[String]> = options.clone().into();
                select(options.iter().map(|o| select_option(o.as_str())))
                    .selected(*chosen)
                    .on_change(move |ev, chosen| {
                        report(
                            &c,
                            ev,
                            &k,
                            PropertyValue::Choice {
                                options: names.to_vec(),
                                chosen,
                            },
                        )
                    })
                    .build(cx);
            }
            &PropertyValue::Color(color) => {
                color_well(cx, name, color, move |ev, color| {
                    report(&c, ev, &k, PropertyValue::Color(color))
                });
            }
        }
    }
}

/// A swatch of `color` that opens a picker of it in a popover below, the
/// swatch showing each colour picked; `on_change` hears each.
fn color_well(
    cx: &mut BuildCx<'_>,
    name: &str,
    color: Rgba,
    on_change: impl FnMut(&mut EventCx<'_>, Rgba) + 'static,
) {
    let revision = cx.state(StateValue::Int(0));
    let shown = Rc::new(Cell::new(color));
    let handle: PopupHandle = cx.handle();
    let swatch: Rc<Cell<Option<NodeId>>> = Rc::new(Cell::new(None));
    let on_change = Rc::new(RefCell::new(on_change));
    let (s, named) = (Rc::clone(&swatch), name.to_owned());
    let (picker, now) = (name.to_owned(), Rc::clone(&shown));
    popover()
        .handle(handle)
        .anchor(move |cx| {
            let node = cx.leaf(LeafStyle {
                size: Sizing::fixed(44.0, 24.0),
                style: outlined(color, 6.0, 1.0, ColorToken::Foreground.alpha(0.25)),
            });
            on_press_keys(cx, node, action(move |ev| handle.toggle(ev)), None, |_| {
                false
            });
            cx.semantics(node, well_semantics(&named, color));
            s.set(Some(node.id()));
        })
        .content(move |cx| {
            let (f, now) = (Rc::clone(&on_change), Rc::clone(&now));
            color_picker(picker.as_str())
                .value(color)
                .on_change(move |ev, color| {
                    now.set(color);
                    let rev = match ev.get(revision) {
                        Some(StateValue::Int(n)) => n,
                        _ => 0,
                    };
                    ev.set(revision, StateValue::Int(rev.wrapping_add(1)));
                    (f.borrow_mut())(ev, color);
                })
                .build(cx);
        })
        .build(cx);
    let Some(node) = swatch.get() else {
        return;
    };
    let name = name.to_owned();
    cx.structure(|s| {
        s.store.add_structure_hook(node, [revision], move |s, _| {
            let color = shown.get();
            s.store.set_fill(node, color);
            s.store.set_semantics(node, well_semantics(&name, color));
        });
    });
}

/// What a colour swatch reports: a button named `name` holding `color` as
/// hex.
fn well_semantics(name: &str, color: Rgba) -> Semantics {
    let rgb = (color.to_packed() >> 8) & 0xFF_FFFF;
    Semantics::role(Role::Button)
        .with_label(name)
        .with_value(format!("#{rgb:06X}"))
}
