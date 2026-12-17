//! Pressable parts the framework's composite controls share: a node that
//! acts on a primary press then release over it, or on Enter or Space while
//! focused, a flat text button built on that, and the rows, captions and
//! insets those controls lay out with.
//!
//! The press is a release of the primary button over the node it went down
//! on; a release elsewhere, or a secondary one, does nothing. Assistive
//! technology's activation and an access key run the same action.

use std::cell::RefCell;
use std::rc::Rc;

use crate::{
    Access, Align, Axis, BoxStyle, BuildCx, ColorToken, DispatchPhase, EventCx, FlexStyle,
    FontSize, FontWeight, Handle, Inset, InteractionStyle, Justify, Key, LeafStyle, Length, NodeId,
    PointerButtons, PointerPhase, Rgba, Role, Semantics, Sizing, StateId, StateValue, TextRequest,
    TextStyle,
};

/// A shared action, cloned into a node's pointer and key handlers.
pub type Action = Rc<RefCell<dyn FnMut(&mut EventCx<'_>)>>;

/// Wraps `f` as a shared [`Action`].
pub fn action(f: impl FnMut(&mut EventCx<'_>) + 'static) -> Action {
    Rc::new(RefCell::new(f))
}

/// Makes `node` focusable and runs `act` on a primary press then release
/// over it, on Enter or Space while it is focused, and on an assistive
/// technology's or an access key's activation, with `keys` offered each key
/// event first (it returns whether it took the event). A press arms
/// `pressed` and a pointer over it sets `hovered`, when the caller gives
/// those cells.
pub fn on_press_keys(
    cx: &mut BuildCx<'_>,
    node: Handle,
    act: Action,
    cells: Option<(StateId, StateId)>,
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
pub fn activates(ev: &EventCx<'_>) -> bool {
    ev.key()
        .is_some_and(|k| k.pressed && !k.repeat && matches!(k.key, Key::Enter | Key::Space))
}

/// The key pressed, if the event is a press (repeats included).
pub fn pressed_key(ev: &EventCx<'_>) -> Option<Key> {
    ev.key().filter(|k| k.pressed).map(|k| k.key)
}

/// The look of a [`flat_button`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FlatLook {
    /// Its caption's color.
    pub ink: Rgba,
    /// Its box at rest.
    pub resting: BoxStyle,
    /// Its box under the pointer.
    pub hover: BoxStyle,
    /// Its box while pressed.
    pub pressed: BoxStyle,
    /// Its caption's size.
    pub font_size: f32,
    /// The room round its caption.
    pub padding: Inset,
    /// Its size within its parent.
    pub size: Sizing,
}

impl FlatLook {
    /// A borderless button: transparent at rest, tinted under the pointer.
    pub fn quiet(ink: Rgba) -> Self {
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
    pub fn primary() -> Self {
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
pub struct Flat {
    /// Its box, the node that is pressed.
    pub node: Handle,
    /// Its caption's text leaf.
    pub text: NodeId,
}

/// A button of `caption` drawn as `look` says, running `act` when pressed,
/// announced as `role`.
pub fn flat_button(
    cx: &mut BuildCx<'_>,
    caption: &str,
    look: FlatLook,
    role: Role,
    act: Action,
) -> Flat {
    flat_button_keys(cx, caption, look, role, act, |_| false)
}

/// [`flat_button`], with `keys` offered each key event first.
pub fn flat_button_keys(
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
            text = Some(caption_leaf(cx, line(caption, look.font_size, look.ink)).id());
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

/// A leaf fitting `request`'s text, read as a label of it.
pub fn caption_leaf(cx: &mut BuildCx<'_>, request: TextRequest) -> Handle {
    let leaf = cx.leaf(LeafStyle {
        size: Sizing {
            width: Length::Fit,
            height: Length::Fit,
        },
        style: BoxStyle::NONE,
    });
    let text = request.text.clone();
    cx.text_request(leaf, request);
    cx.semantics(leaf, Semantics::role(Role::Label).with_label(text));
    leaf
}

/// A leaf filling the width, `request`'s text wrapped in it, read as a
/// label of it.
pub fn paragraph(cx: &mut BuildCx<'_>, mut request: TextRequest) -> Handle {
    let leaf = cx.leaf(LeafStyle {
        size: Sizing {
            width: Length::fill(),
            height: Length::Fit,
        },
        style: BoxStyle::NONE,
    });
    request.soft_wrap = true;
    let text = request.text.clone();
    cx.text_request(leaf, request);
    cx.semantics(leaf, Semantics::role(Role::Label).with_label(text));
    leaf
}

/// A text request for one unwrapped line of `text`.
pub fn line(text: &str, size: f32, ink: Rgba) -> TextRequest {
    TextRequest {
        spans: Vec::new(),
        text: text.to_owned(),
        font_size: FontSize::Fixed(size),
        color: ink,
        soft_wrap: false,
        locale: None,
        style: TextStyle::default(),
    }
}

/// [`line`], in `weight`.
pub fn weighted(text: &str, size: f32, ink: Rgba, weight: FontWeight) -> TextRequest {
    let mut request = line(text, size, ink);
    request.style.weight = weight;
    request
}

/// A row or a column of children `gap` apart, fitting them.
pub fn stack(axis: Axis, gap: f32, align: Align) -> FlexStyle {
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
pub const fn pad(h: f32, v: f32) -> Inset {
    Inset {
        left: h,
        top: v,
        right: h,
        bottom: v,
    }
}

/// A box filled `fill`, rounded `radius`, with a `width` border of `color`.
pub const fn outlined(fill: Rgba, radius: f32, width: f32, color: Rgba) -> BoxStyle {
    let mut style = BoxStyle::solid(fill).with_radius(radius);
    style.border = crate::Border { width, color };
    style
}
