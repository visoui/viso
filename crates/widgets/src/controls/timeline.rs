//! The [`Timeline`] control — events down a rail, each a dot with its time,
//! title and detail.
//!
//! Each event sits beside a dot on a vertical rail joining it to the next;
//! a done event's dot is filled, a pending one's hollow, the current one's
//! ringed in the accent. The list is a list of list items, each announcing
//! its title, time and whether it is done; it takes no input of its own.
//!
//! ```
//! use viso_widgets::{timeline, TimelineEvent};
//! use viso_ui::{SemanticProjector, BuildCx, BindingTable, Component, NodeStore, StateStore, TextEdits, VirtualLists};
//!
//! let order = timeline()
//!     .event(TimelineEvent::done("Ordered").time("Mon 9:12"))
//!     .event(TimelineEvent::current("Shipped").detail("In transit to the hub"))
//!     .event(TimelineEvent::pending("Delivered"));
//!
//! let mut store = NodeStore::new();
//! let mut states = StateStore::new();
//! let mut bindings = BindingTable::new();
//! let mut lists = VirtualLists::new();
//! let mut text_edits = TextEdits::new();
//! let mut projectors = SemanticProjector::new();
//! let mut cx = BuildCx::with_reactive(&mut store, &mut states, &mut bindings, &mut lists, &mut text_edits, &mut projectors);
//! order.build(&mut cx);
//! ```

use viso_ui::{
    Align, Axis, BoxStyle, BuildCx, ColorToken, Component, FlexStyle, Inset, Justify, LeafStyle,
    Length, Rgba, Role, Semantics, Sizing,
};

use super::pressable::{outlined, stack};
use crate::text::label;

/// Where a [`TimelineEvent`] stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventState {
    /// It happened.
    Done,
    /// It is happening.
    Current,
    /// It is still to come.
    Pending,
}

/// One event of a [`Timeline`].
#[derive(Debug, Clone, PartialEq)]
pub struct TimelineEvent {
    title: String,
    time: Option<String>,
    detail: Option<String>,
    state: EventState,
}

impl TimelineEvent {
    /// An event titled `title` standing as `state`.
    pub fn new(title: impl Into<String>, state: EventState) -> Self {
        TimelineEvent {
            title: title.into(),
            time: None,
            detail: None,
            state,
        }
    }

    /// A done event.
    pub fn done(title: impl Into<String>) -> Self {
        Self::new(title, EventState::Done)
    }

    /// The current event.
    pub fn current(title: impl Into<String>) -> Self {
        Self::new(title, EventState::Current)
    }

    /// A pending event.
    pub fn pending(title: impl Into<String>) -> Self {
        Self::new(title, EventState::Pending)
    }

    /// When it happened or will.
    pub fn time(mut self, time: impl Into<String>) -> Self {
        self.time = Some(time.into());
        self
    }

    /// A line or more about it.
    pub fn detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into());
        self
    }
}

/// The look of a [`Timeline`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TimelineStyle {
    /// The rail and the done dots.
    pub rail: Rgba,
    /// The current dot's ring.
    pub accent: Rgba,
    /// The titles.
    pub ink: Rgba,
    /// The times and details.
    pub quiet: Rgba,
}

impl Default for TimelineStyle {
    fn default() -> Self {
        TimelineStyle {
            rail: ColorToken::Foreground.alpha(0.3),
            accent: ColorToken::Primary.rgba(),
            ink: ColorToken::Foreground.rgba(),
            quiet: ColorToken::Foreground.alpha(0.6),
        }
    }
}

/// Events down a rail. See the [module docs](self).
#[derive(Debug, Clone, Default)]
pub struct Timeline {
    events: Vec<TimelineEvent>,
    style: TimelineStyle,
}

/// A timeline with no events yet.
pub fn timeline() -> Timeline {
    Timeline::default()
}

impl Timeline {
    /// Add `event` at the end.
    pub fn event(mut self, event: TimelineEvent) -> Self {
        self.events.push(event);
        self
    }

    /// Replace the whole [`TimelineStyle`].
    pub fn style(mut self, style: TimelineStyle) -> Self {
        self.style = style;
        self
    }
}

impl Component for Timeline {
    fn build(&self, cx: &mut BuildCx<'_>) {
        let st = self.style;
        let last = self.events.len().saturating_sub(1);
        let root = cx.flex(stack(Axis::Column, 0.0, Align::Stretch), |cx| {
            for (i, event) in self.events.iter().enumerate() {
                let item = cx.flex(
                    FlexStyle {
                        axis: Axis::Row,
                        gap: 12.0,
                        padding: Inset::all(0.0),
                        align: Align::Stretch,
                        justify: Justify::Start,
                        size: Sizing {
                            width: Length::fill(),
                            height: Length::Fit,
                        },
                        style: BoxStyle::NONE,
                    },
                    |cx| {
                        cx.flex(stack(Axis::Column, 0.0, Align::Center), |cx| {
                            let dot = match event.state {
                                EventState::Done => BoxStyle::solid(st.rail).with_radius(6.0),
                                EventState::Current => {
                                    outlined(ColorToken::Background.rgba(), 6.0, 3.0, st.accent)
                                }
                                EventState::Pending => {
                                    outlined(ColorToken::Background.rgba(), 6.0, 2.0, st.rail)
                                }
                            };
                            cx.leaf(LeafStyle {
                                size: Sizing::fixed(12.0, 12.0),
                                style: dot,
                            });
                            if i != last {
                                cx.leaf(LeafStyle {
                                    size: Sizing {
                                        width: Length::Fixed(2.0),
                                        height: Length::fill(),
                                    },
                                    style: BoxStyle::solid(st.rail),
                                });
                            }
                        });
                        cx.flex(
                            FlexStyle {
                                padding: Inset {
                                    left: 0.0,
                                    top: 0.0,
                                    right: 0.0,
                                    bottom: 16.0,
                                },
                                ..stack(Axis::Column, 2.0, Align::Start)
                            },
                            |cx| {
                                label(event.title.as_str())
                                    .font_size(15.0)
                                    .color(st.ink)
                                    .build(cx);
                                if let Some(time) = &event.time {
                                    label(time.as_str())
                                        .font_size(12.0)
                                        .color(st.quiet)
                                        .build(cx);
                                }
                                if let Some(detail) = &event.detail {
                                    label(detail.as_str())
                                        .font_size(13.0)
                                        .color(st.quiet)
                                        .wrap()
                                        .build(cx);
                                }
                            },
                        );
                    },
                );
                let state = match event.state {
                    EventState::Done => "done",
                    EventState::Current => "current",
                    EventState::Pending => "pending",
                };
                let value = match &event.time {
                    Some(t) => format!("{t}, {state}"),
                    None => state.to_owned(),
                };
                let mut sem = Semantics::role(Role::ListItem)
                    .with_label(event.title.as_str())
                    .with_value(value);
                sem.merged = true;
                cx.semantics(item, sem);
            }
        });
        cx.semantics(root, Semantics::role(Role::List).with_label("Timeline"));
    }
}
