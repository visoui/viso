//! A view drawn off screen into an image: as wide as asked and as tall as
//! its content, or as tall as asked, at the scale asked or the window's;
//! transparent where it draws nothing, its text in the window's fonts and
//! theme, and the window's own frame left as it was.
#![cfg(feature = "headless")]

use std::cell::RefCell;
use std::time::Duration;

use viso::__test_support::{drive_scripted, golden};
use viso::picture::{self, Image, Picture};
use viso::platform::{RawEvent, WindowId};
use viso::prelude::*;
use viso::services::Reply;
use viso::ui::{Axis, BoxStyle, FlexStyle, Inset, Rgba, Sizing};
use viso::widgets::label;

const STEP: Duration = Duration::from_millis(16);
const WIN: WindowId = WindowId(1);
const BLUE: Rgba = Rgba::new(0.1, 0.3, 0.9, 1.0);
const GREEN: Rgba = Rgba::new(0.0, 1.0, 0.0, 1.0);

thread_local! {
    static ASKED: RefCell<Vec<Picture>> = const { RefCell::new(Vec::new()) };
    static REPLIES: RefCell<Vec<Reply<Image>>> = const { RefCell::new(Vec::new()) };
}

/// A rounded blue card with a line of text in it.
fn card(cx: &mut BuildCx<'_>) {
    cx.flex(
        FlexStyle {
            axis: Axis::Column,
            padding: Inset::all(8.0),
            style: BoxStyle {
                radius: 6.0,
                ..BoxStyle::solid(BLUE)
            },
            ..FlexStyle::default()
        },
        |cx| {
            label("Shared").build(cx);
        },
    );
}

/// A blue swatch 40 dp by 20.
fn swatch(cx: &mut BuildCx<'_>) {
    cx.leaf(LeafStyle {
        size: Sizing::fixed(40.0, 20.0),
        style: BoxStyle::solid(BLUE),
    });
}

/// A green window that draws the pictures asked for once it is built.
struct Share;

impl Application for Share {
    fn new(cx: &mut AppCx) -> Self {
        cx.use_packaged_fonts(viso::packaged_fonts!("../text/tests/fixtures"));
        Share
    }

    fn window_config(&self) -> viso::ui::WindowConfig {
        viso::ui::WindowConfig {
            caption: false,
            size: (200.0, 100.0),
            ..Default::default()
        }
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        cx.leaf(LeafStyle {
            size: Sizing::fill(),
            style: BoxStyle::solid(GREEN),
        });
        for asked in ASKED.with(|a| std::mem::take(&mut *a.borrow_mut())) {
            let reply = picture::render(asked);
            REPLIES.with(|r| r.borrow_mut().push(reply));
        }
    }
}

/// The images `pictures` draw into, and the window's last frame: its
/// width and its BGRA bytes.
fn drawn(pictures: Vec<Picture>) -> (Vec<Image>, u32, Vec<u8>) {
    ASKED.with(|a| *a.borrow_mut() = pictures);
    let script = std::iter::repeat_n(RawEvent::RedrawRequested { window: WIN }, 12).collect();
    let app = drive_scripted::<Share>(script, STEP);
    let images = REPLIES.with(|r| {
        r.borrow_mut()
            .drain(..)
            .map(|mut reply| {
                reply
                    .try_take()
                    .expect("drawn by the end of the run")
                    .expect("a picture")
            })
            .collect()
    });
    let (width, _, bgra) = app.pixels().expect("a surface");
    (images, width, bgra)
}

fn at(image: &Image, x: u32, y: u32) -> [u8; 4] {
    let i = ((y * image.width + x) * 4) as usize;
    image.rgba[i..i + 4].try_into().unwrap()
}

#[test]
fn a_view_draws_into_an_image_as_tall_as_its_content() {
    let (images, width, frame) = drawn(vec![
        Picture::new(120.0, card).scale(2.0),
        Picture::new(120.0, swatch).height(60.0),
        Picture::new(120.0, card).height(60.0),
    ]);
    let [fit, tall, filled] = &images[..] else {
        panic!("three images, not {}", images.len())
    };

    // 120 dp at two device pixels a dp; the card, which fills, as tall as
    // its padding and its line.
    assert_eq!(fit.width, 240);
    assert!((50..80).contains(&fit.height), "{}", fit.height);
    assert_eq!(at(fit, 0, 0)[3], 0, "the rounded corner leaves it clear");
    // The card's blue, in sRGB.
    assert_eq!(at(fit, 6, fit.height / 2), [89, 149, 243, 255]);
    let ink = fit
        .rgba
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|p| p[3] == 255 && p[2] < 180)
        .count();
    assert!(ink > 40, "the text draws on the card: {ink} pixels");
    golden::check(&golden::path(env!("CARGO_MANIFEST_DIR"), "picture"), fit, 2);

    // At the window's scale, as tall as asked: the swatch at the top, clear
    // below it; the card fills it.
    let scale = tall.width as f32 / 120.0;
    assert_eq!(tall.height, (60.0 * scale).ceil() as u32);
    assert_eq!(at(tall, 2, 2)[3], 255);
    assert_eq!(at(tall, 2, tall.height - 1)[3], 0);
    assert_eq!(filled.height, tall.height);
    assert_eq!(at(filled, filled.width / 2, filled.height - 2)[3], 255);

    // The window still shows its own frame.
    let middle = ((width * 10 + width / 2) * 4) as usize;
    assert_eq!(&frame[middle..middle + 4], [0, 255, 0, 255]);
}
