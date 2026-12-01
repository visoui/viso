//! A frame drawn into an extended-range surface: linear sRGB in
//! `Rgba16Float`, the compositor reading values past `[0, 1]` as colors
//! outside sRGB and light past SDR white. It shows what an sRGB surface shows
//! of every color sRGB holds, keeps the ones it does not, and the renderer
//! says when a frame draws one.

mod golden_scenes;

use golden_scenes::{CLEAR, GoldenScene, H, W, diff};
use viso_gpu::{ColorSpace, CpuRaster, GpuBackend, RawWindowHandle, SurfaceId, TextureFormat};
use viso_render::{Border, Primitive, Quad, Rect, Renderer, Rgba};

fn extended(gpu: &mut CpuRaster) -> SurfaceId {
    let surface = gpu.create_surface(RawWindowHandle::Headless, W, H);
    assert!(gpu.set_surface_color_space(surface, ColorSpace::ExtendedLinearSrgb));
    assert_eq!(gpu.surface_format(surface), TextureFormat::Rgba16Float);
    surface
}

/// `surface`'s texels as they are stored: premultiplied linear light.
fn halves(gpu: &CpuRaster, surface: SurfaceId) -> Vec<[f32; 4]> {
    gpu.read_pixels_rgba16f(surface)
        .as_chunks::<8>()
        .0
        .iter()
        .map(|t| {
            [0, 1, 2, 3].map(|c| viso_gpu::f16_to_f32(u16::from_le_bytes([t[2 * c], t[2 * c + 1]])))
        })
        .collect()
}

/// Premultiplied linear `texels` as an sRGB surface stores them, straight,
/// as BGRA8.
fn encoded(texels: &[[f32; 4]]) -> Vec<u8> {
    texels
        .iter()
        .flat_map(|&[r, g, b, a]| {
            let straight = |c: f32| if a > 0.0 { c / a } else { 0.0 };
            let e = |c: f32| viso_gpu::srgb::encode(straight(c));
            [e(b), e(g), e(r), (a.clamp(0.0, 1.0) * 255.0).round() as u8]
        })
        .collect()
}

#[test]
fn every_scene_shows_on_an_extended_surface_what_it_shows_on_an_srgb_one() {
    for scene in GoldenScene::ALL {
        let srgb = golden_scenes::reference(scene);
        let mut gpu = CpuRaster::new();
        let surface = extended(&mut gpu);
        let mut r = Renderer::for_surface(&mut gpu, surface);
        assert_eq!(r.color_space(), ColorSpace::ExtendedLinearSrgb);
        let primitives = scene.build(&mut gpu);
        r.upload(&mut gpu, &primitives);
        assert!(!r.wants_extended_range(), "{scene:?} draws within sRGB");
        r.submit(&mut gpu, surface, CLEAR, [W as f32, H as f32]);
        // An 8-bit target rounds, and dithers a gradient, by a level.
        let d = diff(&encoded(&halves(&gpu, surface)), &srgb, 2);
        assert_eq!(d.pixels_over, 0, "{scene:?}: {d:?}");
    }
}

#[test]
fn a_color_past_srgb_is_kept_and_asks_for_the_range() {
    // Display P3's green, and a white twice as bright as SDR's, in linear
    // sRGB.
    let green = Rgba::new(-0.2253, 1.0420, -0.0786, 1.0);
    let bright = Rgba::new(2.0, 2.0, 2.0, 1.0);
    let frame = [green, bright].map(|color| {
        Primitive::Quad(Quad {
            rect: Rect::new(0.0, 0.0, W as f32, H as f32 * 0.5),
            color,
            radius: 0.0,
            border: Border::NONE,
        })
    });
    let frame = [
        frame[0].clone(),
        match &frame[1] {
            Primitive::Quad(q) => Primitive::Quad(Quad {
                rect: Rect::new(0.0, H as f32 * 0.5, W as f32, H as f32 * 0.5),
                ..*q
            }),
            _ => unreachable!(),
        },
    ];
    let mut gpu = CpuRaster::new();
    let surface = extended(&mut gpu);
    let mut r = Renderer::for_surface(&mut gpu, surface);
    r.upload(&mut gpu, &frame);
    assert!(r.wants_extended_range());
    r.submit(&mut gpu, surface, CLEAR, [W as f32, H as f32]);
    let px = halves(&gpu, surface);
    let at = |x: u32, y: u32| px[(y * W + x) as usize];
    let near = |a: [f32; 4], b: Rgba| {
        (a[0] - b.r).abs() < 2e-3 && (a[1] - b.g).abs() < 2e-3 && (a[2] - b.b).abs() < 2e-3
    };
    assert!(near(at(4, 4), green), "{:?}", at(4, 4));
    assert!(near(at(4, H - 4), bright), "{:?}", at(4, H - 4));

    // Within sRGB again, it no longer asks.
    r.upload(&mut gpu, &frame[..0]);
    assert!(!r.wants_extended_range());
}

#[test]
fn an_srgb_surface_shows_a_color_past_it_mapped_into_it() {
    let green = Rgba::new(-0.2253, 1.0420, -0.0786, 1.0);
    let frame = [Primitive::Quad(Quad {
        rect: Rect::new(0.0, 0.0, W as f32, H as f32),
        color: green,
        radius: 0.0,
        border: Border::NONE,
    })];
    let mut gpu = CpuRaster::new();
    let surface = gpu.create_surface(RawWindowHandle::Headless, W, H);
    let mut r = Renderer::for_surface(&mut gpu, surface);
    r.upload(&mut gpu, &frame);
    assert!(r.wants_extended_range(), "it still asks for the range");
    r.submit(&mut gpu, surface, CLEAR, [W as f32, H as f32]);
    let px = gpu.read_pixels_bgra8(surface);
    let want = green.gamut_mapped();
    let e = viso_gpu::srgb::encode;
    let at = &px[(8 * W as usize + 8) * 4..][..3];
    let expect = [e(want.b), e(want.g), e(want.r)];
    assert!(
        at.iter().zip(expect).all(|(a, b)| a.abs_diff(b) <= 1),
        "{at:?} {expect:?}"
    );
}
