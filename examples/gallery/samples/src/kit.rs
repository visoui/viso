//! What the samples share: text, boxes, a pressable box, reading the values a
//! view delivers, and building a sample's content again in place.

use viso::native::{StateCells, Value, WidgetEvents};
use viso::ui::{
    Align, Axis, BoxStyle, BuildCx, ColorToken, Component, DispatchPhase, EventCx, FlexStyle,
    FontWeight, Handle, Inset, Justify, Key, Length, NodeId, PointerButtons, PointerPhase, Rgba,
    Sizing, StructureCx,
};
use viso::widgets::label;

/// A theme color, as the controls paint it: it follows the window's scheme.
pub fn token(token: ColorToken) -> Rgba {
    token.rgba()
}

/// Text at `size`, in `color`.
pub fn text(cx: &mut BuildCx<'_>, words: &str, size: f32, color: ColorToken) {
    Component::build(&label(words).font_size(size).color(token(color)), cx);
}

/// Bold text at `size`.
pub fn strong(cx: &mut BuildCx<'_>, words: &str, size: f32) {
    Component::build(
        &label(words)
            .font_size(size)
            .weight(FontWeight::BOLD)
            .color(token(ColorToken::Foreground)),
        cx,
    );
}

/// A box of `fill` rounded by `radius`, bordered by `border` when given.
pub fn boxed(fill: ColorToken, radius: f32, border: Option<ColorToken>) -> BoxStyle {
    let mut style = BoxStyle::solid(token(fill)).with_radius(radius);
    if let Some(border) = border {
        style.border = viso::render::Border {
            width: 1.0,
            color: token(border),
        };
    }
    style
}

/// A flex of `axis` filling its parent, its children `gap` apart inside
/// `padding`.
pub fn filled(axis: Axis, gap: f32, padding: f32, style: BoxStyle) -> FlexStyle {
    FlexStyle {
        axis,
        gap,
        padding: Inset::all(padding),
        align: Align::Stretch,
        justify: Justify::Start,
        size: Sizing::fill(),
        style,
    }
}

/// A flex of `axis` as big as its content.
pub fn fitted(axis: Axis, gap: f32, padding: f32, style: BoxStyle) -> FlexStyle {
    FlexStyle {
        size: Sizing {
            width: Length::Fit,
            height: Length::Fit,
        },
        align: Align::Center,
        ..filled(axis, gap, padding, style)
    }
}

/// A flex filling its parent with its children centered in it.
pub fn centered(style: BoxStyle) -> FlexStyle {
    FlexStyle {
        align: Align::Center,
        justify: Justify::Center,
        ..filled(Axis::Column, 6.0, 12.0, style)
    }
}

/// Runs `act` when `handle` is clicked or, focused, takes Enter or Space.
pub fn pressable(
    cx: &mut BuildCx<'_>,
    handle: Handle,
    act: impl Fn(&mut EventCx<'_>) + Clone + 'static,
) {
    cx.focusable(handle, true);
    let on_pointer = act.clone();
    cx.on_pointer(handle, move |ev| {
        if ev.phase() == DispatchPhase::Capture {
            return;
        }
        let up = ev.pointer().is_some_and(|p| {
            p.phase == PointerPhase::Up && p.buttons.contains(PointerButtons::PRIMARY)
        });
        if up {
            on_pointer(ev);
        }
    });
    cx.on_key(handle, move |ev| {
        let Some(key) = ev.key() else { return };
        if key.pressed && !key.repeat && matches!(key.key, Key::Enter | Key::Space) {
            act(ev);
            ev.stop_propagation();
        }
    });
}

/// Builds the content of `node` again with `build`: what it held goes first.
pub fn rebuild(cx: &mut StructureCx<'_>, node: NodeId, build: impl FnOnce(&mut BuildCx<'_>)) {
    let kids: Vec<NodeId> = cx.store.arena().children(node).collect();
    let mut scratch = Vec::new();
    for kid in kids {
        cx.store.free_tree(kid, &mut *cx.effects, &mut scratch);
    }
    let mut build_cx =
        BuildCx::with_parent(cx.store, cx.states, cx.bindings, node).with_lists(cx.lists);
    build(&mut build_cx);
}

/// What a sample reports its events through: the view's handlers when it is
/// mounted in one, nothing when it is built on its own.
#[derive(Clone, Default)]
pub struct Events(Option<WidgetEvents>);

impl Events {
    pub fn new(events: &WidgetEvents) -> Self {
        Events(Some(events.clone()))
    }

    /// Reports event `event` with `payload` from a handler.
    pub fn fire(&self, ev: &mut EventCx<'_>, event: usize, payload: Value) {
        if let Some(events) = &self.0 {
            let cells: &mut dyn StateCells = ev;
            events.fire(cells, event, payload);
        }
    }
}

/// A sample: built under `node`, then given each property its page binds.
pub trait Sample {
    fn mount(&mut self, cx: &mut BuildCx<'_>, node: NodeId, events: Events);

    fn set(&mut self, _cx: &mut StructureCx<'_>, _property: usize, _value: &Value) {}
}

/// Makes each sample type a Rust widget.
macro_rules! rust_widgets {
    ($($sample:ty),* $(,)?) => {$(
        impl viso::native::RustWidget for $sample {
            fn build(
                &mut self,
                cx: &mut viso::ui::BuildCx<'_>,
                node: viso::ui::NodeId,
                events: &viso::native::WidgetEvents,
            ) {
                $crate::kit::Sample::mount(self, cx, node, $crate::kit::Events::new(events));
            }

            fn set(
                &mut self,
                cx: &mut viso::ui::StructureCx<'_>,
                property: usize,
                value: &viso::native::Value,
            ) {
                $crate::kit::Sample::set(self, cx, property, value);
            }
        }
    )*};
}
pub(crate) use rust_widgets;

/// A delivered `String`.
pub fn string(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

/// A delivered `Bool`.
pub fn boolean(value: &Value) -> bool {
    value.as_int().is_some_and(|n| n != 0)
}

/// A delivered `F64`.
pub fn float(value: &Value) -> f64 {
    value.as_float().unwrap_or_default()
}

/// A delivered `I64`.
pub fn int(value: &Value) -> i64 {
    value.as_int().unwrap_or_default()
}

/// A delivered `List<String>`.
pub fn strings(value: &Value) -> Vec<String> {
    match value {
        Value::List(items) => items
            .iter()
            .map(|item| item.as_str().unwrap_or_default().to_owned())
            .collect(),
        _ => Vec::new(),
    }
}
