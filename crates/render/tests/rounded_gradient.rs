//! A gradient masked to a rounded box: the fill a rounded box's gradient
//! background paints, its corners cut away and antialiased; and the same
//! fill drawn in a layer of its own.

use viso_gpu::{CpuRaster, GpuBackend, TextureDesc, TextureFormat};
use viso_render::{
    Corners, ExtendMode, Gradient, GradientKind, GradientStop, InterpolationSpace, LayerClip,
    Point, Primitive, Rect, Renderer, Rgba, RoundMask,
};

const W: u32 = 64;
const H: u32 = 64;

fn stop(offset: f32, r: f32, b: f32) -> GradientStop {
    GradientStop {
        offset,
        color: Rgba {
            r,
            g: 0.0,
            b,
            a: 1.0,
        },
    }
}

/// The BGRA8 picture of `gradient` over white.
fn draw(gradient: Gradient) -> Vec<u8> {
    paint(&[Primitive::Gradient(gradient)])
}

/// The BGRA8 picture of `primitives` over white.
fn paint(primitives: &[Primitive]) -> Vec<u8> {
    let mut gpu = CpuRaster::new();
    let mut renderer = Renderer::new(&mut gpu, TextureFormat::Bgra8Unorm);
    renderer.set_surface_size([W as f32, H as f32], 1.0);
    renderer.upload(&mut gpu, primitives);
    let target = gpu.create_texture(&TextureDesc {
        width: W,
        height: H,
        format: TextureFormat::Bgra8Unorm,
        render_target: true,
        label: "gradient",
    });
    renderer.render_to_texture(&mut gpu, target, [1.0, 1.0, 1.0, 1.0], [W as f32, H as f32]);
    gpu.read_texture(target)
}

fn pixel(picture: &[u8], x: u32, y: u32) -> [u8; 4] {
    let at = ((y * W + x) * 4) as usize;
    picture[at..at + 4].try_into().unwrap()
}

fn gradient(mask: Option<RoundMask>) -> Gradient {
    let rect = Rect::new(0.0, 0.0, W as f32, H as f32);
    Gradient {
        rect,
        kind: GradientKind::Linear,
        extend: ExtendMode::Clamp,
        p0: Point::new(0.0, 0.0),
        p1: Point::new(W as f32, 0.0),
        stops: vec![stop(0.0, 1.0, 0.0), stop(1.0, 0.0, 1.0)],
        interp: InterpolationSpace::LinearRgb,
        mask,
    }
}

#[test]
fn a_masked_gradient_cuts_its_corners_and_keeps_its_ramp() {
    let plain = draw(gradient(None));
    let rounded = draw(gradient(Some(RoundMask {
        rect: Rect::new(0.0, 0.0, W as f32, H as f32),
        radius: Corners::uniform(8.0),
    })));
    // A sharp box fills its corner; the rounded one leaves it white.
    assert_ne!(pixel(&plain, 1, 1), [255, 255, 255, 255]);
    assert_eq!(pixel(&rounded, 1, 1), [255, 255, 255, 255]);
    assert_eq!(pixel(&rounded, 62, 62), [255, 255, 255, 255]);
    // Inside the curve both draw the same ramp: red at the start, blue at
    // the end.
    for (x, y) in [(4, 32), (32, 32), (60, 32), (32, 2)] {
        assert_eq!(pixel(&rounded, x, y), pixel(&plain, x, y), "({x}, {y})");
    }
    let [b, _, r, _] = pixel(&rounded, 4, 32);
    assert!(r > 200 && b < 60, "{r} {b}");
    // The curve, the quad's (a 16 radius here), antialiases: a pixel on it
    // is part covered.
    let edge = pixel(&rounded, 5, 4);
    assert!(
        edge != [255, 255, 255, 255] && edge != pixel(&plain, 5, 4),
        "{edge:?}"
    );
}

/// The right half of the picture: a linear or radial gradient with a
/// rounded mask, its ramp across that half.
fn half(kind: GradientKind) -> Gradient {
    let rect = Rect::new(32.0, 8.0, 32.0, 48.0);
    let (p0, p1) = match kind {
        GradientKind::Linear => (Point::new(32.0, 0.0), Point::new(64.0, 0.0)),
        _ => (Point::new(48.0, 32.0), Point::new(16.0, 0.0)),
    };
    Gradient {
        rect,
        kind,
        extend: ExtendMode::Clamp,
        p0,
        p1,
        stops: vec![stop(0.0, 1.0, 0.0), stop(1.0, 0.0, 1.0)],
        interp: InterpolationSpace::LinearRgb,
        mask: Some(RoundMask {
            rect,
            radius: Corners::uniform(6.0),
        }),
    }
}

#[test]
fn a_gradient_in_a_layer_of_its_own_keeps_its_ramp_and_mask() {
    for kind in [GradientKind::Linear, GradientKind::Radial] {
        let flat = draw(half(kind));
        // All but invisibly translucent, over the right half only: the
        // layer is a pass of its own, its origin away from the surface's.
        let layered = paint(&[
            Primitive::Layer(LayerClip {
                clip: Rect::new(30.0, 4.0, 34.0, 56.0),
                opacity: 0.9999,
                blur_sigma: 0.0,
                backdrop_sigma: 0.0,
            }),
            Primitive::Gradient(half(kind)),
            Primitive::LayerEnd,
        ]);
        for (x, y) in [(34, 32), (48, 32), (62, 32), (48, 10), (33, 9), (62, 54)] {
            let (a, b) = (pixel(&flat, x, y), pixel(&layered, x, y));
            let off = a.iter().zip(b).map(|(a, b)| a.abs_diff(b)).max().unwrap();
            assert!(off <= 2, "{kind:?} at ({x}, {y}): {a:?} drawn {b:?}");
        }
    }
}

/// A rounded box's gradient in a translucent group, drawn through the
/// group's own target placed away from the surface's corner, keeps its ramp
/// and its rounded corners where they are on the surface.
#[test]
fn a_gradient_in_a_translucent_group_keeps_its_place() {
    let rect = Rect::new(16.0, 16.0, 40.0, 32.0);
    let fill = Gradient {
        rect,
        p0: Point::new(16.0, 0.0),
        p1: Point::new(56.0, 0.0),
        mask: Some(RoundMask {
            rect,
            radius: Corners::uniform(6.0),
        }),
        ..gradient(None)
    };
    let alone = draw(fill.clone());
    let grouped = paint(&[
        Primitive::Layer(LayerClip {
            clip: rect,
            opacity: 0.99,
            blur_sigma: 0.0,
            backdrop_sigma: 0.0,
        }),
        Primitive::Gradient(fill),
        Primitive::LayerEnd,
    ]);
    for (x, y) in [(18, 32), (36, 32), (54, 32), (36, 18), (17, 17), (55, 47)] {
        let (a, b) = (pixel(&alone, x, y), pixel(&grouped, x, y));
        assert!(
            a.iter().zip(&b).all(|(a, b)| a.abs_diff(*b) <= 4),
            "({x}, {y}): alone {a:?}, grouped {b:?}"
        );
    }
    // Red at its start, blue at its end, the corner cut away.
    let [b, _, r, _] = pixel(&grouped, 18, 32);
    assert!(r > 200 && b < 60, "{r} {b}");
    let [b, _, r, _] = pixel(&grouped, 54, 32);
    assert!(b > 200 && r < 60, "{r} {b}");
    assert_eq!(pixel(&grouped, 16, 16), [255, 255, 255, 255]);
}
