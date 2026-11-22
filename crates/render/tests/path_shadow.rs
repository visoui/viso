//! A path's shadow, blurred and spread, draws as the exact Gaussian blur of
//! its silhouette: a drop shadow under the fill, displaced by its offset; an
//! inner one over it, inside the shape and outside its moved, shrunk hole.

use viso_gpu::{CpuRaster, GpuBackend, TextureDesc, TextureFormat};
use viso_render::{Path, PathCmd, PathPaint, PathShadow, Point, Primitive, Rect, Renderer, Rgba};

const W: u32 = 96;
const H: u32 = 80;
const GREY: Rgba = Rgba::new(0.5, 0.5, 0.5, 1.0);
const BLACK: Rgba = Rgba::new(0.0, 0.0, 0.0, 1.0);
const BOX: Rect = Rect {
    x: 24.0,
    y: 20.0,
    w: 40.0,
    h: 32.0,
};

fn drawn(prims: &[Primitive]) -> Vec<u8> {
    let mut gpu = CpuRaster::new();
    let mut renderer = Renderer::new(&mut gpu, TextureFormat::Bgra8Unorm);
    renderer.set_surface_size([W as f32, H as f32], 1.0);
    renderer.upload(&mut gpu, prims);
    let target = gpu.create_texture(&TextureDesc {
        width: W,
        height: H,
        format: TextureFormat::Bgra8Unorm,
        render_target: true,
        label: "path shadow",
    });
    renderer.render_to_texture(&mut gpu, target, [1.0; 4], [W as f32, H as f32]);
    gpu.read_texture(target)
}

/// The box as a path, filled by `fill`, casting `shadow`.
fn path(fill: Option<Rgba>, shadow: PathShadow) -> Primitive {
    let Rect { x, y, w, h } = BOX;
    Primitive::Path(Box::new(Path {
        cmds: vec![
            PathCmd::MoveTo(Point::new(x, y)),
            PathCmd::LineTo(Point::new(x + w, y)),
            PathCmd::LineTo(Point::new(x + w, y + h)),
            PathCmd::LineTo(Point::new(x, y + h)),
            PathCmd::Close,
        ],
        fill,
        stroke: None,
        shadow: Some(shadow),
        paint: PathPaint::default(),
    }))
}

/// The error function, to 1.5e-7.
fn erf(x: f64) -> f64 {
    let t = 1.0 / (1.0 + 0.327_591_1 * x.abs());
    let poly = t
        * (0.254_829_592
            + t * (-0.284_496_736
                + t * (1.421_413_741 + t * (-1.453_152_027 + t * 1.061_405_429))));
    (1.0 - poly * (-x * x).exp()).copysign(x)
}

/// How much of `[lo, hi)` a Gaussian of `sigma` centred on `at` weighs.
fn span(at: f64, lo: f64, hi: f64, sigma: f64) -> f64 {
    let phi = |v: f64| 0.5 * (1.0 + erf(v / (sigma * std::f64::consts::SQRT_2)));
    phi(hi - at) - phi(lo - at)
}

/// The exact coverage of `rect` blurred by `sigma` at the pixel `(x, y)`.
fn blurred(rect: Rect, sigma: f64, x: usize, y: usize) -> f64 {
    let (px, py) = (x as f64 + 0.5, y as f64 + 0.5);
    let (x0, y0) = (f64::from(rect.x), f64::from(rect.y));
    let (x1, y1) = (x0 + f64::from(rect.w), y0 + f64::from(rect.h));
    span(px, x0, x1, sigma) * span(py, y0, y1, sigma)
}

/// `rect` grown by `by` on every side.
fn grown(rect: Rect, by: f32) -> Rect {
    Rect {
        x: rect.x - by,
        y: rect.y - by,
        w: rect.w + 2.0 * by,
        h: rect.h + 2.0 * by,
    }
}

/// The largest difference, in levels, between the drawn black shadow over
/// white and `alpha`, and how many pixels are more than 4 levels apart.
fn against(px: &[u8], alpha: impl Fn(usize, usize) -> f64) -> (f64, usize) {
    let mut most = 0.0f64;
    let mut over = 0;
    for y in 0..H as usize {
        for x in 0..W as usize {
            let want = 255.0 * (1.0 - alpha(x, y));
            let got = f64::from(px[(y * W as usize + x) * 4]);
            let d = (got - want).abs();
            most = most.max(d);
            over += usize::from(d > 4.0);
        }
    }
    (most, over)
}

fn drop_shadow(offset: [f32; 2], sigma: f32, spread: f32) {
    let shadow = PathShadow {
        color: BLACK,
        offset,
        sigma,
        spread,
        inner: false,
    };
    let px = drawn(&[path(None, shadow)]);
    let cast = grown(
        Rect {
            x: BOX.x + offset[0],
            y: BOX.y + offset[1],
            ..BOX
        },
        spread,
    );
    let (most, over) = against(&px, |x, y| blurred(cast, f64::from(sigma), x, y));
    // Three boxes are near the Gaussian, not it: a few levels apart, and
    // never far. A grown corner is rounded by the spread, which the blur
    // all but hides.
    assert!(most <= 8.0, "{shadow:?}: {most} levels apart at most");
    assert!(
        over * 50 < (W * H) as usize,
        "{shadow:?}: {over} pixels apart"
    );
}

#[test]
fn a_blurred_spread_drop_shadow_is_the_gaussian_of_its_silhouette() {
    drop_shadow([3.0, 4.0], 4.0, 2.0);
    drop_shadow([-2.0, 1.0], 2.5, -3.0);
    drop_shadow([0.0, 0.0], 6.0, 0.0);
}

#[test]
fn an_inner_shadow_is_the_shape_outside_its_blurred_hole() {
    let shadow = PathShadow {
        color: BLACK,
        offset: [0.0, 3.0],
        sigma: 3.0,
        spread: 1.0,
        inner: true,
    };
    let px = drawn(&[path(None, shadow)]);
    let hole = grown(
        Rect {
            y: BOX.y + 3.0,
            ..BOX
        },
        -1.0,
    );
    let inside = |x: usize, y: usize| {
        let (x, y) = (x as f32 + 0.5, y as f32 + 0.5);
        x > BOX.x && x < BOX.x + BOX.w && y > BOX.y && y < BOX.y + BOX.h
    };
    let (most, over) = against(&px, |x, y| {
        if inside(x, y) {
            1.0 - blurred(hole, 3.0, x, y)
        } else {
            0.0
        }
    });
    assert!(most <= 8.0, "{most} levels apart at most");
    assert!(over * 50 < (W * H) as usize, "{over} pixels apart");
}

#[test]
fn a_drop_shadow_lies_under_the_fill_and_an_inner_one_over_it() {
    let at = |px: &[u8], x: usize, y: usize| px[(y * W as usize + x) * 4];
    let cast = |inner| PathShadow {
        color: BLACK,
        offset: [0.0, 0.0],
        sigma: 3.0,
        spread: 0.0,
        inner,
    };
    let grey = drawn(&[path(Some(GREY), cast(false))]);
    // Inside, the opaque fill hides the drop shadow; outside it shows.
    assert_eq!(at(&grey, 44, 36), 128);
    assert_eq!(at(&grey, 25, 36), 128);
    assert!(at(&grey, 22, 36) < 200);
    let inner = drawn(&[path(Some(GREY), cast(true))]);
    // The inner shadow darkens the fill near its edge, not past it.
    assert!(at(&inner, 25, 36) < 100);
    assert_eq!(at(&inner, 44, 36), 128);
    assert_eq!(at(&inner, 22, 36), 255);
}
