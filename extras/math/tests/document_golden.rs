//! A Markdown document's math set through the whole stack: inline formulas
//! as boxes in their lines, which grow to hold them, and displayed ones on
//! their own lines, centered, one too wide for the page cut to it to
//! scroll — matching a blessed golden.

use std::time::Duration;

use viso::__test_support::{drive_scripted, golden};
use viso::platform::{RawEvent, WindowId};
use viso::prelude::*;
use viso::ui::{Axis, BoxStyle, FlexStyle, Inset, Rgba, Sizing};
use viso::widgets::markdown;
use viso_latex::LatexMath;

const STEP: Duration = Duration::from_millis(16);
const WIN: WindowId = WindowId(1);
const W: u32 = 420;
const H: u32 = 300;
const TOL: u8 = 2;

const DOC: &str = "Roots of $ax^2 + bx + c$ are\n\n\
    $$x = \\frac{-b \\pm \\sqrt{b^2 - 4ac}}{2a}$$\n\n\
    and $\\sum_{k=1}^n k = \\frac{n(n+1)}{2}$ holds, so $e^{i\\pi} + 1 = 0$.\n\n\
    $$(a_1 + a_2 + a_3 + a_4 + a_5 + a_6 + a_7 + a_8 + a_9 + a_{10} + a_{11} + a_{12})^2$$";

struct Doc;

impl Application for Doc {
    fn new(cx: &mut AppCx) -> Self {
        cx.load_font(
            &include_bytes!("../../../crates/text/tests/fixtures/DejaVuSans-subset.ttf")[..],
        );
        Doc
    }

    fn window_config(&self) -> viso::ui::WindowConfig {
        viso::ui::WindowConfig {
            caption: false,
            size: (f64::from(W), f64::from(H)),
            ..Default::default()
        }
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        cx.flex(
            FlexStyle {
                axis: Axis::Column,
                padding: Inset::all(16.0),
                size: Sizing::fill(),
                style: BoxStyle::solid(Rgba::new(1.0, 1.0, 1.0, 1.0)),
                ..FlexStyle::default()
            },
            |cx| {
                markdown(DOC).math(LatexMath::new()).build(cx);
            },
        );
    }
}

#[test]
fn a_document_s_math_matches_golden() {
    let script = std::iter::repeat_n(RawEvent::RedrawRequested { window: WIN }, 6).collect();
    let app = drive_scripted::<Doc>(script, STEP);
    let (w, h, bgra) = app.pixels().expect("a surface");
    assert_eq!((w, h), (W, H));
    golden::check_bgra8(
        &golden::path(env!("CARGO_MANIFEST_DIR"), "document"),
        W,
        H,
        &bgra,
        TOL,
    );
}
