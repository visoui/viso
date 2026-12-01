//! A slow ramp on a byte target: dithered, it mixes the two levels about each
//! color in a 4×4 ordered pattern, so the cells' average follows the ramp
//! where rounding would step it, on the CPU raster and on the device alike.

use viso_gpu::{CpuRaster, GpuBackend, TextureDesc, TextureFormat, TextureId};
use viso_render::{
    ExtendMode, Gradient, GradientKind, GradientStop, InterpolationSpace, Point, Primitive, Rect,
    Renderer, Rgba,
};

const W: u32 = 256;
const H: u32 = 8;

/// A grey ramp from sRGB byte `from` to `to` across the target.
fn ramp(from: u8, to: u8) -> Primitive {
    see_through_ramp(from, to, 1.0)
}

/// A grey ramp from sRGB byte `from` to `to` across the target, at `alpha`.
fn see_through_ramp(from: u8, to: u8, alpha: f32) -> Primitive {
    let grey = |b: u8| {
        let v = viso_gpu::srgb::decode(b);
        GradientStop {
            offset: 0.0,
            color: Rgba::new(v, v, v, alpha),
        }
    };
    Primitive::Gradient(Gradient {
        rect: Rect::new(0.0, 0.0, W as f32, H as f32),
        kind: GradientKind::Linear,
        extend: ExtendMode::Clamp,
        p0: Point::new(0.0, 0.0),
        p1: Point::new(W as f32, 0.0),
        stops: vec![
            grey(from),
            GradientStop {
                offset: 1.0,
                ..grey(to)
            },
        ],
        interp: InterpolationSpace::LinearRgb,
        mask: None,
    })
}

/// `scene` drawn into a target of `format` on `gpu`.
fn draw<B: GpuBackend>(gpu: &mut B, format: TextureFormat, scene: &[Primitive]) -> TextureId {
    let mut renderer = Renderer::new(gpu, format);
    renderer.set_surface_size([W as f32, H as f32], 1.0);
    renderer.upload(gpu, scene);
    let target = gpu.create_texture(&TextureDesc {
        width: W,
        height: H,
        format,
        render_target: true,
        label: "ramp",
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

/// The green byte of each pixel, row by row.
fn green(bytes: &[u8]) -> Vec<u8> {
    bytes.chunks(4).map(|p| p[1]).collect()
}

/// Each 4×4 cell's mean level along the first four rows, against the
/// exact level the ramp has at the cell's middle (`at` maps a column to it).
fn worst_cell_error(levels: &[u8], at: impl Fn(f32) -> f32) -> f32 {
    (0..W / 4)
        .map(|cell| {
            let mean = (0..4)
                .flat_map(|y| (0..4).map(move |x| (y * W + cell * 4 + x) as usize))
                .map(|i| f32::from(levels[i]))
                .sum::<f32>()
                / 16.0;
            (mean - at(cell as f32 * 4.0 + 2.0)).abs()
        })
        .fold(0.0, f32::max)
}

/// The exact level, in a target of `format`, of [`see_through_ramp`] over
/// black at column `x`.
fn level_at(format: TextureFormat, from: u8, to: u8, alpha: f32) -> impl Fn(f32) -> f32 {
    move |x: f32| {
        let (a, b) = (viso_gpu::srgb::decode(from), viso_gpu::srgb::decode(to));
        let v = (a + (b - a) * (x + 0.5) / W as f32) * alpha;
        let e = if !format.is_srgb() {
            v
        } else if v <= 0.003_130_8 {
            v * 12.92
        } else {
            1.055 * v.powf(1.0 / 2.4) - 0.055
        };
        e * 255.0
    }
}

const BYTES: [TextureFormat; 2] = [TextureFormat::Bgra8UnormSrgb, TextureFormat::Bgra8Unorm];

#[test]
fn a_slow_ramp_on_bytes_follows_the_ramp_cell_by_cell() {
    // Eight levels over 256 pixels: rounding holds each for 32 columns.
    for format in BYTES {
        for alpha in [1.0, 0.5] {
            let levels = green(&picture(format, &[see_through_ramp(20, 28, alpha)]));
            let error = worst_cell_error(&levels, level_at(format, 20, 28, alpha));
            assert!(
                error < 0.2,
                "{format:?} at {alpha}: a cell is {error} levels off"
            );
        }
        // A cell mixes two levels where the ramp is between them.
        let levels = green(&picture(format, &[ramp(20, 28)]));
        let cell: std::collections::BTreeSet<u8> = (0..4)
            .flat_map(|y| (0..4).map(move |x| (y * W + 64 + x) as usize))
            .map(|i| levels[i])
            .collect();
        assert_eq!(cell.len(), 2, "{format:?}: {cell:?}");
    }
}

#[test]
fn a_float_target_takes_the_ramp_undithered() {
    let bytes = picture(TextureFormat::Rgba16Float, &[ramp(20, 28)]);
    // Every row of a column holds the same color.
    let texel = (bytes.len() / (W * H) as usize) as u32;
    for x in 0..W {
        let at = |y: u32| ((y * W + x) * texel) as usize;
        let first = &bytes[at(0)..at(0) + texel as usize];
        for y in 1..H {
            assert_eq!(&bytes[at(y)..at(y) + texel as usize], first, "column {x}");
        }
    }
}

/// The device moves each color by its pixel's threshold and leaves the
/// rounding to the attachment, whose sRGB encode goes through a table that
/// can set the middle of a dark level a quarter of a level off; the CPU raster
/// picks the level exactly. Either follows the ramp cell by cell, and no
/// pixel of one is more than a level from the other's.
#[cfg(target_vendor = "apple")]
#[test]
fn the_device_dithers_as_the_cpu_raster_does() {
    for format in BYTES {
        for (from, to, alpha) in [(20, 28, 1.0), (180, 186, 1.0), (40, 90, 0.5)] {
            let scene = [see_through_ramp(from, to, alpha)];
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
            assert!(
                worst <= 1,
                "{format:?} {from}-{to}: a channel {worst} apart"
            );
            let error = worst_cell_error(&green(&metal), level_at(format, from, to, alpha));
            assert!(
                error < 0.35,
                "{format:?} {from}-{to}: a cell is {error} levels off"
            );
        }
    }
}
