//! The [`WheelPicker`] control — a column of options scrolled under a
//! fixed band, the one resting in it chosen.
//!
//! The options scroll on a snapping viewport whose items rest centered: a
//! drag or a flick coasts and settles on one, a press on an option scrolls it
//! to the band. Up and Down step one option, Home and End go to the ends. The
//! chosen option is the one the viewport snapped to; each change fires
//! `on_change` with its index. The band, a tinted bar over the viewport's
//! middle, is drawn under the options and takes no input. Its role is a slider
//! whose value is the chosen option's text. The `WheelPicker` widget and the
//! view's `WheelPicker` node both build it.
//!
//! ```
//! use viso_ui::wheel_picker::wheel_picker;
//! use viso_ui::{SemanticProjector, BuildCx, BindingTable, Component, NodeStore, StateStore, TextEdits, VirtualLists};
//!
//! let hour = wheel_picker((1..=12).map(|h| h.to_string())).chosen(8).on_change(|_ev, at| {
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
//! hour.build(&mut cx);
//! ```

use std::cell::RefCell;
use std::rc::Rc;

use crate::part_writes::PartWrites;
use crate::{
    Align, Axis, BoxStyle, BuildCx, ColorToken, Component, EventCx, FlexStyle, FontSize, Haptic,
    Inset, Justify, Key, LeafStyle, Length, NodeId, Rgba, Role, ScrollBars, ScrollSnap,
    ScrollStyle, SemanticState, Semantics, Sizing, SnapAlign, StackStyle, StateId, StateValue,
    StructureCx, TextRequest, TextStyle,
};

type OnChange = Rc<RefCell<Option<Box<dyn FnMut(&mut EventCx<'_>, usize)>>>>;

/// The look of a [`WheelPicker`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WheelPickerStyle {
    /// Each option's height.
    pub row: f32,
    /// How many rows show at once (odd, so one sits in the middle).
    pub rows: u32,
    /// Its width.
    pub width: f32,
    /// The options' color.
    pub ink: Rgba,
    /// The band's fill.
    pub band: Rgba,
    /// The options' text size.
    pub font_size: f32,
}

impl Default for WheelPickerStyle {
    fn default() -> Self {
        WheelPickerStyle {
            row: 32.0,
            rows: 5,
            width: 120.0,
            ink: ColorToken::Foreground.rgba(),
            band: ColorToken::Foreground.alpha(0.08),
            font_size: 17.0,
        }
    }
}

/// Options scrolled under a band. See the [module docs](self).
pub struct WheelPicker {
    options: Rc<[String]>,
    chosen: usize,
    label: Option<String>,
    style: WheelPickerStyle,
    on_change: OnChange,
}

/// A wheel of `options`, the first chosen.
pub fn wheel_picker<S: Into<String>>(options: impl IntoIterator<Item = S>) -> WheelPicker {
    WheelPicker {
        options: options.into_iter().map(Into::into).collect(),
        chosen: 0,
        label: None,
        style: WheelPickerStyle::default(),
        on_change: Rc::new(RefCell::new(None)),
    }
}

/// The option after `key` from `now`, of `len`.
pub fn step(now: usize, len: usize, key: Key) -> Option<usize> {
    let last = len.saturating_sub(1);
    Some(match key {
        Key::Down => (now + 1).min(last),
        Key::Up => now.saturating_sub(1),
        Key::PageDown => (now + 5).min(last),
        Key::PageUp => now.saturating_sub(5),
        Key::Home => 0,
        Key::End => last,
        _ => return None,
    })
}

impl WheelPicker {
    /// Start on option `at`.
    pub fn chosen(mut self, at: usize) -> Self {
        self.chosen = at;
        self
    }

    /// Name it for assistive technology.
    pub fn label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Call `handler` with the chosen option's index each time it changes.
    pub fn on_change(self, handler: impl FnMut(&mut EventCx<'_>, usize) + 'static) -> Self {
        *self.on_change.borrow_mut() = Some(Box::new(handler));
        self
    }

    /// Replace the whole [`WheelPickerStyle`].
    pub fn style(mut self, style: WheelPickerStyle) -> Self {
        self.style = style;
        self
    }
}

/// A built wheel: its viewport and the cell holding the chosen index.
#[derive(Debug, Clone, Copy)]
pub struct WheelParts {
    root: NodeId,
    viewport: NodeId,
    chosen: StateId,
}

impl WheelParts {
    /// The node holding the band and the options.
    pub fn root(&self) -> NodeId {
        self.root
    }

    /// The chosen option's index.
    pub fn chosen(&self, w: &dyn PartWrites) -> usize {
        match w.get(self.chosen) {
            Some(StateValue::Int(n)) => n.max(0) as usize,
            _ => 0,
        }
    }

    /// Scroll option `at` under the band, choosing it without telling
    /// `on_change`.
    pub fn choose(&self, s: &mut StructureCx<'_>, at: usize) {
        s.set(self.chosen, StateValue::Int(at as i32));
        s.store.snap_to_item(self.viewport, at);
    }
}

impl WheelPicker {
    /// Builds the wheel into `cx`, returning its parts.
    pub fn build_parts(&self, cx: &mut BuildCx<'_>) -> WheelParts {
        let style = self.style;
        let len = self.options.len();
        let start = self.chosen.min(len.saturating_sub(1));
        let chosen = cx.state(StateValue::Int(start as i32));
        let rows = style.rows.max(1) | 1;
        let height = style.row * rows as f32;
        // Room above the first and below the last, so each can rest centered.
        let pad = style.row * (rows / 2) as f32;
        let mut viewport = None;
        let root = cx.stack(
            StackStyle {
                size: Sizing::fixed(style.width, height),
                ..StackStyle::default()
            },
            |cx| {
                cx.flex(
                    FlexStyle {
                        padding: Inset {
                            left: 0.0,
                            top: pad,
                            right: 0.0,
                            bottom: pad,
                        },
                        align: Align::Stretch,
                        size: Sizing::fixed(style.width, height),
                        ..FlexStyle::default()
                    },
                    |cx| {
                        cx.leaf(LeafStyle {
                            size: Sizing {
                                width: Length::fill(),
                                height: Length::Fixed(style.row),
                            },
                            style: BoxStyle::solid(style.band).with_radius(8.0),
                        });
                    },
                );
                let mut rows = Vec::with_capacity(len);
                let vp = cx.scroll(
                    ScrollStyle {
                        axis: Axis::Column,
                        size: Sizing::fixed(style.width, height),
                        bars: ScrollBars::Hidden,
                        snap: Some(ScrollSnap {
                            align: SnapAlign::Center,
                            paging: false,
                            proximity: false,
                            inset: 0.0,
                        }),
                        ..ScrollStyle::default()
                    },
                    |cx| {
                        cx.flex(
                            FlexStyle {
                                axis: Axis::Column,
                                padding: Inset {
                                    left: 0.0,
                                    top: pad,
                                    right: 0.0,
                                    bottom: pad,
                                },
                                align: Align::Stretch,
                                size: Sizing {
                                    width: Length::fill(),
                                    height: Length::Fit,
                                },
                                ..FlexStyle::default()
                            },
                            |cx| {
                                for option in self.options.iter() {
                                    let row = cx.flex(
                                        FlexStyle {
                                            axis: Axis::Row,
                                            align: Align::Center,
                                            justify: Justify::Center,
                                            size: Sizing {
                                                width: Length::fill(),
                                                height: Length::Fixed(style.row),
                                            },
                                            ..FlexStyle::default()
                                        },
                                        |cx| {
                                            let text = cx.leaf(LeafStyle {
                                                size: Sizing {
                                                    width: Length::Fit,
                                                    height: Length::Fit,
                                                },
                                                style: BoxStyle::NONE,
                                            });
                                            cx.text_request(text, line(option, &style));
                                        },
                                    );
                                    rows.push(row);
                                }
                            },
                        );
                    },
                );
                cx.tell_snaps(vp, true);
                for (i, row) in rows.into_iter().enumerate() {
                    let at = vp.id();
                    cx.on_pointer(row, move |ev| {
                        if ev.clicked() {
                            ev.snap_to_item(at, i);
                        }
                    });
                }
                let on_change = Rc::clone(&self.on_change);
                cx.on_key(vp, move |ev| {
                    let Some(at) = ev.snapped() else { return };
                    if ev.get(chosen) == Some(StateValue::Int(at as i32)) {
                        return;
                    }
                    ev.set(chosen, StateValue::Int(at as i32));
                    ev.feedback(Haptic::Selection);
                    if let Some(f) = on_change.borrow_mut().as_mut() {
                        f(ev, at);
                    }
                });
                viewport = Some(vp.id());
            },
        );
        let viewport = viewport.expect("built");
        let mut semantics = Semantics::role(Role::Slider);
        semantics.label = self.label.clone();
        cx.semantics(root, semantics);
        cx.focusable(root, true);
        let names = Rc::clone(&self.options);
        cx.bind_semantic_state(root, move |cx| {
            let at = match cx.get(chosen) {
                Some(StateValue::Int(n)) => n.max(0) as f32,
                _ => 0.0,
            };
            SemanticState::slider(at, 0.0, names.len().saturating_sub(1) as f32)
        });
        cx.structure(|s| s.store.snap_to_item(viewport, start));
        cx.on_key(root, move |ev| {
            let Some(key) = ev.key().filter(|k| k.pressed).map(|k| k.key) else {
                return;
            };
            let now = match ev.get(chosen) {
                Some(StateValue::Int(n)) => n.max(0) as usize,
                _ => 0,
            };
            if let Some(to) = step(now, len, key) {
                ev.stop_propagation();
                ev.snap_to_item(viewport, to);
            }
        });
        WheelParts {
            root: root.id(),
            viewport,
            chosen,
        }
    }
}

/// An option's text.
fn line(text: &str, style: &WheelPickerStyle) -> TextRequest {
    TextRequest {
        text: text.to_owned(),
        font_size: FontSize::Fixed(style.font_size),
        color: style.ink,
        soft_wrap: false,
        locale: None,
        style: TextStyle::default(),
        spans: Vec::new(),
    }
}

impl Component for WheelPicker {
    fn build(&self, cx: &mut BuildCx<'_>) {
        self.build_parts(cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_step_the_wheel_within_its_options() {
        assert_eq!(step(0, 12, Key::Down), Some(1));
        assert_eq!(step(11, 12, Key::Down), Some(11));
        assert_eq!(step(3, 12, Key::PageUp), Some(0));
        assert_eq!(step(3, 12, Key::End), Some(11));
        assert_eq!(step(3, 12, Key::Left), None);
    }
}
