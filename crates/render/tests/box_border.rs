//! A box's border beyond one width and one color, drawn: each side in its
//! color parted on the corner's diagonal, whole dashes and round dots with
//! one on every corner, laid inside, astride or outside the edge, its curve
//! on the fill's, a hairline at full strength, painted by a gradient, and
//! the device drawing it as the CPU raster does.

use std::sync::Arc;

use viso_gpu::{CpuRaster, GpuBackend, TextureDesc, TextureFormat, TextureId};
use viso_render::{
    AnalyticRRect, Border, BorderAlign, BorderStyle, BoxBorder, Corners, GradientPaint,
    GradientStop, Point, Primitive, Rect, Renderer, Rgba,
};

const W: u32 = 128;
const H: u32 = 96;

const WHITE: Rgba = Rgba::new(1.0, 1.0, 1.0, 1.0);
const RED: Rgba = Rgba::new(1.0, 0.0, 0.0, 1.0);
const GREEN: Rgba = Rgba::new(0.0, 1.0, 0.0, 1.0);
const BLUE: Rgba = Rgba::new(0.0, 0.0, 1.0, 1.0);

/// `scene` drawn into an sRGB byte target on `gpu`, over black, at `scale`.
fn draw<B: GpuBackend>(gpu: &mut B, scene: &[Primitive], scale: f32) -> TextureId {
    draw_into(gpu, TextureFormat::Bgra8UnormSrgb, scene, scale)
}

/// `scene` drawn into a target of `format` on `gpu`, over black, at `scale`.
fn draw_into<B: GpuBackend>(
    gpu: &mut B,
    format: TextureFormat,
    scene: &[Primitive],
    scale: f32,
) -> TextureId {
    let mut renderer = Renderer::new(gpu, format);
    renderer.set_surface_size([W as f32 / scale, H as f32 / scale], scale);
    renderer.upload(gpu, scene);
    let target = gpu.create_texture(&TextureDesc {
        width: W,
        height: H,
        format,
        render_target: true,
        label: "border",
    });
    renderer.render_to_texture(gpu, target, [0.0, 0.0, 0.0, 1.0], [W as f32, H as f32]);
    target
}

/// `scene` drawn on the CPU raster at one pixel a point, as BGRA bytes.
fn picture(scene: &[Primitive]) -> Vec<u8> {
    let mut gpu = CpuRaster::new();
    let target = draw(&mut gpu, scene, 1.0);
    gpu.read_texture(target)
}

/// `scene` drawn on the CPU raster into a linear byte target, so a byte is
/// coverage.
fn coverage(scene: &[Primitive]) -> Vec<u8> {
    let mut gpu = CpuRaster::new();
    let target = draw_into(&mut gpu, TextureFormat::Bgra8Unorm, scene, 1.0);
    gpu.read_texture(target)
}

/// The red, green and blue bytes at `(x, y)`.
fn rgb(bytes: &[u8], x: u32, y: u32) -> [u8; 3] {
    let i = ((y * W + x) * 4) as usize;
    [bytes[i + 2], bytes[i + 1], bytes[i]]
}

/// A white border `width` points wide round `rect`, sharp, solid, inside.
fn border(rect: Rect, width: f32) -> BoxBorder {
    BoxBorder::new(
        rect,
        Corners::SHARP,
        Border {
            width,
            color: WHITE,
        },
    )
}

fn one(b: BoxBorder) -> Vec<Primitive> {
    vec![Primitive::Border(Box::new(b))]
}

#[test]
fn each_side_takes_its_color_and_the_corners_part_on_the_diagonal() {
    let b = BoxBorder {
        colors: [RED, GREEN, BLUE, WHITE],
        ..border(Rect::new(16.0, 16.0, 96.0, 64.0), 8.0)
    };
    let bytes = picture(&one(b));
    assert_eq!(rgb(&bytes, 64, 19), [255, 0, 0], "top");
    assert_eq!(rgb(&bytes, 108, 48), [0, 255, 0], "right");
    assert_eq!(rgb(&bytes, 64, 76), [0, 0, 255], "bottom");
    assert_eq!(rgb(&bytes, 19, 48), [255, 255, 255], "left");
    // Either side of the top-left corner's diagonal.
    assert_eq!(rgb(&bytes, 21, 18), [255, 0, 0]);
    assert_eq!(rgb(&bytes, 18, 21), [255, 255, 255]);
    assert_eq!(rgb(&bytes, 64, 48), [0; 3], "inside");
    assert_eq!(rgb(&bytes, 64, 14), [0; 3], "outside");
}

/// The runs of lit pixels along row `y` from `x0` to `x1`.
fn runs(bytes: &[u8], y: u32, x0: u32, x1: u32) -> Vec<(u32, u32)> {
    let mut runs = Vec::new();
    let mut start = None;
    for x in x0..x1 {
        let lit = rgb(bytes, x, y)[0] > 127;
        match (lit, start) {
            (true, None) => start = Some(x),
            (false, Some(s)) => {
                runs.push((s, x));
                start = None;
            }
            _ => {}
        }
    }
    if let Some(s) = start {
        runs.push((s, x1));
    }
    runs
}

#[test]
fn a_dashed_side_holds_whole_dashes_with_one_on_each_corner() {
    let b = BoxBorder {
        style: BorderStyle::Dashed,
        ..border(Rect::new(8.0, 8.0, 112.0, 80.0), 4.0)
    };
    let bytes = coverage(&one(b.clone()));
    // The top's middle runs 108 points between its corners' middles: five
    // periods of a dash 12 and a gap 8, stretched to 21.6, a dash centered
    // on each corner.
    let top = runs(&bytes, 10, 0, W);
    assert_eq!(top.len(), 6, "{top:?}");
    assert_eq!(top[0].0, 8, "the corner's dash starts the side: {top:?}");
    assert_eq!(top[5].1, 120, "and ends it: {top:?}");
    let widths: Vec<u32> = top[1..5].iter().map(|(a, b)| b - a).collect();
    assert!(widths.iter().all(|w| (12..=14).contains(w)), "{top:?}");
    // The sides mirror each other.
    for (a, b) in top.iter().zip(top.iter().rev()) {
        assert_eq!(a.0 - 8, 120 - b.1, "{top:?}");
    }
    // A phase of half a period moves a gap onto each corner.
    let moved = coverage(&one(BoxBorder { phase: 10.0, ..b }));
    assert_eq!(rgb(&moved, 9, 10), [0; 3]);
    assert_eq!(runs(&moved, 10, 0, W).len(), 5);
}

#[test]
fn dots_are_round_and_one_sits_on_each_corner() {
    let b = BoxBorder {
        style: BorderStyle::Dotted,
        ..border(Rect::new(8.0, 8.0, 112.0, 80.0), 6.0)
    };
    let bytes = picture(&one(b));
    // The corner's dot about the middle of the corner, (11, 11).
    assert_eq!(rgb(&bytes, 11, 11), [255; 3]);
    // Round: its box's corner is dark, its middle's row lit to its edge.
    assert!(rgb(&bytes, 13, 8)[0] < 100, "{:?}", rgb(&bytes, 13, 8));
    assert!(rgb(&bytes, 13, 11)[0] > 200);
    // Dots two widths apart along the top, over 108 points: nine gaps.
    let top = runs(&bytes, 11, 0, W);
    assert_eq!(top.len(), 10, "{top:?}");
}

#[test]
fn the_border_lies_inside_astride_or_outside_the_edge() {
    let rect = Rect::new(32.0, 24.0, 64.0, 48.0);
    let lit = |align: BorderAlign, x: u32| {
        let b = BoxBorder {
            align,
            // Two colors, so it does not draw as a plain border.
            colors: [WHITE, WHITE, WHITE, Rgba::new(1.0, 1.0, 1.0, 0.999)],
            ..border(rect, 4.0)
        };
        rgb(&picture(&one(b)), x, 48)[0] > 127
    };
    // The left edge is at x = 32.
    assert!(lit(BorderAlign::Inside, 33) && !lit(BorderAlign::Inside, 30));
    assert!(lit(BorderAlign::Outside, 30) && !lit(BorderAlign::Outside, 33));
    assert!(lit(BorderAlign::Center, 31) && lit(BorderAlign::Center, 32));
    assert!(!lit(BorderAlign::Center, 29) && !lit(BorderAlign::Center, 35));
    // Outside, a rounded box's border keeps its curve a width out.
    let b = BoxBorder {
        align: BorderAlign::Outside,
        radius: Corners::uniform(8.0),
        ..border(rect, 4.0)
    };
    assert_eq!(b.bounds(), Rect::new(28.0, 20.0, 72.0, 56.0));
}

#[test]
fn a_plain_border_draws_as_a_rounded_rect() {
    let rect = Rect::new(20.5, 12.0, 80.0, 60.0);
    let b = BoxBorder {
        radius: Corners::uniform(6.0),
        ..border(rect, 3.0)
    };
    assert!(b.plain().is_some());
    let rrect = AnalyticRRect {
        rect,
        color: Rgba::TRANSPARENT,
        radius: Corners::uniform(6.0),
        border: Border {
            width: 3.0,
            color: WHITE,
        },
    };
    assert_eq!(
        picture(&one(b)),
        picture(&[Primitive::AnalyticRRect(rrect)])
    );
}

#[test]
fn a_rounded_border_keeps_to_the_fills_curve() {
    let rect = Rect::new(16.0, 12.0, 96.0, 72.0);
    let radius = Corners::uniform(10.0);
    let fill = coverage(&[Primitive::AnalyticRRect(AnalyticRRect {
        rect,
        color: WHITE,
        radius,
        border: Border::NONE,
    })]);
    // A side a little wider, so it is drawn as a strip.
    let b = BoxBorder {
        radius,
        widths: viso_math::Insets {
            top: 6.0,
            right: 6.0,
            bottom: 6.0,
            left: 6.5,
        },
        ..border(rect, 6.0)
    };
    let ring = coverage(&one(b));
    // On the outer edge's antialiasing the two agree.
    let mut compared = 0;
    for y in 0..H {
        for x in 0..W {
            let f = rgb(&fill, x, y)[0];
            if f > 20 && f < 235 {
                let r = rgb(&ring, x, y)[0];
                assert!(f.abs_diff(r) <= 12, "({x}, {y}): fill {f}, border {r}");
                compared += 1;
            }
        }
    }
    assert!(compared > 40, "{compared}");
}

#[test]
fn a_smooth_border_keeps_to_the_rounded_rects_edges_inside_and_out() {
    let rect = Rect::new(16.0, 12.0, 96.0, 72.0);
    let radius = Corners::uniform(10.0).shaped(viso_render::CornerShape::SMOOTH);
    let ring = |width: f32| {
        coverage(&[Primitive::AnalyticRRect(AnalyticRRect {
            rect,
            color: Rgba::TRANSPARENT,
            radius,
            border: Border {
                width,
                color: WHITE,
            },
        })])
    };
    let analytic = ring(6.0);
    // A side a hair wider, so it is drawn as a strip.
    let b = BoxBorder {
        radius,
        widths: viso_math::Insets {
            top: 6.0,
            right: 6.0,
            bottom: 6.0,
            left: 6.001,
        },
        ..border(rect, 6.0)
    };
    let strip = coverage(&one(b));
    // On both edges' antialiasing the strip keeps to the analytic ring,
    // whose inner edge is the curve of the radius less the border.
    let mut compared = 0;
    for y in 0..H {
        for x in 0..W {
            let f = rgb(&analytic, x, y)[0];
            if f > 20 && f < 235 {
                let r = rgb(&strip, x, y)[0];
                assert!(f.abs_diff(r) <= 12, "({x}, {y}): analytic {f}, strip {r}");
                compared += 1;
            }
        }
    }
    assert!(compared > 80, "{compared}");
}

#[test]
fn a_hairline_draws_at_full_strength() {
    let b = BoxBorder {
        colors: [WHITE, WHITE, WHITE, Rgba::new(1.0, 1.0, 1.0, 0.999)],
        ..border(Rect::new(10.0, 10.0, 100.0, 70.0), 1.0)
    };
    let bytes = picture(&one(b));
    for x in [20, 60, 100] {
        assert!(rgb(&bytes, x, 10)[0] >= 250, "{:?}", rgb(&bytes, x, 10));
        assert_eq!(rgb(&bytes, x, 9), [0; 3]);
        assert_eq!(rgb(&bytes, x, 11), [0; 3]);
    }
}

#[test]
fn a_gradient_paints_it_in_place_of_its_colors() {
    let rect = Rect::new(8.0, 8.0, 112.0, 80.0);
    let stop = |offset, color| GradientStop { offset, color };
    let b = BoxBorder {
        paint: Some(Arc::new(GradientPaint::linear(
            Point::new(8.0, 0.0),
            Point::new(120.0, 0.0),
            vec![stop(0.0, RED), stop(1.0, BLUE)],
        ))),
        ..border(rect, 6.0)
    };
    let bytes = picture(&one(b));
    let left = rgb(&bytes, 10, 48);
    let right = rgb(&bytes, 117, 48);
    assert!(left[0] > 240 && left[2] < 60, "{left:?}");
    assert!(right[2] > 240 && right[0] < 60, "{right:?}");
    let middle = rgb(&bytes, 64, 10);
    assert!(middle[0] > 100 && middle[2] > 100, "{middle:?}");
}

#[cfg(target_vendor = "apple")]
#[test]
fn the_device_draws_it_as_the_cpu_raster_does() {
    let rect = Rect::new(12.0, 10.0, 104.0, 76.0);
    for b in [
        BoxBorder {
            colors: [RED, GREEN, BLUE, WHITE],
            radius: Corners::uniform(9.0),
            ..border(rect, 5.0)
        },
        BoxBorder {
            style: BorderStyle::Dashed,
            radius: Corners::uniform(6.0),
            ..border(rect, 3.0)
        },
        BoxBorder {
            style: BorderStyle::Dotted,
            align: BorderAlign::Outside,
            ..border(rect, 4.0)
        },
    ] {
        let scene = one(b);
        let cpu = picture(&scene);
        let mut gpu = viso_gpu::MetalBackend::new();
        let target = draw(&mut gpu, &scene, 1.0);
        let metal = gpu.read_texture(target);
        // A dashed quad's distance along lies on one plane, so the device
        // and the raster take a dash end's slope alike.
        let far = cpu
            .iter()
            .zip(&metal)
            .filter(|(a, b)| a.abs_diff(**b) > 2)
            .count();
        assert_eq!(far, 0, "{far} channels more than 2 levels apart");
    }
}
