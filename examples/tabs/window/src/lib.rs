//! The pieces of a self-drawn title bar that `.vs` names as widgets:
//! `SystemButtonsRoom`, the room the system's window buttons take (the
//! traffic lights on macOS, nothing where the window draws none), and
//! `WindowDragArea`, a band that drags the window when pressed and zooms it
//! when double-clicked, as a title bar does.

use viso::native::{NativeLibrary, NativeWidget, RustWidget, Value, WidgetEvents, WidgetImpl};
use viso::ui::{BoxStyle, BuildCx, LeafStyle, Length, NodeId, Sizing, StructureCx};

/// The package's native libraries: the widgets' schema.
pub static NATIVES: &[&NativeLibrary] = &[&WINDOW];

/// The package's Rust widgets.
pub static WIDGETS: &[WidgetImpl] = &[
    WidgetImpl {
        name: "SystemButtonsRoom",
        new: || Box::<SystemButtonsRoom>::default(),
    },
    WidgetImpl {
        name: "WindowDragArea",
        new: || Box::<WindowDragArea>::default(),
    },
];

static WINDOW: NativeLibrary = NativeLibrary {
    path: "window",
    session: None,
    version: 1,
    functions: &[],
    types: &[],
    traits: &[],
    derives: &[],
    widgets: &[
        NativeWidget::rust("SystemButtonsRoom"),
        NativeWidget::rust("WindowDragArea"),
    ],
};

/// As wide as the system's window buttons over a self-drawn title bar, as
/// tall as its box.
#[derive(Default)]
pub struct SystemButtonsRoom;

impl RustWidget for SystemButtonsRoom {
    fn build(&mut self, cx: &mut BuildCx<'_>, _node: NodeId, _events: &WidgetEvents) {
        let width = cx.chrome().buttons_width.unwrap_or(0.0);
        cx.leaf(LeafStyle {
            size: Sizing {
                width: Length::Fixed(width),
                height: Length::Fill { weight: 1.0 },
            },
            style: BoxStyle::NONE,
        });
    }

    fn set(&mut self, _cx: &mut StructureCx<'_>, _property: usize, _value: &Value) {}
}

/// Fills its box; a primary press on it moves the window, a double click
/// zooms it (or what the system's settings say a title bar's double click
/// does). Other buttons reach the view as usual, so a context menu opens on
/// it.
#[derive(Default)]
pub struct WindowDragArea;

impl RustWidget for WindowDragArea {
    fn build(&mut self, cx: &mut BuildCx<'_>, _node: NodeId, _events: &WidgetEvents) {
        let band = cx.leaf(LeafStyle {
            size: Sizing::fill(),
            style: BoxStyle::NONE,
        });
        cx.register_draggable(band);
    }

    fn set(&mut self, _cx: &mut StructureCx<'_>, _property: usize, _value: &Value) {}
}

#[cfg(test)]
mod tests {
    #[test]
    fn schema() {
        viso::native::check(super::NATIVES, "natives.json");
    }

    #[test]
    fn widgets() {
        viso::native::check_widgets(super::NATIVES, super::WIDGETS);
    }
}
