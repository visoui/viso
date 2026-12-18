//! What the samples share: text, boxes and the shape of a sample.

use viso::native::Value;
use viso::ui::{
    Align, Axis, BoxStyle, BuildCx, ColorToken, Component, FlexStyle, FontWeight, Inset, Justify,
    NodeId, Rgba, Sizing, StructureCx,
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

/// A flex filling its parent with its children centered in it.
pub fn centered(style: BoxStyle) -> FlexStyle {
    FlexStyle {
        align: Align::Center,
        justify: Justify::Center,
        ..filled(Axis::Column, 6.0, 12.0, style)
    }
}

/// A sample: built under `node`, then given each property its page binds.
pub trait Sample {
    fn mount(&mut self, cx: &mut BuildCx<'_>, node: NodeId);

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
                _events: &viso::native::WidgetEvents,
            ) {
                $crate::kit::Sample::mount(self, cx, node);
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
