//! A tour's bubble: one step of a guided walk through an interface, hung
//! beside the node it explains.
//!
//! The bubble shows the step's title and text, "2 of 5", and Skip, Back and
//! Next buttons, Next reading Done on the last step and Back dimmed on the
//! first. Escape skips, the right arrow goes on and the left one back. It
//! is an anchored layer, flipped and shifted to stay in the window, a dialog
//! named by the step's title, and it takes the focus as each step shows.
//! Showing another step re-anchors and relabels it; nothing is rebuilt.

use crate::press::{Action, FlatLook, flat_button, line, outlined, paragraph, pressed_key, stack};
use crate::{
    Align, Anchoring, Axis, BuildCx, ColorToken, FlexStyle, FontWeight, Handle, Inset, Justify,
    Key, Length, NodeId, NodeStore, Role, Semantics, Sizing,
};

/// The bubble's width.
const WIDTH: f32 = 280.0;

/// What a tour's buttons, and its keys, run.
pub struct TourActions {
    /// Skip, and Escape: the walk stops where it is.
    pub skip: Action,
    /// Back, and the left arrow: the step before.
    pub back: Action,
    /// Next, Done on the last step, and the right arrow.
    pub next: Action,
}

/// The step a tour's bubble shows.
#[derive(Debug, Clone, Copy)]
pub struct TourStepShown<'a> {
    /// Its title, the bubble's name.
    pub title: &'a str,
    /// What it says.
    pub text: &'a str,
    /// Its place among the steps, from 0.
    pub at: usize,
    /// How many steps the walk has.
    pub count: usize,
    /// The node it explains, which the bubble hangs beside.
    pub target: NodeId,
}

/// A built tour bubble: the nodes a step shown relabels. Cheap to copy.
#[derive(Debug, Clone, Copy)]
pub struct TourBubble {
    bubble: NodeId,
    title: NodeId,
    text: NodeId,
    count: NodeId,
    back: NodeId,
    next: NodeId,
    placement: Anchoring,
}

impl TourBubble {
    /// Builds the bubble, hidden, beside `target` as `placement` says, its
    /// buttons and keys running `actions`.
    pub fn build(
        cx: &mut BuildCx<'_>,
        target: NodeId,
        placement: Anchoring,
        actions: TourActions,
    ) -> TourBubble {
        let ink = ColorToken::Foreground.rgba();
        let quiet = FlatLook::quiet(ink);
        let mut parts = None;
        let bubble = cx.flex(
            FlexStyle {
                axis: Axis::Column,
                gap: 8.0,
                padding: Inset::all(14.0),
                align: Align::Stretch,
                justify: Justify::Start,
                size: Sizing {
                    width: Length::Fixed(WIDTH),
                    height: Length::Fit,
                },
                style: outlined(
                    ColorToken::Background.rgba(),
                    10.0,
                    1.0,
                    ColorToken::Primary.alpha(0.6),
                ),
            },
            |cx| {
                let mut title = line("", 16.0, ink);
                title.style.weight = FontWeight(600);
                let title = paragraph(cx, title).id();
                let text = paragraph(cx, line("", 14.0, ink)).id();
                let mut row = None;
                cx.flex(
                    FlexStyle {
                        size: Sizing {
                            width: Length::fill(),
                            height: Length::Fit,
                        },
                        ..stack(Axis::Row, 6.0, Align::Center)
                    },
                    |cx| {
                        let count =
                            paragraph(cx, line("", 12.0, ColorToken::Foreground.alpha(0.6))).id();
                        flat_button(cx, "Skip", quiet, Role::Button, actions.skip.clone());
                        let back =
                            flat_button(cx, "Back", quiet, Role::Button, actions.back.clone());
                        let next = flat_button(
                            cx,
                            "Next",
                            FlatLook::primary(),
                            Role::Button,
                            actions.next.clone(),
                        );
                        row = Some((count, back.node.id(), next));
                    },
                );
                parts = Some((title, text, row.expect("built")));
            },
        );
        let (title, text, (count, back, next)) = parts.expect("built");
        cx.anchored(bubble, Handle::of(target), placement);
        cx.set_hidden(bubble, true);
        cx.focusable(bubble, true);
        cx.on_key(bubble, move |ev| {
            let act = match pressed_key(ev) {
                Some(Key::Escape) => &actions.skip,
                Some(Key::Right) => &actions.next,
                Some(Key::Left) => &actions.back,
                _ => return,
            };
            ev.stop_propagation();
            (act.borrow_mut())(ev);
        });
        TourBubble {
            bubble: bubble.id(),
            title,
            text,
            count,
            back,
            next: next.text,
            placement,
        }
    }

    /// The bubble's box.
    pub fn node(&self) -> NodeId {
        self.bubble
    }

    /// Shows `step` beside its target and gives the bubble the focus, or,
    /// for none, hides it.
    pub fn show(&self, store: &mut NodeStore, step: Option<TourStepShown<'_>>) {
        let Some(step) = step else {
            store.set_hidden(self.bubble, true);
            return;
        };
        let ink = ColorToken::Foreground.rgba();
        store.set_anchor(self.bubble, Some((step.target, self.placement)));
        let count = format!("{} of {}", step.at + 1, step.count);
        let mut title = line(step.title, 16.0, ink);
        title.style.weight = FontWeight(600);
        for (leaf, mut request) in [
            (self.title, title),
            (self.text, line(step.text, 14.0, ink)),
            (
                self.count,
                line(&count, 12.0, ColorToken::Foreground.alpha(0.6)),
            ),
        ] {
            request.soft_wrap = true;
            let said = request.text.clone();
            store.set_text(leaf, request);
            store.set_semantics(leaf, Semantics::role(Role::Label).with_label(said));
        }
        let first = step.at == 0;
        store.set_enabled(self.back, !first);
        store.set_opacity(self.back, if first { 0.4 } else { 1.0 });
        let last = step.at + 1 >= step.count;
        let next = if last { "Done" } else { "Next" };
        store.set_text(self.next, line(next, 14.0, ColorToken::OnPrimary.rgba()));
        if let Some(button) = store.parent(self.next) {
            store.set_semantics(button, Semantics::role(Role::Button).with_label(next));
        }
        store.set_semantics(
            self.bubble,
            Semantics::role(Role::Dialog)
                .with_label(step.title)
                .with_value(step.text),
        );
        store.set_hidden(self.bubble, false);
        store.set_focused(Some(self.bubble));
    }
}
