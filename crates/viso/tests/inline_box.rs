//! A span drawn as a box in its text's line: the facade sets it the box's
//! width, grows its line to the box's ascent and descent, and hands the box
//! to paint at the place it took.
#![cfg(feature = "headless")]

use std::time::Duration;

use viso::__test_support::drive_scripted;
use viso::platform::{RawEvent, WindowId};
use viso::prelude::*;
use viso::ui::{
    Axis, Component, Content, Drawing, FlexStyle, InlineBox, NodeId, Sizing, SpanStyle, Vec2,
};
use viso::widgets::{label, rich_text};

const STEP: Duration = Duration::from_millis(16);
const WIN: WindowId = WindowId(1);

const BOX_W: f32 = 40.0;
const BOX_ASCENT: f32 = 30.0;
const BOX_DESCENT: f32 = 12.0;

struct BoxApp;

impl Application for BoxApp {
    fn new(cx: &mut AppCx) -> Self {
        cx.load_font(&include_bytes!("../../text/tests/fixtures/DejaVuSans-subset.ttf")[..]);
        BoxApp
    }

    fn window_config(&self) -> viso::ui::WindowConfig {
        viso::ui::WindowConfig {
            caption: false,
            ..Default::default()
        }
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        cx.flex(
            FlexStyle {
                size: Sizing::fill(),
                axis: Axis::Column,
                ..FlexStyle::default()
            },
            |cx| {
                label("ab").font_size(14.0).build(cx);
                let inline = InlineBox {
                    width: BOX_W,
                    ascent: BOX_ASCENT,
                    descent: BOX_DESCENT,
                    drawing: Drawing::new(Vec::new(), Vec2::new(BOX_W, BOX_ASCENT + BOX_DESCENT)),
                };
                rich_text([
                    ("a", SpanStyle::default()),
                    ("\u{fffc}", SpanStyle::default().inline_box(inline)),
                    ("b", SpanStyle::default()),
                ])
                .font_size(14.0)
                .build(cx);
            },
        );
    }
}

fn redraw() -> RawEvent {
    RawEvent::RedrawRequested { window: WIN }
}

#[test]
fn a_boxed_span_takes_its_width_and_grows_its_line() {
    let app = drive_scripted::<BoxApp>(vec![redraw(), redraw()], STEP);
    let store = app.store();
    let root = app.root().expect("a root");
    let texts: Vec<NodeId> = store.arena().children(root).collect();
    let (plain, boxed) = (store.world(texts[0]), store.world(texts[1]));
    assert!(
        (boxed.w - plain.w - BOX_W).abs() < 1.0,
        "the box adds its width: {plain:?} {boxed:?}"
    );
    assert!(
        boxed.h >= (BOX_ASCENT + BOX_DESCENT) - 0.5,
        "the line holds the box: {boxed:?}"
    );
    let Some(Content::Text {
        ink,
        glyphs,
        baseline,
        ..
    }) = store.content_payload(texts[1])
    else {
        panic!("shaped text");
    };
    assert_eq!(glyphs.len(), 2, "the placeholder draws no glyph");
    assert!(*baseline >= BOX_ASCENT - 0.5, "the box sets the ascent");
    let ink = ink.as_ref().expect("the box rides in the ink");
    assert_eq!(ink.boxes.len(), 1);
    let at = ink.boxes[0].rect;
    assert!((at.w - BOX_W).abs() < 0.5, "{at:?}");
    assert!(
        (at.y + at.h - *baseline - BOX_DESCENT).abs() < 0.5,
        "{at:?}"
    );
    // Between the two letters.
    assert!(at.x > 0.0 && at.x + at.w < boxed.w, "{at:?}");
}
