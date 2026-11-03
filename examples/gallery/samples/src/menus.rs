//! Overlays: a menu off a button, a context menu over an area, a menu bar, a
//! popover and tooltips, each reporting the item picked by its label.

use viso::native::{Value, WidgetEvent, WidgetProperty};
use viso::ui::{
    Align, Axis, BuildCx, ColorToken, Component, EventCx, Justify, Key, Length, NodeId, Role,
    Semantics, Sizing, StructureCx,
};
use viso::widgets::{
    MenuItem, PopupHandle, Shortcut, button, context_menu, menu, menu_bar, menu_item, popover,
    tooltip,
};

use crate::kit::{Events, Sample, boxed, centered, filled, fitted, rebuild, strong, text};
use viso::ui::glyphs::chevron_down;

pub static LABEL_PROPS: [WidgetProperty; 1] =
    [WidgetProperty::new("label", "String").localizable()];
pub static CHOSEN_EVENTS: [WidgetEvent; 1] = [WidgetEvent::new("chosen", "String")];

/// An item reporting its label when picked.
fn item(events: &Events, label: &'static str) -> MenuItem {
    let events = events.clone();
    menu_item(label).on_pick(move |ev| events.fire(ev, 0, Value::str(label)))
}

/// The edit commands the menus share.
fn edit_items(events: &Events) -> [MenuItem; 3] {
    [
        item(events, "Cut").shortcut(Shortcut::primary(Key::X)),
        item(events, "Copy").shortcut(Shortcut::primary(Key::C)),
        item(events, "Paste").shortcut(Shortcut::primary(Key::V)),
    ]
}

/// A button opening a menu of edit commands, a check, a submenu and a
/// disabled item.
#[derive(Default)]
pub struct MenuButtonSample {
    node: Option<NodeId>,
    events: Events,
    label: String,
}

impl MenuButtonSample {
    fn make(&self, cx: &mut BuildCx<'_>) {
        let events = self.events.clone();
        let title = if self.label.is_empty() {
            "Edit".to_owned()
        } else {
            self.label.clone()
        };
        let ruler = events.clone();
        let [cut, copy, paste] = edit_items(&events);
        menu()
            .anchor(move |cx| {
                cx.flex(
                    fitted(
                        Axis::Row,
                        6.0,
                        8.0,
                        boxed(ColorToken::Surface, 8.0, Some(ColorToken::Outline)),
                    ),
                    |cx| {
                        text(cx, &title, 14.0, ColorToken::Foreground);
                        chevron_down(cx, ColorToken::Muted.rgba());
                    },
                );
            })
            .item(cut)
            .item(copy)
            .item(paste)
            .separator()
            .item(
                menu_item("Show ruler")
                    .checked(false)
                    .on_check(move |ev, on| {
                        let label = if on {
                            "Show ruler: on"
                        } else {
                            "Show ruler: off"
                        };
                        ruler.fire(ev, 0, Value::str(label));
                    }),
            )
            .item(
                menu_item("Share")
                    .item(item(&events, "Mail"))
                    .item(item(&events, "Messages")),
            )
            .separator()
            .item(item(&events, "Delete").enabled(false))
            .build(cx);
    }
}

impl Sample for MenuButtonSample {
    fn mount(&mut self, cx: &mut BuildCx<'_>, node: NodeId, events: Events) {
        self.node = Some(node);
        self.events = events;
        self.make(cx);
    }

    fn set(&mut self, cx: &mut StructureCx<'_>, property: usize, value: &Value) {
        if property == 0 {
            self.label = crate::kit::string(value);
            if let Some(node) = self.node {
                rebuild(cx, node, |b| self.make(b));
            }
        }
    }
}

/// An area whose secondary press or long press opens a menu.
#[derive(Default)]
pub struct ContextMenuSample;

impl Sample for ContextMenuSample {
    fn mount(&mut self, cx: &mut BuildCx<'_>, _node: NodeId, events: Events) {
        context_menu()
            .size(Sizing::fill())
            .content(|cx| {
                let area = cx.flex(
                    centered(boxed(
                        ColorToken::Background,
                        10.0,
                        Some(ColorToken::Outline),
                    )),
                    |cx| {
                        strong(cx, "Right-click or long-press here", 14.0);
                        text(
                            cx,
                            "A context menu opens where you ask for it",
                            12.0,
                            ColorToken::Muted,
                        );
                    },
                );
                cx.semantics(
                    area,
                    Semantics::role(Role::Group).with_label("Context menu area"),
                );
            })
            .item(item(&events, "Open"))
            .item(item(&events, "Rename"))
            .item(item(&events, "Duplicate"))
            .separator()
            .item(item(&events, "Move to Trash"))
            .build(cx);
    }
}

/// A window's menu bar over a document.
#[derive(Default)]
pub struct MenuBarSample;

impl Sample for MenuBarSample {
    fn mount(&mut self, cx: &mut BuildCx<'_>, _node: NodeId, events: Events) {
        let events = events.clone();
        cx.flex(
            filled(
                Axis::Column,
                0.0,
                0.0,
                boxed(ColorToken::Background, 10.0, Some(ColorToken::Outline)),
            ),
            |cx| {
                let [cut, copy, paste] = edit_items(&events);
                menu_bar()
                    .menu(
                        menu_item("&File")
                            .item(item(&events, "New").shortcut(Shortcut::primary(Key::N)))
                            .item(item(&events, "Open…").shortcut(Shortcut::primary(Key::O)))
                            .item(
                                menu_item("Open Recent")
                                    .item(item(&events, "notes.md"))
                                    .item(item(&events, "todo.md")),
                            )
                            .separator()
                            .item(item(&events, "Save").shortcut(Shortcut::primary(Key::S))),
                    )
                    .menu(
                        menu_item("&Edit")
                            .item(item(&events, "Undo").shortcut(Shortcut::primary(Key::Z)))
                            .separator()
                            .item(cut)
                            .item(copy)
                            .item(paste),
                    )
                    .menu(
                        menu_item("&View")
                            .item(menu_item("Sidebar").checked(true))
                            .item(menu_item("Status bar").checked(false))
                            .separator()
                            .item(item(&events, "Zoom in"))
                            .item(item(&events, "Zoom out")),
                    )
                    .menu(menu_item("&Help").item(item(&events, "About the gallery")))
                    .build(cx);
                cx.flex(centered(boxed(ColorToken::Surface, 0.0, None)), |cx| {
                    text(cx, "Untitled document", 13.0, ColorToken::Muted);
                });
            },
        );
    }
}

/// A button opening a popover of a title, a line and a close button.
#[derive(Default)]
pub struct PopoverSample {
    node: Option<NodeId>,
    label: String,
}

impl PopoverSample {
    fn make(&self, cx: &mut BuildCx<'_>) {
        let popup: PopupHandle = cx.handle();
        let title = if self.label.is_empty() {
            "Details".to_owned()
        } else {
            self.label.clone()
        };
        popover()
            .anchor(move |cx| {
                Component::build(
                    &button(title.clone()).on_click(move |ev: &mut EventCx<'_>| popup.toggle(ev)),
                    cx,
                );
            })
            .content(move |cx| {
                cx.flex(
                    viso::ui::FlexStyle {
                        size: Sizing {
                            width: Length::Fixed(240.0),
                            height: Length::Fit,
                        },
                        align: Align::Start,
                        justify: Justify::Start,
                        ..filled(Axis::Column, 8.0, 14.0, viso::ui::BoxStyle::NONE)
                    },
                    |cx| {
                        strong(cx, "Shared with 3 people", 14.0);
                        Component::build(
                            &viso::widgets::label(
                                "Anyone with the link can view. Only editors can change it.",
                            )
                            .font_size(12.0)
                            .wrap()
                            .color(ColorToken::Muted.rgba()),
                            cx,
                        );
                        Component::build(
                            &button("Done").on_click(move |ev: &mut EventCx<'_>| popup.close(ev)),
                            cx,
                        );
                    },
                );
            })
            .handle(popup)
            .build(cx);
    }
}

impl Sample for PopoverSample {
    fn mount(&mut self, cx: &mut BuildCx<'_>, node: NodeId, _events: Events) {
        self.node = Some(node);
        self.make(cx);
    }

    fn set(&mut self, cx: &mut StructureCx<'_>, property: usize, value: &Value) {
        if property == 0 {
            self.label = crate::kit::string(value);
            if let Some(node) = self.node {
                rebuild(cx, node, |b| self.make(b));
            }
        }
    }
}

/// A toolbar whose buttons name themselves in tooltips.
#[derive(Default)]
pub struct TooltipSample;

impl Sample for TooltipSample {
    fn mount(&mut self, cx: &mut BuildCx<'_>, _node: NodeId, _events: Events) {
        let bar = cx.flex(
            fitted(
                Axis::Row,
                4.0,
                4.0,
                boxed(ColorToken::Surface, 10.0, Some(ColorToken::Outline)),
            ),
            |cx| {
                for (glyph, tip) in [
                    ("B", "Bold (⌘B)"),
                    ("I", "Italic (⌘I)"),
                    ("U", "Underline (⌘U)"),
                    ("🔗", "Insert a link"),
                ] {
                    let glyph = if glyph == "🔗" { "Link" } else { glyph };
                    Component::build(
                        &tooltip(tip).content(move |cx| {
                            Component::build(&button(glyph), cx);
                        }),
                        cx,
                    );
                }
            },
        );
        cx.semantics(bar, Semantics::role(Role::Group).with_label("Formatting"));
    }
}
