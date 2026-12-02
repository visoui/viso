//! Cases of resvg's test suite (`tests/resvg/`, MIT, see its `LICENSE-MIT`)
//! drawn by the headless reference and held to resvg's images.
//!
//! Viso composites in linear light where resvg composites in sRGB, so an
//! antialiased edge or a translucent paint lands apart from resvg's: a case
//! counts the share of its pixels past a loose tolerance, which may not grow
//! past what `expected.txt` records for it. `BLESS=1` records them anew.

use std::fmt::Write as _;
use std::path::Path;

use viso_gpu::{CpuRaster, GpuBackend, RawWindowHandle, TextureDesc, TextureId};
use viso_render::svg::parse_svg;
use viso_render::{Rect, Renderer};

/// How far a channel may stray from resvg's before the pixel counts as off.
const LOOSE: u8 = 40;

/// How much more of a case may be off than it was when last recorded.
const SLACK: f32 = 0.002;

/// `svg` drawn at `w × h` over white, as BGRA bytes.
fn draw(svg: &[u8], w: u32, h: u32) -> Option<Vec<u8>> {
    let scene = parse_svg(svg).ok()?.into_vector();
    let mut gpu = CpuRaster::new();
    let surface = gpu.create_surface(RawWindowHandle::Headless, w, h);
    let format = gpu.surface_format(surface);
    let mut r = Renderer::new(&mut gpu, format);
    r.set_surface_size([w as f32, h as f32], 1.0);
    let textures: Vec<TextureId> = scene
        .rasters
        .iter()
        .map(|image| {
            let t = gpu.create_texture(&TextureDesc {
                width: image.width,
                height: image.height,
                format: image.format.srgb().unwrap_or(image.format),
                render_target: false,
                label: "svg image",
            });
            gpu.write_texture(t, 0, 0, image.width, image.height, &image.texels);
            t
        })
        .collect();
    let mut prims = Vec::new();
    scene.place_with(
        Rect::new(0.0, 0.0, w as f32, h as f32),
        None,
        &textures,
        &mut prims,
    );
    r.upload(&mut gpu, &prims);
    r.submit(
        &mut gpu,
        surface,
        [1.0, 1.0, 1.0, 1.0],
        [w as f32, h as f32],
    );
    Some(gpu.read_pixels_bgra8(surface))
}

/// The share of the pixels of `bgra` past [`LOOSE`] from resvg's `rgba`
/// laid over white.
fn off(bgra: &[u8], rgba: &[u8]) -> f32 {
    let (ours, theirs) = (bgra.as_chunks::<4>().0, rgba.as_chunks::<4>().0);
    let over = |c: u8, a: u8| {
        let (c, a) = (u32::from(c), u32::from(a));
        ((c * a + 255 * (255 - a) + 127) / 255) as u8
    };
    let past = ours
        .iter()
        .zip(theirs)
        .filter(|(p, q)| {
            let reference = [over(q[0], q[3]), over(q[1], q[3]), over(q[2], q[3])];
            let drawn = [p[2], p[1], p[0]];
            (0..3).any(|c| reference[c].abs_diff(drawn[c]) > LOOSE)
        })
        .count();
    past as f32 / ours.len().max(1) as f32
}

#[test]
fn the_resvg_cases_stay_as_near_as_recorded() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/resvg");
    let expected = std::fs::read_to_string(root.join("expected.txt")).expect("expected.txt");
    let bless = viso_image::snapshot::golden::blessing();
    let mut header = String::new();
    let mut blessed = String::new();
    let mut worse = Vec::new();
    for line in expected.lines() {
        if line.starts_with('#') {
            writeln!(header, "{line}").unwrap();
            continue;
        }
        let Some((name, recorded)) = line.split_once(' ') else {
            continue;
        };
        let recorded: f32 = recorded.parse().expect("a recorded share");
        let svg = std::fs::read(root.join(name)).expect("the case's svg");
        let png = std::fs::read(root.join(name).with_extension("png")).expect("resvg's image");
        let reference = viso_image::raster::decode_straight(&png).expect("resvg's image decodes");
        let measured = draw(&svg, reference.width, reference.height)
            .map_or(1.0, |px| off(&px, &reference.rgba));
        writeln!(blessed, "{name} {measured:.4}").unwrap();
        if measured > recorded + SLACK {
            worse.push(format!("{name}: {measured:.4} off, recorded {recorded:.4}"));
        }
    }
    if bless {
        std::fs::write(root.join("expected.txt"), header + &blessed).unwrap();
        return;
    }
    assert!(
        worse.is_empty(),
        "{} cases draw further from resvg's:\n{}",
        worse.len(),
        worse.join("\n")
    );
}
