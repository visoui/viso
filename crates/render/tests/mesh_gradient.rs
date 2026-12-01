//! A mesh gradient drawn: its corners take their points' colors, a slow
//! blend dithers on a byte target and not on a float one, a rounded clip
//! cuts its corners, and the device draws it as the CPU raster does.

use viso_gpu::{CpuRaster, GpuBackend, TextureDesc, TextureFormat, TextureId};
use viso_render::{
    Corners, InterpolationSpace, LayerClip, MeshGradient, Primitive, Rect, Renderer, Rgba,
};

const W: u32 = 128;
const H: u32 = 96;

/// `scene` drawn into a target of `format` on `gpu`, over black.
fn draw<B: GpuBackend>(gpu: &mut B, format: TextureFormat, scene: &[Primitive]) -> TextureId {
    let mut renderer = Renderer::new(gpu, format);
    renderer.set_surface_size([W as f32, H as f32], 1.0);
    renderer.upload(gpu, scene);
    let target = gpu.create_texture(&TextureDesc {
        width: W,
        height: H,
        format,
        render_target: true,
        label: "mesh gradient",
    });
    renderer.render_to_texture(gpu, target, [0.0, 0.0, 0.0, 1.0], [W as f32, H as f32]);
    target
}

/// `scene` drawn into a target of `format` on the CPU raster, as bytes.
fn picture(format: TextureFormat, scene: &[Primitive]) -> Vec<u8> {
    let mut gpu = CpuRaster::new();
    let target = draw(&mut gpu, format, scene);
    gpu.read_texture(target)
}

/// The red, green and blue bytes at `(x, y)` of a BGRA picture.
fn rgb(bytes: &[u8], x: u32, y: u32) -> [u8; 3] {
    let i = ((y * W + x) * 4) as usize;
    [bytes[i + 2], bytes[i + 1], bytes[i]]
}

/// Red, green, blue and white at the corners, over the whole target.
fn corners() -> MeshGradient {
    MeshGradient::grid(
        Rect::new(0.0, 0.0, W as f32, H as f32),
        2,
        2,
        vec![
            Rgba::new(1.0, 0.0, 0.0, 1.0),
            Rgba::new(0.0, 1.0, 0.0, 1.0),
            Rgba::new(0.0, 0.0, 1.0, 1.0),
            Rgba::new(1.0, 1.0, 1.0, 1.0),
        ],
    )
}

/// sRGB byte `from` down the left side, `to` down the right, in grey.
fn slow(from: u8, to: u8) -> MeshGradient {
    let grey = |b: u8| {
        let v = viso_gpu::srgb::decode(b);
        Rgba::new(v, v, v, 1.0)
    };
    MeshGradient {
        interp: InterpolationSpace::LinearRgb,
        ..MeshGradient::grid(
            Rect::new(0.0, 0.0, W as f32, H as f32),
            2,
            2,
            vec![grey(from), grey(to), grey(from), grey(to)],
        )
    }
}

#[test]
fn the_corners_take_their_points_colors_and_the_middle_blends_them() {
    let bytes = picture(
        TextureFormat::Bgra8UnormSrgb,
        &[Primitive::MeshGradient(corners())],
    );
    // The outline's corners land on the corner pixels' centers.
    let near = |a: [u8; 3], b: [u8; 3]| a.iter().zip(&b).all(|(x, y)| x.abs_diff(*y) <= 2);
    for (x, y, want) in [
        (0, 0, [255, 0, 0]),
        (W - 1, 0, [0, 255, 0]),
        (0, H - 1, [0, 0, 255]),
        (W - 1, H - 1, [255, 255, 255]),
    ] {
        let got = rgb(&bytes, x, y);
        assert!(near(got, want), "({x}, {y}): {got:?}");
    }
    // The middle is all four at once: no corner's color, none of its
    // channels empty.
    let middle = rgb(&bytes, W / 2, H / 2);
    assert!(middle.iter().all(|&c| c > 40 && c < 250), "{middle:?}");
}

#[test]
fn a_slow_blend_mixes_two_levels_on_bytes_and_none_on_floats() {
    let scene = [Primitive::MeshGradient(slow(20, 28))];
    for format in [TextureFormat::Bgra8UnormSrgb, TextureFormat::Bgra8Unorm] {
        let bytes = picture(format, &scene);
        // Eight levels across 128 columns: a 4×4 cell between two of them
        // holds both.
        let cell: std::collections::BTreeSet<u8> = (0..4)
            .flat_map(|y| (0..4).map(move |x| (40 + y, 66 + x)))
            .map(|(y, x)| rgb(&bytes, x, y)[1])
            .collect();
        assert_eq!(cell.len(), 2, "{format:?}: {cell:?}");
    }
    // A float target keeps the blend: every row of a column the same.
    let bytes = picture(TextureFormat::Rgba16Float, &scene);
    let texel = bytes.len() / (W * H) as usize;
    for x in 2..W - 2 {
        let at = |y: u32| ((y * W + x) as usize) * texel;
        for y in 3..H - 2 {
            assert_eq!(
                bytes[at(y)..at(y) + texel],
                bytes[at(2)..at(2) + texel],
                "column {x}"
            );
        }
    }
}

#[test]
fn a_rounded_clip_cuts_its_corners() {
    let scene = [
        Primitive::Layer(LayerClip {
            clip: Rect::new(0.0, 0.0, W as f32, H as f32),
            opacity: 1.0,
            blur_sigma: 0.0,
            backdrop_sigma: 0.0,
        }),
        Primitive::ClipCorners(Corners::uniform(12.0)),
        Primitive::MeshGradient(corners()),
        Primitive::LayerEnd,
    ];
    let bytes = picture(TextureFormat::Bgra8UnormSrgb, &scene);
    for (x, y) in [(1, 1), (W - 2, 1), (1, H - 2), (W - 2, H - 2)] {
        assert_eq!(rgb(&bytes, x, y), [0; 3], "({x}, {y}) is past a corner");
    }
    for (x, y) in [(W / 2, 1), (1, H / 2), (W / 2, H / 2)] {
        assert_ne!(rgb(&bytes, x, y), [0; 3], "({x}, {y}) is inside");
    }
}

#[test]
fn a_fringe_softens_an_edge_off_the_pixel_grid() {
    let mut g = corners();
    g.rect = Rect::new(10.5, 10.0, 40.0, 40.0);
    g.colors = vec![Rgba::new(1.0, 1.0, 1.0, 1.0); 4].into();
    let bytes = picture(TextureFormat::Bgra8Unorm, &[Primitive::MeshGradient(g)]);
    // The left edge runs down the middle of column 10.
    let edge = rgb(&bytes, 10, 30)[0];
    assert!(edge > 60 && edge < 200, "{edge}");
    assert_eq!(rgb(&bytes, 11, 30)[0], 255);
    assert_eq!(rgb(&bytes, 9, 30)[0], 0);
}

#[cfg(target_vendor = "apple")]
#[test]
fn the_device_draws_it_as_the_cpu_raster_does() {
    for scene in [
        vec![Primitive::MeshGradient(corners())],
        vec![Primitive::MeshGradient(slow(20, 28))],
    ] {
        for format in [TextureFormat::Bgra8UnormSrgb, TextureFormat::Bgra8Unorm] {
            let cpu = picture(format, &scene);
            let mut gpu = viso_gpu::MetalBackend::new();
            let target = draw(&mut gpu, format, &scene);
            let metal = gpu.read_texture(target);
            let worst = cpu
                .iter()
                .zip(&metal)
                .map(|(a, b)| a.abs_diff(*b))
                .max()
                .unwrap();
            let differ = cpu.iter().zip(&metal).filter(|(a, b)| a != b).count();
            assert!(worst <= 1, "{format:?}: a channel {worst} apart");
            // The device leaves the dither's rounding to the attachment,
            // which can land a level off where the CPU picks it exactly.
            assert!(
                differ * 10 < cpu.len(),
                "{format:?}: {differ} of {} channels differ",
                cpu.len()
            );
        }
    }
}
