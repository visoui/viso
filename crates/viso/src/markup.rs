//! The standard `Markdown` and `Html` widgets a `.vs` view names: the
//! [`Document`](viso_widgets::Document) widget, built in Rust for the view.
//!
//! The node's `source` is the document's text: a new one re-parses from
//! the first block it changes and rebuilds only the blocks whose source
//! changed. Its links' activations reach the node's standard `link` event
//! and open unless a handler keeps them. Its task boxes toggle only when
//! the view takes the change, binding `source` or handling `changed`:
//! each toggle writes the box's new state into the source and reports the
//! whole new text as `changed`. `selectable`, `font_size` and `color` build the
//! document again; it draws in the theme's colors.

use viso_behavior::Value;
use viso_ui::{BuildCx, ColorToken, Component, Length, NodeId, Rgba, Sizing, StructureCx};
use viso_view::{RustWidget, WidgetEvents, WidgetImpl};
use viso_widgets::{DocumentStyle, DocumentText, html, markdown};

/// The standard `Markdown` widget's implementation.
pub(crate) const MARKDOWN: WidgetImpl = WidgetImpl {
    name: "Markdown",
    new: || Box::new(Shown::new(false)),
};

/// The standard `Html` widget's implementation.
pub(crate) const HTML: WidgetImpl = WidgetImpl {
    name: "Html",
    new: || Box::new(Shown::new(true)),
};

/// Their own properties' places, as the schema declares them.
const SOURCE: usize = 0;
const SELECTABLE: usize = 1;
const FONT_SIZE: usize = 2;
const COLOR: usize = 3;

/// Their own `changed` event's place.
const CHANGED: usize = 0;

/// The body's size unless the view sets one, in dp.
const BODY: f32 = 14.0;

/// One document a view shows.
struct Shown {
    html: bool,
    text: DocumentText,
    selectable: bool,
    font_size: f32,
    color: Option<Rgba>,
    node: Option<NodeId>,
    events: Option<WidgetEvents>,
    /// A property the document is built with changed since it was built.
    stale: bool,
}

impl Shown {
    fn new(html: bool) -> Self {
        Shown {
            html,
            text: DocumentText::new(""),
            selectable: false,
            font_size: BODY,
            color: None,
            node: None,
            events: None,
            stale: false,
        }
    }

    /// The document as the node's properties say it, in the theme's colors.
    fn make(&self, cx: &mut BuildCx<'_>) {
        let style = DocumentStyle {
            font_size: self.font_size,
            color: self.color.unwrap_or_else(|| ColorToken::Foreground.rgba()),
            muted: ColorToken::Muted.rgba(),
            link: ColorToken::Primary.rgba(),
            rule: ColorToken::Outline.rgba(),
            table_header: ColorToken::Surface.rgba(),
            table_cell: ColorToken::Background.rgba(),
            size: Sizing {
                width: Length::fill(),
                height: Length::Fit,
            },
            ..DocumentStyle::default()
        };
        let mut document = if self.html {
            html(&self.text)
        } else {
            markdown(&self.text)
        }
        .style(style);
        if self.selectable {
            document = document.selectable();
        }
        if let Some(events) = self.events.clone().filter(|e| e.handles(CHANGED)) {
            let text = self.text.clone();
            document = document.on_task(move |ev, _, _| {
                events.fire(ev, CHANGED, Value::str(&*text.text()));
            });
        }
        document.build(cx);
    }

    /// Builds the document again inside the node, as the node's properties
    /// now say it.
    fn rebuild(&mut self, cx: &mut StructureCx<'_>) {
        self.stale = false;
        let Some(node) = self.node else { return };
        let kids: Vec<NodeId> = cx.store.arena().children(node).collect();
        let mut scratch = Vec::new();
        for kid in kids {
            cx.store.free_tree(kid, &mut *cx.effects, &mut scratch);
        }
        let mut build =
            BuildCx::with_parent(cx.store, cx.states, cx.bindings, node).with_lists(cx.lists);
        self.make(&mut build);
    }
}

/// A `MixedLength`'s size in dp: its `dp`, `px` and `sp` terms, and its
/// `em` of the body; none for anything else.
fn length(value: &Value) -> Option<f32> {
    let [dp, px, sp, em, _] = value.fields()? else {
        return None;
    };
    let term = |v: &Value| v.as_float().unwrap_or(0.0) as f32;
    Some(term(dp) + term(px) + term(sp) + term(em) * BODY)
}

impl RustWidget for Shown {
    fn build(&mut self, _cx: &mut BuildCx<'_>, node: NodeId, events: &WidgetEvents) {
        self.node = Some(node);
        self.events = Some(events.clone());
        // Built once its first values are in, in `settled`.
        self.stale = true;
    }

    fn set(&mut self, cx: &mut StructureCx<'_>, property: usize, value: &Value) {
        match property {
            SOURCE => {
                let source = value.as_str().unwrap_or_default();
                if *self.text.text() != *source {
                    self.text.set(&mut *cx.states, source);
                }
            }
            SELECTABLE => {
                let selectable = value.as_int().is_some_and(|n| n != 0);
                if selectable != self.selectable {
                    self.selectable = selectable;
                    self.stale = true;
                }
            }
            FONT_SIZE => {
                let size = length(value).filter(|s| *s > 0.0).unwrap_or(BODY);
                if size != self.font_size {
                    self.font_size = size;
                    self.stale = true;
                }
            }
            COLOR => {
                let color = value.as_int().map(Rgba::from_packed);
                if color != self.color {
                    self.color = color;
                    self.stale = true;
                }
            }
            _ => {}
        }
    }

    fn settled(&mut self, cx: &mut StructureCx<'_>) {
        if self.stale {
            self.rebuild(cx);
        }
    }
}
