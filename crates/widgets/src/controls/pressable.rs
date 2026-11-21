//! Pressable parts shared by the composite controls: a node that acts on a
//! primary press then release over it, or on Enter or Space while focused,
//! and a flat text button built on that.

use std::cell::RefCell;
use std::rc::Rc;

use viso_ui::{
    Access, Align, Axis, BoxStyle, BuildCx, ColorToken, DispatchPhase, EventCx, FlexStyle, Handle,
    Inset, InteractionStyle, Justify, Key, Length, NodeId, PointerButtons, PointerPhase, Rgba,
    Role, Semantics, Sizing, StateValue,
};

use crate::text::label;

/// A shared action, cloned into a node's pointer and key handlers.
pub(crate) type Action = Rc<RefCell<dyn FnMut(&mut EventCx<'_>)>>;

/// Wraps `f` as a shared [`Action`].
pub(crate) fn action(f: impl FnMut(&mut EventCx<'_>) + 'static) -> Action {
    Rc::new(RefCell::new(f))
}

/// Makes `node` focusable and runs `act` on a primary press then release
/// over it, on Enter or Space while it is focused, and on an assistive
/// technology's or an access key's activation, with `keys` offered each key
/// event first (it returns whether it took the event). A press arms `pressed`
/// and a pointer over it sets `hovered`, when the caller gives those cells.
pub(crate) fn on_press_keys(
    cx: &mut BuildCx<'_>,
    node: Handle,
    act: Action,
    cells: Option<(viso_ui::StateId, viso_ui::StateId)>,
    mut keys: impl FnMut(&mut EventCx<'_>) -> bool + 'static,
) {
    cx.focusable(node, true);
    let pointer = Rc::clone(&act);
    let armed = Rc::new(std::cell::Cell::new(false));
    cx.on_pointer(node, move |ev| {
        if ev.phase() == DispatchPhase::Capture {
            return;
        }
        let Some(p) = ev.pointer().copied() else {
            return;
        };
        let primary = p.buttons.contains(PointerButtons::PRIMARY);
        match p.phase {
            PointerPhase::Down if primary => {
                armed.set(true);
                if let Some((pressed, _)) = cells {
                    ev.set(pressed, StateValue::Bool(true));
                }
            }
            PointerPhase::Up if primary && armed.get() => {
                armed.set(false);
                if let Some((pressed, _)) = cells {
                    ev.set(pressed, StateValue::Bool(false));
                }
                ev.stop_propagation();
                (pointer.borrow_mut())(ev);
            }
            PointerPhase::Enter => {
                if let Some((_, hovered)) = cells {
                    ev.set(hovered, StateValue::Bool(true));
                }
            }
            PointerPhase::Leave => {
                armed.set(false);
                if let Some((pressed, hovered)) = cells {
                    ev.set(pressed, StateValue::Bool(false));
                    ev.set(hovered, StateValue::Bool(false));
                }
            }
            _ => {}
        }
    });
    cx.on_key(node, move |ev| {
        if keys(ev) {
            return;
        }
        if ev.access() == Some(Access::Key) || activates(ev) {
            ev.stop_propagation();
            (act.borrow_mut())(ev);
        }
    });
}

/// Whether the key event is an Enter or Space press, not a repeat.
pub(crate) fn activates(ev: &EventCx<'_>) -> bool {
    ev.key()
        .is_some_and(|k| k.pressed && !k.repeat && matches!(k.key, Key::Enter | Key::Space))
}

/// The key pressed, if the event is a press (repeats included).
pub(crate) fn pressed_key(ev: &EventCx<'_>) -> Option<Key> {
    ev.key().filter(|k| k.pressed).map(|k| k.key)
}

/// The look of a [`flat_button`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct FlatLook {
    pub ink: Rgba,
    pub resting: BoxStyle,
    pub hover: BoxStyle,
    pub pressed: BoxStyle,
    pub font_size: f32,
    pub padding: Inset,
    pub size: Sizing,
}

impl FlatLook {
    /// A borderless button: transparent at rest, tinted under the pointer.
    pub(crate) fn quiet(ink: Rgba) -> Self {
        FlatLook {
            ink,
            resting: BoxStyle::NONE.with_radius(6.0),
            hover: BoxStyle::solid(ColorToken::Foreground.alpha(0.08)).with_radius(6.0),
            pressed: BoxStyle::solid(ColorToken::Foreground.alpha(0.16)).with_radius(6.0),
            font_size: 14.0,
            padding: pad(8.0, 4.0),
            size: Sizing {
                width: Length::Fit,
                height: Length::Fit,
            },
        }
    }

    /// A filled button in the primary color.
    pub(crate) fn primary() -> Self {
        FlatLook {
            ink: ColorToken::OnPrimary.rgba(),
            resting: BoxStyle::solid(ColorToken::Primary.rgba()).with_radius(6.0),
            hover: BoxStyle::solid(ColorToken::PrimaryHover.rgba()).with_radius(6.0),
            pressed: BoxStyle::solid(ColorToken::PrimaryPressed.rgba()).with_radius(6.0),
            ..FlatLook::quiet(ColorToken::OnPrimary.rgba())
        }
    }
}

/// A built flat button: its box and the text leaf inside it.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Flat {
    pub node: Handle,
    pub text: NodeId,
}

/// A button of `caption` drawn as `look` says, running `act` when pressed,
/// announced as `role`.
pub(crate) fn flat_button(
    cx: &mut BuildCx<'_>,
    caption: &str,
    look: FlatLook,
    role: Role,
    act: Action,
) -> Flat {
    flat_button_keys(cx, caption, look, role, act, |_| false)
}

/// [`flat_button`], with `keys` offered each key event first.
pub(crate) fn flat_button_keys(
    cx: &mut BuildCx<'_>,
    caption: &str,
    look: FlatLook,
    role: Role,
    act: Action,
    keys: impl FnMut(&mut EventCx<'_>) -> bool + 'static,
) -> Flat {
    let pressed = cx.state(StateValue::Bool(false));
    let hovered = cx.state(StateValue::Bool(false));
    let mut text = None;
    let node = cx.flex(
        FlexStyle {
            axis: Axis::Row,
            gap: 0.0,
            padding: look.padding,
            align: Align::Center,
            justify: Justify::Center,
            size: look.size,
            style: look.resting,
        },
        |cx| {
            text = Some(
                label(caption)
                    .font_size(look.font_size)
                    .color(look.ink)
                    .build_node(cx)
                    .id(),
            );
        },
    );
    cx.interaction_style(
        node,
        InteractionStyle {
            resting: look.resting,
            hover: look.hover,
            pressed: look.pressed,
            pressed_cell: Some(pressed),
            hover_cell: Some(hovered),
        },
    );
    on_press_keys(cx, node, act, Some((pressed, hovered)), keys);
    cx.semantics(node, Semantics::role(role).with_label(caption));
    Flat {
        node,
        text: text.expect("built"),
    }
}

/// A text request for one unwrapped line of `text`.
pub(crate) fn line(text: &str, size: f32, ink: Rgba) -> viso_ui::TextRequest {
    viso_ui::TextRequest {
        spans: Vec::new(),
        text: text.to_owned(),
        font_size: viso_ui::FontSize::Fixed(size),
        color: ink,
        soft_wrap: false,
        locale: None,
        style: viso_ui::TextStyle::default(),
    }
}

/// A row or a column of children `gap` apart, fitting them.
pub(crate) fn stack(axis: Axis, gap: f32, align: Align) -> FlexStyle {
    FlexStyle {
        axis,
        gap,
        padding: Inset::all(0.0),
        align,
        justify: Justify::Start,
        size: Sizing {
            width: Length::Fit,
            height: Length::Fit,
        },
        style: BoxStyle::NONE,
    }
}

/// An inset of `h` on the sides and `v` above and below.
pub(crate) const fn pad(h: f32, v: f32) -> Inset {
    Inset {
        left: h,
        top: v,
        right: h,
        bottom: v,
    }
}

/// A box filled `fill`, rounded `radius`, with a `width` border of `color`.
pub(crate) const fn outlined(fill: Rgba, radius: f32, width: f32, color: Rgba) -> BoxStyle {
    let mut style = BoxStyle::solid(fill).with_radius(radius);
    style.border = viso_ui::Border { width, color };
    style
}
