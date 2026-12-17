//! Notices: the [`Banner`], a tinted strip telling the user something
//! across a page, and the [`EmptyState`], what an empty view shows instead
//! of nothing.
//!
//! A banner carries a tone (information, success, warning, error) that picks
//! its tint and the accent bar along its start edge, a title, an optional
//! message, an optional action and, when [`Banner::dismissible`], a close
//! button that hides it and fires `on_dismiss`. It is a status region: an
//! error or a warning is announced at once, the others politely.
//!
//! An empty state centers an optional glyph, a title, a message and an
//! optional primary action. The widgets and the view's `Banner` and
//! `EmptyState` nodes both build them.
//!
//! ```
//! use viso_ui::banner::{banner, empty_state, Tone};
//! use viso_ui::{SemanticProjector, BuildCx, BindingTable, Component, NodeStore, StateStore, TextEdits, VirtualLists};
//!
//! let offline = banner(Tone::Warning, "You are offline")
//!     .message("Changes are saved on this device.")
//!     .dismissible(|_ev| {});
//! let inbox = empty_state("No messages").message("New mail lands here.").action("Compose", |_ev| {});
//!
//! let mut store = NodeStore::new();
//! let mut states = StateStore::new();
//! let mut bindings = BindingTable::new();
//! let mut lists = VirtualLists::new();
//! let mut text_edits = TextEdits::new();
//! let mut projectors = SemanticProjector::new();
//! let mut cx = BuildCx::with_reactive(&mut store, &mut states, &mut bindings, &mut lists, &mut text_edits, &mut projectors);
//! offline.build(&mut cx);
//! inbox.build(&mut cx);
//! ```

use std::rc::Rc;

use crate::press::{
    Action, FlatLook, action, caption_leaf, flat_button, line, paragraph, stack, weighted,
};
use crate::{
    Align, Axis, BoxStyle, BuildCx, ColorToken, Component, EventCx, FlexStyle, FontWeight, Inset,
    Justify, LeafStyle, Length, LiveRegion, NodeId, Rgba, Role, Semantics, Sizing, StateValue,
    TextAlign,
};

/// What a [`Banner`] tells.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    /// Something to know.
    Info,
    /// Something went well.
    Success,
    /// Something needs care.
    Warning,
    /// Something went wrong.
    Error,
}

impl Tone {
    /// The tone's accent.
    pub fn accent(self) -> Rgba {
        let (r, g, b) = match self {
            Tone::Info => (0.16, 0.47, 0.96),
            Tone::Success => (0.13, 0.62, 0.35),
            Tone::Warning => (0.93, 0.6, 0.05),
            Tone::Error => (0.86, 0.2, 0.2),
        };
        Rgba { r, g, b, a: 1.0 }
    }
}

/// A tinted strip telling the user something. See the [module docs](self).
pub struct Banner {
    tone: Tone,
    title: String,
    message: Option<String>,
    action: Option<(String, Action)>,
    dismiss: Option<Action>,
    /// Whether the close button hides it, or leaves that to its owner.
    hides: bool,
}

/// A banner of `tone` titled `title`.
pub fn banner(tone: Tone, title: impl Into<String>) -> Banner {
    Banner {
        tone,
        title: title.into(),
        message: None,
        action: None,
        dismiss: None,
        hides: true,
    }
}

impl Banner {
    /// A line or more under the title.
    pub fn message(mut self, message: impl Into<String>) -> Self {
        self.message = Some(message.into());
        self
    }

    /// A button captioned `caption` running `run`.
    pub fn action(
        mut self,
        caption: impl Into<String>,
        run: impl FnMut(&mut EventCx<'_>) + 'static,
    ) -> Self {
        self.action = Some((caption.into(), action(run)));
        self
    }

    /// A close button that hides it and runs `on_dismiss`.
    pub fn dismissible(mut self, on_dismiss: impl FnMut(&mut EventCx<'_>) + 'static) -> Self {
        self.dismiss = Some(action(on_dismiss));
        self.hides = true;
        self
    }

    /// A close button that runs `on_dismiss` and leaves the banner shown,
    /// for its owner to hide.
    pub fn dismiss_button(mut self, on_dismiss: impl FnMut(&mut EventCx<'_>) + 'static) -> Self {
        self.dismiss = Some(action(on_dismiss));
        self.hides = false;
        self
    }
}

impl Component for Banner {
    fn build(&self, cx: &mut BuildCx<'_>) {
        self.build_parts(cx);
    }
}

impl Banner {
    /// Builds the banner, returning its strip.
    pub fn build_parts(&self, cx: &mut BuildCx<'_>) -> NodeId {
        let accent = self.tone.accent();
        let shown = cx.state(StateValue::Bool(true));
        let tint = Rgba { a: 0.12, ..accent };
        let root = cx.flex(
            FlexStyle {
                axis: Axis::Row,
                gap: 12.0,
                padding: Inset {
                    left: 0.0,
                    top: 0.0,
                    right: 12.0,
                    bottom: 0.0,
                },
                align: Align::Stretch,
                justify: Justify::Start,
                size: Sizing {
                    width: Length::fill(),
                    height: Length::Fit,
                },
                style: BoxStyle::solid(tint).with_radius(8.0),
            },
            |cx| {
                cx.leaf(LeafStyle {
                    size: Sizing {
                        width: Length::Fixed(4.0),
                        height: Length::fill(),
                    },
                    style: BoxStyle::solid(accent).with_radius(2.0),
                });
                cx.flex(
                    FlexStyle {
                        padding: Inset::all(10.0),
                        size: Sizing {
                            width: Length::fill(),
                            height: Length::Fit,
                        },
                        ..stack(Axis::Column, 2.0, Align::Start)
                    },
                    |cx| {
                        let ink = ColorToken::Foreground.rgba();
                        caption_leaf(cx, weighted(&self.title, 15.0, ink, FontWeight(600)));
                        if let Some(m) = &self.message {
                            paragraph(cx, line(m, 13.0, ink));
                        }
                    },
                );
                if let Some((caption, run)) = &self.action {
                    cx.flex(stack(Axis::Row, 0.0, Align::Center), |cx| {
                        flat_button(
                            cx,
                            caption,
                            FlatLook::quiet(accent),
                            Role::Button,
                            Rc::clone(run),
                        );
                    });
                }
                if let Some(dismiss) = &self.dismiss {
                    let (dismiss, hides) = (Rc::clone(dismiss), self.hides);
                    cx.flex(stack(Axis::Row, 0.0, Align::Center), |cx| {
                        let flat = flat_button(
                            cx,
                            "×",
                            FlatLook::quiet(ColorToken::Foreground.rgba()),
                            Role::Button,
                            action(move |ev| {
                                if hides {
                                    ev.set(shown, StateValue::Bool(false));
                                }
                                (dismiss.borrow_mut())(ev);
                            }),
                        );
                        cx.semantics(
                            flat.node,
                            Semantics::role(Role::Button).with_label("Dismiss"),
                        );
                    });
                }
            },
        );
        let mut sem = Semantics::role(Role::Status).with_label(self.title.as_str());
        if let Some(m) = &self.message {
            sem = sem.with_value(m.as_str());
        }
        sem.live = match self.tone {
            Tone::Error | Tone::Warning => LiveRegion::Assertive,
            Tone::Info | Tone::Success => LiveRegion::Polite,
        };
        cx.semantics(root, sem);
        let root = root.id();
        cx.structure(|s| {
            s.store.add_structure_hook(root, [shown], move |s, _| {
                let on = matches!(s.states.get(shown), Some(StateValue::Bool(true)));
                s.store.set_hidden(root, !on);
            });
        });
        root
    }
}

/// What an empty view shows. See the [module docs](self).
pub struct EmptyState {
    glyph: Option<String>,
    title: String,
    message: Option<String>,
    action: Option<(String, Action)>,
}

/// An empty state titled `title`.
pub fn empty_state(title: impl Into<String>) -> EmptyState {
    EmptyState {
        glyph: None,
        title: title.into(),
        message: None,
        action: None,
    }
}

impl EmptyState {
    /// A large glyph above the title (an emoji or a symbol font's character).
    pub fn glyph(mut self, glyph: impl Into<String>) -> Self {
        self.glyph = Some(glyph.into());
        self
    }

    /// A line or more under the title.
    pub fn message(mut self, message: impl Into<String>) -> Self {
        self.message = Some(message.into());
        self
    }

    /// A primary button captioned `caption` running `run`.
    pub fn action(
        mut self,
        caption: impl Into<String>,
        run: impl FnMut(&mut EventCx<'_>) + 'static,
    ) -> Self {
        self.action = Some((caption.into(), action(run)));
        self
    }
}

impl Component for EmptyState {
    fn build(&self, cx: &mut BuildCx<'_>) {
        self.build_parts(cx);
    }
}

impl EmptyState {
    /// Builds the empty state, returning its column.
    pub fn build_parts(&self, cx: &mut BuildCx<'_>) -> NodeId {
        let quiet = ColorToken::Foreground.alpha(0.6);
        let root = cx.flex(
            FlexStyle {
                axis: Axis::Column,
                gap: 8.0,
                padding: Inset::all(24.0),
                align: Align::Center,
                justify: Justify::Center,
                size: Sizing::fill(),
                style: BoxStyle::NONE,
            },
            |cx| {
                if let Some(g) = &self.glyph {
                    caption_leaf(cx, line(g, 48.0, quiet));
                }
                let ink = ColorToken::Foreground.rgba();
                caption_leaf(cx, weighted(&self.title, 18.0, ink, FontWeight(600)));
                if let Some(m) = &self.message {
                    let mut request = line(m, 14.0, quiet);
                    request.style.align = TextAlign::Center;
                    paragraph(cx, request);
                }
                if let Some((caption, run)) = &self.action {
                    flat_button(
                        cx,
                        caption,
                        FlatLook::primary(),
                        Role::Button,
                        Rc::clone(run),
                    );
                }
            },
        );
        let mut sem = Semantics::role(Role::Group).with_label(self.title.as_str());
        if let Some(m) = &self.message {
            sem = sem.with_value(m.as_str());
        }
        cx.semantics(root, sem);
        root.id()
    }
}
