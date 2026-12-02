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
    // A display that shows its light past SDR white whole.
    r.set_headroom(8.0);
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

/// A 2 × 1 half-float texture: a white four times SDR white's, and a gray
/// at a quarter of it, both opaque.
fn hdr_texture(gpu: &mut CpuRaster) -> viso_gpu::TextureId {
    let texture = gpu.create_texture(&viso_gpu::TextureDesc {
        width: 2,
        height: 1,
        format: TextureFormat::Rgba16Float,
        render_target: false,
        label: "hdr",
    });
    let mut bytes = Vec::new();
    for v in [4.0, 4.0, 4.0, 1.0, 0.25, 0.25, 0.25, 1.0] {
        bytes.extend_from_slice(&viso_gpu::f32_to_f16(v).to_le_bytes());
    }
    gpu.write_texture(texture, 0, 0, 2, 1, &bytes);
    texture
}

fn hdr_image(texture: viso_gpu::TextureId) -> Primitive {
    Primitive::Image(viso_render::ImageDraw {
        sampler: viso_gpu::SamplerDesc {
            filter: viso_gpu::FilterMode::Nearest,
            address: viso_gpu::AddressMode::ClampToEdge,
        },
        ..viso_render::ImageDraw::new(Rect::new(0.0, 0.0, W as f32, H as f32), texture)
    })
}

#[test]
fn an_hdr_image_rolls_its_highlights_off_into_what_the_display_shows() {
    let (left, right) = (8 * W as usize + 8, 8 * W as usize + W as usize - 8);
    // An sRGB surface: the highlight lands on white, the gray below the
    // knee is kept.
    let mut gpu = CpuRaster::new();
    let surface = gpu.create_surface(RawWindowHandle::Headless, W, H);
    let mut r = Renderer::for_surface(&mut gpu, surface);
    let texture = hdr_texture(&mut gpu);
    r.set_texture_light(texture, Some(4.0));
    let frame = [hdr_image(texture)];
    r.upload(&mut gpu, &frame);
    assert!(r.wants_extended_range(), "an HDR image asks for the range");
    r.submit(&mut gpu, surface, CLEAR, [W as f32, H as f32]);
    let px = gpu.read_pixels_bgra8(surface);
    assert!(px[left * 4] >= 254, "{:?}", &px[left * 4..][..4]);
    let gray = viso_gpu::srgb::encode(0.25);
    assert!(
        px[right * 4].abs_diff(gray) <= 1,
        "{} {gray}",
        px[right * 4]
    );

    // An extended surface on a display reaching eight times SDR white
    // shows the highlight as it is.
    let mut gpu = CpuRaster::new();
    let surface = extended(&mut gpu);
    let mut r = Renderer::for_surface(&mut gpu, surface);
    let texture = hdr_texture(&mut gpu);
    r.set_texture_light(texture, Some(4.0));
    let frame = [hdr_image(texture)];
    r.upload(&mut gpu, &frame);
    r.submit(&mut gpu, surface, CLEAR, [W as f32, H as f32]);
    // Without headroom told, it shows SDR's.
    let sdr = halves(&gpu, surface);
    assert!((sdr[left][0] - 1.0).abs() < 0.01, "{:?}", sdr[left]);
    assert!(r.set_headroom(8.0), "the highlight now shows brighter");
    assert!(!r.set_headroom(8.02), "a step too small to show");
    r.damage_all();
    r.upload(&mut gpu, &frame);
    r.submit(&mut gpu, surface, CLEAR, [W as f32, H as f32]);
    let shown = halves(&gpu, surface);
    assert!((shown[left][0] - 4.0).abs() < 0.01, "{:?}", shown[left]);
    assert!((shown[right][0] - 0.25).abs() < 0.002, "{:?}", shown[right]);
    // Released, the texture is forgotten.
    r.release_texture(&mut gpu, texture);
    assert!(r.texture_lights().is_empty());
}

#[test]
fn a_surface_storing_sdr_white_above_one_takes_light_scaled_to_it() {
    // scRGB: 1 is 80 nits, under a display whose SDR white is 200.
    let white = 2.5;
    for scene in [GoldenScene::ALL[0], GoldenScene::ALL[3]] {
        let srgb = golden_scenes::reference(scene);
        let mut gpu = CpuRaster::new();
        let surface = extended(&mut gpu);
        gpu.set_surface_white(surface, white);
        let mut r = Renderer::for_surface(&mut gpu, surface);
        let primitives = scene.build(&mut gpu);
        r.upload(&mut gpu, &primitives);
        r.submit(&mut gpu, surface, CLEAR, [W as f32, H as f32]);
        let unscaled: Vec<[f32; 4]> = halves(&gpu, surface)
            .iter()
            .map(|&[r, g, b, a]| [r / white, g / white, b / white, a])
            .collect();
        let d = diff(&encoded(&unscaled), &srgb, 2);
        assert_eq!(d.pixels_over, 0, "{scene:?}: {d:?}");
    }
}

#[test]
fn an_extended_srgb_surface_stores_the_transfer_of_light_past_one() {
    // Display P3's green and a white twice SDR white's, as a half-float web
    // canvas holds them: sRGB's transfer carried past `[0, 1]`, sign kept.
    let green = Rgba::new(-0.2253, 1.0420, -0.0786, 1.0);
    let bright = Rgba::new(2.0, 2.0, 2.0, 1.0);
    let quad = |color, y: f32| {
        Primitive::Quad(Quad {
            rect: Rect::new(0.0, y, W as f32, H as f32 * 0.5),
            color,
            radius: 0.0,
            border: Border::NONE,
        })
    };
    let frame = [quad(green, 0.0), quad(bright, H as f32 * 0.5)];
    let mut gpu = CpuRaster::new();
    let surface = gpu.create_surface(RawWindowHandle::Headless, W, H);
    assert!(gpu.set_surface_color_space(surface, ColorSpace::ExtendedSrgb));
    let mut r = Renderer::for_surface(&mut gpu, surface);
    assert!(r.color_domain().requires_extended_range());
    r.set_headroom(8.0);
    r.upload(&mut gpu, &frame);
    r.submit(&mut gpu, surface, CLEAR, [W as f32, H as f32]);
    let px = halves(&gpu, surface);
    let enc = |v: f32| {
        let m = v.abs();
        let e = if m <= 0.003_130_8 {
            m * 12.92
        } else {
            1.055 * m.powf(1.0 / 2.4) - 0.055
        };
        e.copysign(v)
    };
    for (at, want) in [
        (px[(4 * W + 4) as usize], green),
        (px[((H - 4) * W + 4) as usize], bright),
    ] {
        let expect = [enc(want.r), enc(want.g), enc(want.b)];
        assert!(
            at.iter().zip(expect).all(|(a, b)| (a - b).abs() < 4e-3),
            "{at:?} {expect:?}"
        );
    }
}
