//! The first interactive Viso app: a counter, in plain Rust.
//!
//! The count is one reactive state cell. The buttons write it; a structure
//! hook bound to the cell shows it, so a click re-shapes exactly the number's
//! node and nothing else is rebuilt. The number carries a `Label` role whose
//! text is the count, so assistive technology reads it as it changes.
//!
//! Its text is drawn in the face it carries, `assets/fonts`: Noto Sans cut
//! down to ASCII and the minus sign, a few kilobytes, so it reads the same
//! on every platform, in a browser and headless.

use viso::prelude::*;
use viso::ui::{FontSize, Length, TextStyle};

struct Counter;

impl Application for Counter {
    fn new(cx: &mut AppCx) -> Self {
        // Its own face, so the text draws where the system offers none: in a
        // browser, headless.
        cx.use_packaged_fonts(viso::packaged_fonts!());
        Counter
    }

    fn window_config(&self) -> WindowConfig {
        WindowConfig {
            title: "Counter".to_owned(),
            size: (420.0, 320.0),
            ..WindowConfig::default()
        }
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        let count = cx.state_of(0i32);

        cx.flex(page_style(), |cx| {
            label("Clicks")
                .font_size(16.0)
                .color(srgb(0x9a, 0xa0, 0xad))
                .build(cx);

            // The number: a text leaf whose text the hook below keeps equal to
            // the count.
            let number = cx.leaf(LeafStyle {
                size: FIT,
                style: BoxStyle::NONE,
            });
            let number = cx.text_request(number, count_text(0));
            cx.semantics(number, Semantics::role(Role::Label).with_label("0"));
            let id = number.id();
            cx.structure(|s| {
                s.store.add_structure_hook([count.id()], move |s, _| {
                    let n = count.get(&mut *s.states).unwrap_or_default();
                    s.store.set_text(id, count_text(n));
                    s.store
                        .set_semantics(id, Semantics::role(Role::Label).with_label(n.to_string()));
                });
            });

            cx.flex(row_style(), |cx| {
                cx.component(
                    &button("−")
                        .style(button_style(srgb(0x3a, 0x3f, 0x4b), srgb(0x47, 0x4d, 0x5b)))
                        .on_click(move |ev| {
                            count.update(ev, |n| n - 1);
                        }),
                );
                cx.component(
                    &button("Reset")
                        .style(button_style(srgb(0x3a, 0x3f, 0x4b), srgb(0x47, 0x4d, 0x5b)))
                        .on_click(move |ev| {
                            count.set(ev, 0);
                        }),
                );
                cx.component(
                    &button("+")
                        .style(button_style(srgb(0x3b, 0x6e, 0xf6), srgb(0x55, 0x82, 0xf8)))
                        .on_click(move |ev| {
                            count.update(ev, |n| n + 1);
                        }),
                );
            });
        });
    }
}

/// A box as large as what it holds.
const FIT: Sizing = Sizing {
    width: Length::Fit,
    height: Length::Fit,
};

/// The page: the title, the number and the buttons, centered on a dark
/// background filling the window.
fn page_style() -> FlexStyle {
    FlexStyle {
        axis: Axis::Column,
        gap: 12.0,
        padding: Inset::all(24.0),
        align: Align::Center,
        justify: Justify::Center,
        size: Sizing::fill(),
        style: BoxStyle::solid(srgb(0x1c, 0x1f, 0x26)),
        ..Default::default()
    }
}

/// The buttons' row.
fn row_style() -> FlexStyle {
    FlexStyle {
        axis: Axis::Row,
        gap: 12.0,
        align: Align::Center,
        size: FIT,
        ..Default::default()
    }
}

/// A button of `fill`, lit to `hover` under the pointer.
fn button_style(fill: Rgba, hover: Rgba) -> ButtonStyle {
    ButtonStyle {
        size: Sizing::fixed(88.0, 44.0),
        background: BoxStyle::solid(fill).with_radius(10.0),
        hover: BoxStyle::solid(hover).with_radius(10.0),
        pressed: BoxStyle::solid(fill).with_radius(10.0),
        ..ButtonStyle::default()
    }
}

/// The number's text showing `n`.
fn count_text(n: i32) -> TextRequest {
    TextRequest {
        text: n.to_string(),
        font_size: FontSize::Fixed(72.0),
        color: srgb(0xf2, 0xf4, 0xf8),
        soft_wrap: false,
        locale: None,
        style: TextStyle::default(),
        spans: Vec::new(),
    }
}

/// A color as CSS writes it (sRGB, `#rrggbb`), in the linear light `Rgba`
/// holds.
fn srgb(r: u8, g: u8, b: u8) -> Rgba {
    let linear = |c: u8| {
        let c = f32::from(c) / 255.0;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    Rgba {
        r: linear(r),
        g: linear(g),
        b: linear(b),
        a: 1.0,
    }
}

fn main() {
    viso::run::<Counter>();
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use viso_image::snapshot::{Image, compare};

    /// The launch frame, headless on a host whose windows fill the screen,
    /// as `golden/counter.png` holds it: the frame a browser tab of the same
    /// size shows, drawn by WebGPU or by the CPU.
    #[test]
    fn the_launch_frame_matches_its_golden() {
        let app = viso::__test_support::drive_scripted_full_screen::<super::Counter>(
            vec![],
            Duration::from_millis(16),
        );
        let (w, h, bgra) = app.pixels().expect("the window has a surface");
        let image = Image::from_bgra8(w, h, &bgra);
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("golden/counter.png");
        if std::env::var_os("BLESS").is_some() {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, image.to_png()).unwrap();
            return;
        }
        let golden = Image::from_png(&std::fs::read(&path).expect("the golden exists; BLESS=1"))
            .expect("the golden decodes");
        let comparison = compare(&golden, &image, 0.0);
        assert!(
            comparison.same_size && comparison.differing == 0,
            "the frame departs from its golden: {comparison:?}"
        );
    }
}
