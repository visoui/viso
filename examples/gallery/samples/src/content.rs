//! Content: Markdown and HTML documents, a skeleton standing in for a card
//! while it loads, and the glyphs the controls draw.

use viso::native::{Value, WidgetProperty};
use viso::ui::glyphs::{
    GLYPH, calendar_glyph, check, chevron_down, chevron_end, chevron_start, chevron_up,
    chevrons_up_down, clear, cross, dot, glyph_slot, magnifier,
};
use viso::ui::{
    Axis, BuildCx, ColorToken, Component, Handle, Length, NodeId, Role, Semantics, Sizing, StateId,
    StateValue, StructureCx,
};
use viso::widgets::{
    Document, DocumentText, html, markdown, placeholder, skeleton_circle, skeleton_text,
};

use crate::kit::{
    Events, Sample, boolean, boxed, filled, float, rebuild, string, strong, text, token,
};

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

pub static SKELETON_PROPS: [WidgetProperty; 1] = [WidgetProperty::new("loading", "Bool")];

/// A profile card, its skeleton shimmering in its place while it loads.
#[derive(Default)]
pub struct SkeletonSample {
    loading: Option<StateId>,
}

impl Sample for SkeletonSample {
    fn mount(&mut self, cx: &mut BuildCx<'_>, _node: NodeId, _events: Events) {
        let loading = cx.state(StateValue::Bool(true));
        self.loading = Some(loading);
        let card = boxed(ColorToken::Surface, 12.0, Some(ColorToken::Outline));
        let row = move |cx: &mut BuildCx<'_>, build: &dyn Fn(&mut BuildCx<'_>)| {
            cx.flex(
                viso::ui::FlexStyle {
                    size: Sizing {
                        width: Length::fill(),
                        height: Length::Fit,
                    },
                    align: viso::ui::Align::Center,
                    ..filled(Axis::Row, 14.0, 16.0, card)
                },
                |cx| build(cx),
            );
        };
        placeholder(loading)
            .label("Loading profile")
            .skeleton(move |cx| {
                row(cx, &|cx| {
                    skeleton_circle(48.0).build(cx);
                    skeleton_text(3).build(cx);
                });
            })
            .content(move |cx| {
                row(cx, &|cx| {
                    cx.flex(
                        viso::ui::FlexStyle {
                            size: Sizing::fixed(48.0, 48.0),
                            ..crate::kit::centered(boxed(ColorToken::Primary, 24.0, None))
                        },
                        |cx| text(cx, "AL", 16.0, ColorToken::OnPrimary),
                    );
                    cx.flex(
                        viso::ui::FlexStyle {
                            size: Sizing {
                                width: Length::fill(),
                                height: Length::Fit,
                            },
                            ..filled(Axis::Column, 4.0, 0.0, viso::ui::BoxStyle::NONE)
                        },
                        |cx| {
                            strong(cx, "Ada Lovelace", 15.0);
                            text(cx, "Analyst · London", 12.0, ColorToken::Muted);
                            text(
                                cx,
                                "Wrote the first program, 1843.",
                                13.0,
                                ColorToken::Foreground,
                            );
                        },
                    );
                });
            })
            .build(cx);
    }

    fn set(&mut self, cx: &mut StructureCx<'_>, property: usize, value: &Value) {
        if property == 0
            && let Some(loading) = self.loading
        {
            cx.states.set(loading, StateValue::Bool(boolean(value)));
        }
    }
}

pub static GLYPH_PROPS: [WidgetProperty; 1] = [WidgetProperty::new("size", "F64")];

type Draw = fn(&mut BuildCx<'_>, viso::ui::Rgba) -> Handle;

const GLYPHS: [(&str, Draw); 11] = [
    ("check", check),
    ("chevron_end", chevron_end),
    ("chevron_start", chevron_start),
    ("chevron_up", chevron_up),
    ("chevron_down", chevron_down),
    ("chevrons_up_down", chevrons_up_down),
    ("calendar", calendar_glyph),
    ("magnifier", magnifier),
    ("cross", cross),
    ("dot", dot),
    ("clear", |cx, ink| clear(cx, token(ColorToken::Muted), ink)),
];

/// The glyphs the controls draw, each in a tile under its name, drawn at the
/// size its page binds.
#[derive(Default)]
pub struct GlyphsSample {
    node: Option<NodeId>,
    size: f32,
}

impl GlyphsSample {
    fn make(&self, cx: &mut BuildCx<'_>) {
        let size = if self.size > 0.0 { self.size } else { 32.0 };
        let mut slots = Vec::new();
        let grid = cx.grid(
            viso::ui::GridStyle {
                columns: viso::ui::grid::repeated(4, viso::ui::TrackSizing::Fr(1.0)),
                column_gap: 8.0,
                row_gap: 8.0,
                size: Sizing {
                    width: Length::fill(),
                    height: Length::Fit,
                },
                ..viso::ui::GridStyle::default()
            },
            |cx| {
                for (name, draw) in GLYPHS {
                    let tile = cx.flex(
                        crate::kit::centered(boxed(
                            ColorToken::Surface,
                            10.0,
                            Some(ColorToken::Outline),
                        )),
                        |cx| {
                            cx.flex(
                                viso::ui::FlexStyle {
                                    size: Sizing::fixed(size, size),
                                    ..crate::kit::centered(viso::ui::BoxStyle::NONE)
                                },
                                |cx| {
                                    let slot = glyph_slot(cx, |cx| {
                                        draw(cx, token(ColorToken::Foreground));
                                    });
                                    slots.push(slot.id());
                                },
                            );
                            text(cx, name, 11.0, ColorToken::Muted);
                        },
                    );
                    cx.semantics(tile, Semantics::role(Role::Image).with_label(name));
                }
            },
        );
        cx.semantics(grid, Semantics::role(Role::List).with_label("Glyphs"));
        let scale = size / GLYPH;
        cx.structure(move |s| {
            for slot in slots {
                s.store.set_scale(slot, scale);
            }
        });
    }
}

impl Sample for GlyphsSample {
    fn mount(&mut self, cx: &mut BuildCx<'_>, node: NodeId, _events: Events) {
        self.node = Some(node);
        self.make(cx);
    }

    fn set(&mut self, cx: &mut StructureCx<'_>, property: usize, value: &Value) {
        let size = float(value) as f32;
        if property == 0 && size != self.size {
            self.size = size;
            if let Some(node) = self.node {
                rebuild(cx, node, |b| self.make(b));
            }
        }
    }
}
