//! Content: Markdown and HTML documents.

use viso::native::{Value, WidgetProperty};
use viso::ui::{BuildCx, ColorToken, Component, Length, NodeId, Sizing, StructureCx};
use viso::widgets::{Document, DocumentText, html, markdown};

use crate::kit::{Events, Sample, string, token};

pub static SOURCE_PROPS: [WidgetProperty; 1] = [WidgetProperty::new("source", "String")];

const MARKDOWN: &str = "# Release notes\n\
\n\
Viso **0.9** brings *adaptive layouts* and a faster text engine.\n\
\n\
## What is new\n\
\n\
- A split that folds into a stack when narrow\n\
- Menus with shortcuts and submenus\n\
- [ ] Dark theme polish\n\
- [x] Faster startup\n\
\n\
> Measure twice, cut once.\n\
\n\
```rust\n\
let total: u32 = items.iter().sum();\n\
```\n\
\n\
See [the guide](https://example.com/guide) for more.\n";

const HTML: &str = "<h2>Weekly digest</h2>\
<p>Three things happened this week, and <b>one</b> of them was <i>planned</i>.</p>\
<ul><li>The gallery gained a dock</li><li>Dates learned their weeks</li>\
<li>Menus open where you click</li></ul>\
<blockquote>Small steps, every day.</blockquote>\
<p>Read <a href=\"https://example.com/digest\">the full digest</a>.</p>";

/// A document showing the source its page binds, and its own sample until
/// the page binds one.
pub struct DocumentSample {
    text: DocumentText,
    html: bool,
}

impl DocumentSample {
    fn of(html: bool) -> Self {
        DocumentSample {
            text: DocumentText::new(if html { HTML } else { MARKDOWN }),
            html,
        }
    }
}

/// A Markdown document.
pub struct MarkdownSample(DocumentSample);

/// An HTML document.
pub struct HtmlSample(DocumentSample);

impl Default for MarkdownSample {
    fn default() -> Self {
        MarkdownSample(DocumentSample::of(false))
    }
}

impl Default for HtmlSample {
    fn default() -> Self {
        HtmlSample(DocumentSample::of(true))
    }
}

impl Sample for DocumentSample {
    fn mount(&mut self, cx: &mut BuildCx<'_>, _node: NodeId, _events: Events) {
        let text = self.text.clone();
        let document: Document = if self.html {
            html(text)
        } else {
            markdown(text)
        };
        document
            .font_size(14.0)
            .color(token(ColorToken::Foreground))
            .size(Sizing {
                width: Length::fill(),
                height: Length::Fit,
            })
            .selectable()
            .build(cx);
    }

    fn set(&mut self, cx: &mut StructureCx<'_>, property: usize, value: &Value) {
        if property == 0 {
            let source = string(value);
            if !source.is_empty() && *self.text.text() != *source {
                self.text.set(&mut *cx.states, source);
            }
        }
    }
}

impl Sample for MarkdownSample {
    fn mount(&mut self, cx: &mut BuildCx<'_>, node: NodeId, events: Events) {
        self.0.mount(cx, node, events);
    }

    fn set(&mut self, cx: &mut StructureCx<'_>, property: usize, value: &Value) {
        self.0.set(cx, property, value);
    }
}

impl Sample for HtmlSample {
    fn mount(&mut self, cx: &mut BuildCx<'_>, node: NodeId, events: Events) {
        self.0.mount(cx, node, events);
    }

    fn set(&mut self, cx: &mut StructureCx<'_>, property: usize, value: &Value) {
        self.0.set(cx, property, value);
    }
}
