//! An SVG a build ships as an image (`images.svg = "raster"`) takes a tint
//! as its paths do: every pixel is painted in the tint's color, its alpha
//! the icon's scaled by the tint's, whatever color the icon was drawn in —
//! the same pixels the vector draws. A bitmap's tint still multiplies its
//! texels. The headless raster draws them, on an Apple device so does
//! Metal, and Vulkan where it is built.

use std::sync::Arc;

use viso_gpu::{CpuRaster, GpuBackend, TextureDesc, TextureFormat, TextureId};
use viso_image::codec::Effort;
use viso_image::convert::{Plan, Quality, Sampler};
use viso_render::asset::{AssetBytes, DecodedAsset, RasterImage};
use viso_render::svg::{decode_asset, parse_svg};
use viso_render::{ImageDraw, Primitive, Rect, Renderer, Rgba};

const W: u32 = 40;
const H: u32 = 20;

/// A black icon 20 units square: its left half opaque, its right half at
/// half opacity.
const ICON: &[u8] = b"<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"20\" height=\"20\">\
    <rect width=\"10\" height=\"20\"/>\
    <rect x=\"10\" width=\"10\" height=\"20\" fill-opacity=\"0.5\"/></svg>";

/// A linear blue, and at half opacity.
const TINT: Rgba = Rgba {
    r: 0.1,
    g: 0.3,
    b: 0.9,
    a: 1.0,
};
const FAINT: Rgba = Rgba { a: 0.5, ..TINT };

/// The icon as a board build ships it: rasterized at a pixel a unit,
/// converted, and read back as the device reads it.
fn shipped() -> RasterImage {
    let plan = Plan {
        sampler: Sampler::Cpu { rgb565: false },
        quality: Quality::Lossless,
        format: None,
        surface: None,
        effort: Effort::Fast,
    };
    let converted = plan.convert_asset(ICON, Some(1.0)).expect("converts");
    let bytes = viso_image::texture::write(&converted);
    match decode_asset(&AssetBytes::Shared(Arc::from(bytes))).expect("decodes") {
        DecodedAsset::Raster(image) => image,
        other => panic!("{other:?}"),
    }
}

/// `image` resident on `gpu`.
fn upload<B: GpuBackend>(gpu: &mut B, image: &RasterImage) -> TextureId {
    let t = gpu.create_texture(&TextureDesc {
        width: image.width,
        height: image.height,
        format: image.format.srgb().unwrap_or(image.format),
        render_target: false,
        label: "shipped svg",
    });
    gpu.write_texture(t, 0, 0, image.width, image.height, &image.texels);
    t
}

/// The shipped icon drawn at the left of a white target by `tint`, recolored
/// as `recolor` says, and the vector drawn by the same tint at its right:
/// the target's BGRA8 texels.
fn draw<B: GpuBackend>(
    gpu: &mut B,
    tint: Rgba,
    recolor: bool,
    read: impl FnOnce(&mut B, TextureId) -> Vec<u8>,
) -> Vec<u8> {
    let image = shipped();
    let texture = upload(gpu, &image);
    let mut r = Renderer::new(gpu, TextureFormat::Bgra8UnormSrgb);
    r.set_surface_size([W as f32, H as f32], 1.0);
    let mut prims = vec![Primitive::Image(ImageDraw {
        tint,
        recolor,
        ..ImageDraw::new(Rect::new(0.0, 0.0, 20.0, 20.0), texture)
    })];
    let vector = parse_svg(ICON).expect("valid svg").into_vector();
    vector.place_into(Rect::new(20.0, 0.0, 20.0, 20.0), Some(tint), &mut prims);
    r.upload(gpu, &prims);
    let target = gpu.create_texture(&TextureDesc {
        width: W,
        height: H,
        format: TextureFormat::Bgra8UnormSrgb,
        render_target: true,
        label: "tint-target",
    });
    r.render_to_texture(gpu, target, [1.0, 1.0, 1.0, 1.0], [W as f32, H as f32]);
    read(gpu, target)
}

/// The sRGB code of linear `v`.
fn encode(v: f32) -> u8 {
    let s = if v <= 0.003_130_8 {
        v * 12.92
    } else {
        1.055 * v.powf(1.0 / 2.4) - 0.055
    };
    (s.clamp(0.0, 1.0) * 255.0).round() as u8
}

/// `color` over white at `alpha`, as `[r, g, b]` codes.
fn over_white(color: [f32; 3], alpha: f32) -> [u8; 3] {
    color.map(|c| encode(c * alpha + (1.0 - alpha)))
}

/// The `[r, g, b]` codes of `bgra`'s pixel at `(x, y)`.
fn rgb(bgra: &[u8], x: u32, y: u32) -> [u8; 3] {
    let i = ((y * W + x) * 4) as usize;
    [bgra[i + 2], bgra[i + 1], bgra[i]]
}

/// Asserts the pixel at `(x, y)` is `want` to within a code.
fn assert_near(bgra: &[u8], x: u32, y: u32, want: [u8; 3], what: &str) {
    let got = rgb(bgra, x, y);
    assert!(
        (0..3).all(|c| got[c].abs_diff(want[c]) <= 1),
        "{what} at ({x}, {y}): {got:?}, not {want:?}"
    );
}

/// Asserts what [`draw`] left at the middle of each half of the shipped icon
/// and of the vector.
fn check(bgra: &[u8], tint: Rgba, recolor: bool, backend: &str) {
    let color = [tint.r, tint.g, tint.b];
    let [opaque, half] = if recolor {
        [over_white(color, tint.a), over_white(color, 0.5 * tint.a)]
    } else {
        // Multiplied, black stays black.
        [
            over_white([0.0; 3], tint.a),
            over_white([0.0; 3], 0.5 * tint.a),
        ]
    };
    let what = |part: &str| format!("{backend}: the shipped icon's {part} half");
    assert_near(bgra, 5, 10, opaque, &what("opaque"));
    assert_near(bgra, 15, 10, half, &what("faint"));
    // The vector takes the tint's color whatever is asked of the image.
    let painted = [over_white(color, tint.a), over_white(color, 0.5 * tint.a)];
    let what = |part: &str| format!("{backend}: the vector's {part} half");
    assert_near(bgra, 25, 10, painted[0], &what("opaque"));
    assert_near(bgra, 35, 10, painted[1], &what("faint"));
}

/// Every pixel of the shipped icon's half against the vector's beside it.
fn assert_halves_match(bgra: &[u8], backend: &str) {
    for y in 0..H {
        for x in 0..20 {
            let (a, b) = (rgb(bgra, x, y), rgb(bgra, x + 20, y));
            assert!(
                (0..3).all(|c| a[c].abs_diff(b[c]) <= 1),
                "{backend}: ({x}, {y}) shipped {a:?}, vector {b:?}"
            );
        }
    }
}

#[test]
fn the_build_marks_a_rasterized_svg_for_a_tint_to_recolor() {
    let image = shipped();
    assert!(image.recolor);
    assert_eq!((image.width, image.height), (20, 20));
}

#[test]
fn a_tint_paints_a_shipped_svg_in_its_color_on_the_raster() {
    for tint in [TINT, FAINT] {
        let mut cpu = CpuRaster::new();
        let bgra = draw(&mut cpu, tint, true, |g, t| g.read_texture(t));
        check(&bgra, tint, true, "raster");
        assert_halves_match(&bgra, "raster");
    }
}

#[test]
fn a_tint_multiplies_an_image_that_does_not_recolor() {
    let mut cpu = CpuRaster::new();
    let bgra = draw(&mut cpu, TINT, false, |g, t| g.read_texture(t));
    check(&bgra, TINT, false, "raster");
}

#[cfg(target_vendor = "apple")]
#[test]
fn a_tint_paints_a_shipped_svg_in_its_color_on_metal() {
    use viso_gpu::MetalBackend;
    for (tint, recolor) in [(TINT, true), (FAINT, true), (TINT, false)] {
        let mut metal = MetalBackend::new();
        let bgra = draw(&mut metal, tint, recolor, |g, t| g.read_texture(t));
        check(&bgra, tint, recolor, "metal");
        if recolor {
            assert_halves_match(&bgra, "metal");
        }
    }
}

#[cfg(any(feature = "vulkan", target_os = "linux", target_os = "android"))]
#[test]
fn a_tint_paints_a_shipped_svg_in_its_color_on_vulkan() {
    use viso_gpu::VulkanBackend;
    for (tint, recolor) in [(TINT, true), (FAINT, true), (TINT, false)] {
        let Some(mut vulkan) = VulkanBackend::try_new_with(true) else {
            eprintln!("no Vulkan device; skipped");
            return;
        };
        let bgra = draw(&mut vulkan, tint, recolor, |g, t| g.read_texture(t));
        assert_eq!(
            vulkan.validation_errors(),
            0,
            "the validation layer reported errors"
        );
        check(&bgra, tint, recolor, "vulkan");
        if recolor {
            assert_halves_match(&bgra, "vulkan");
        }
    }
}
