//! The [`WheelPicker`] control — a column of options scrolled under a
//! fixed band, the one resting in it chosen.
//!
//! The options scroll on a snapping viewport whose items rest centered: a
//! drag or a flick coasts and settles on one, a press on an option scrolls it
//! to the band. Up and Down step one option, Home and End go to the ends. The
//! chosen option is the one the viewport snapped to; each change fires
//! `on_change` with its index. The band, a tinted bar over the viewport's
//! middle, is drawn under the options and takes no input. Its role is a slider
//! whose value is the chosen option's text.
//!
//! ```
//! use viso_widgets::wheel_picker;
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

use viso_ui::{
    Align, Axis, BoxStyle, BuildCx, ColorToken, Component, EventCx, FlexStyle, Haptic, Inset,
    Justify, Key, LeafStyle, Length, Rgba, Role, ScrollSnap, SemanticState, Semantics, Sizing,
    SnapAlign, StackStyle, StateValue,
};

use super::pressable::{pressed_key, stack};
use crate::scroll::{ScrollViewStyle, scroll};
use crate::text::label;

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
pub(crate) fn step(now: usize, len: usize, key: Key) -> Option<usize> {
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

impl Component for WheelPicker {
    fn build(&self, cx: &mut BuildCx<'_>) {
        let style = self.style;
        let len = self.options.len();
        let chosen = cx.state(StateValue::Int(
            self.chosen.min(len.saturating_sub(1)) as i32
        ));
        let rows = style.rows.max(1) | 1;
        let height = style.row * rows as f32;
        // Room above the first and below the last, so each can rest centered.
        let pad = style.row * (rows / 2) as f32;
        let options = Rc::clone(&self.options);
        let viewport: Rc<std::cell::Cell<Option<viso_ui::NodeId>>> = Rc::default();
        let on_change = Rc::clone(&self.on_change);
        let root = cx.stack(
            StackStyle {
                size: Sizing::fixed(style.width, height),
                ..StackStyle::default()
            },
            |cx| {
                let band = cx.flex(
                    FlexStyle {
                        axis: Axis::Column,
                        gap: 0.0,
                        padding: Inset {
                            left: 0.0,
                            top: pad,
                            right: 0.0,
                            bottom: pad,
                        },
                        align: Align::Stretch,
                        justify: Justify::Start,
                        size: Sizing::fixed(style.width, height),
                        style: BoxStyle::NONE,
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
                let _ = band;
                let opts = Rc::clone(&options);
                let vp = Rc::clone(&viewport);
                let scroller = scroll(ScrollViewStyle {
                    size: Sizing::fixed(style.width, height),
                    bars: viso_ui::ScrollBars::Hidden,
                    snap: Some(ScrollSnap {
                        align: SnapAlign::Center,
                        paging: false,
                        proximity: false,
                        inset: 0.0,
                    }),
                    ..ScrollViewStyle::default()
                })
                .content(move |cx| {
                    let opts = Rc::clone(&opts);
                    let vp = Rc::clone(&vp);
                    cx.flex(
                        FlexStyle {
                            padding: Inset {
                                left: 0.0,
                                top: pad,
                                right: 0.0,
                                bottom: pad,
                            },
                            ..stack(Axis::Column, 0.0, Align::Stretch)
                        },
                        move |cx| {
                            for (i, option) in opts.iter().enumerate() {
                                let row = cx.flex(
                                    FlexStyle {
                                        axis: Axis::Row,
                                        gap: 0.0,
                                        padding: Inset::all(0.0),
                                        align: Align::Center,
                                        justify: Justify::Center,
                                        size: Sizing {
                                            width: Length::fill(),
                                            height: Length::Fixed(style.row),
                                        },
                                        style: BoxStyle::NONE,
                                    },
                                    |cx| {
                                        label(option.as_str())
                                            .font_size(style.font_size)
                                            .color(style.ink)
                                            .build(cx);
                                    },
                                );
                                let vp = Rc::clone(&vp);
                                cx.on_pointer(row, move |ev| {
                                    if ev.clicked()
                                        && let Some(vp) = vp.get()
                                    {
                                        ev.snap_to_item(vp, i);
                                    }
                                });
                            }
                        },
                    );
                })
                .on_snap(move |ev, handle, at| {
                    if ev.get(chosen) == Some(StateValue::Int(at as i32)) {
                        return;
                    }
                    let _ = handle;
                    ev.set(chosen, StateValue::Int(at as i32));
                    ev.feedback(Haptic::Selection);
                    if let Some(f) = on_change.borrow_mut().as_mut() {
                        f(ev, at);
                    }
                });
                let vp_handle = scroller.build_handle(cx);
                viewport.set(Some(vp_handle.id()));
            },
        );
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
        let start = self.chosen.min(len.saturating_sub(1));
        if let Some(vp) = viewport.get() {
            cx.structure(|s| s.store.snap_to_item(vp, start));
        }
        cx.on_key(root, move |ev| {
            let Some(key) = pressed_key(ev) else { return };
            let now = match ev.get(chosen) {
                Some(StateValue::Int(n)) => n.max(0) as usize,
                _ => 0,
            };
            if let (Some(to), Some(vp)) = (step(now, len, key), viewport.get()) {
                ev.stop_propagation();
                ev.snap_to_item(vp, to);
            }
        });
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
