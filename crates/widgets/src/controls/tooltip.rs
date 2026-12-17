//! `Tooltip` — a short description that shows by the content it describes
//! while the pointer rests on it or the keyboard brings the focus into it.
//!
//! It shows after the pointer rests on the content for
//! [`TooltipStyle::delay`]; once one has shown, moving to another content
//! with a tooltip within [`TOOLTIP_GRACE`] shows the next at once, as along
//! a toolbar. Only one shows at a time. It stays while the pointer is on the
//! content or on the tooltip itself, crossing the gap between them within
//! [`TOOLTIP_LINGER`], and goes when the pointer leaves, a press lands on
//! the content, or Escape is pressed; a press keeps it away until the
//! pointer leaves. The keyboard's focus coming into the content shows it at
//! once, and the focus leaving takes it away. A long press of a finger shows
//! it, and it goes [`TOOLTIP_TOUCH`] after the finger lifts.
//!
//! It sits below the content, centred, flipped above when there is no room
//! below and shifted to stay in the window ([`TooltipStyle::placement`]).
//!
//! Semantics: the tooltip is a `tooltip` named by its text, and the first
//! control within the content is described by it.
//!
//! Invalidation: the tooltip builds once with its content; showing and
//! hiding it flips its `hidden` flag.

use std::time::Duration;

use viso_ui::tooltip::TooltipParts;
pub use viso_ui::tooltip::{TOOLTIP_GRACE, TOOLTIP_LINGER, TOOLTIP_TOUCH, TooltipStyle};
use viso_ui::{Align, Anchoring, Axis, BuildCx, Component, FlexStyle, Length, Sizing};

/// A builder of the content a tooltip describes.
type Builder = Box<dyn Fn(&mut BuildCx<'_>)>;

/// Content with a tooltip. Construct one with [`tooltip`].
pub struct Tooltip {
    text: String,
    content: Option<Builder>,
    style: TooltipStyle,
}

/// A tooltip saying `text`, with no content yet.
pub fn tooltip(text: impl Into<String>) -> Tooltip {
    Tooltip {
        text: text.into(),
        content: None,
        style: TooltipStyle::default(),
    }
}

impl Tooltip {
    /// Set the content it describes.
    pub fn content(mut self, content: impl Fn(&mut BuildCx<'_>) + 'static) -> Self {
        self.content = Some(Box::new(content));
        self
    }

    /// Replace the whole [`TooltipStyle`].
    pub fn style(mut self, style: TooltipStyle) -> Self {
        self.style = style;
        self
    }

    /// Set where it sits against the content.
    pub fn placement(mut self, placement: Anchoring) -> Self {
        self.style.placement = placement;
        self
    }

    /// Set how long the pointer rests on the content before it shows.
    pub fn delay(mut self, delay: Duration) -> Self {
        self.style.delay = delay;
        self
    }
}

impl Component for Tooltip {
    fn build(&self, cx: &mut BuildCx<'_>) {
        let body = cx.flex(
            FlexStyle {
                axis: Axis::Column,
                align: Align::Stretch,
                size: Sizing {
                    width: Length::Fit,
                    height: Length::Fit,
                },
                ..FlexStyle::default()
            },
            |cx| {
                if let Some(content) = &self.content {
                    content(cx);
                }
            },
        );
        let parts = TooltipParts::build(cx, body.id(), &self.text, &self.style);
        cx.long_pressable(body, true);
        let on_pointer = parts.clone();
        cx.on_pointer(body, move |ev| on_pointer.pointer(ev));
        cx.on_key(body, move |ev| parts.key(ev));
    }
}

/// Forgets which tooltip showed and whether the next shows at once.
pub(crate) fn end_run() {
    viso_ui::tooltip::end_run();
}
