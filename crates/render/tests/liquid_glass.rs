//! Liquid glass: a frosted surface whose bevelled rim bends what lies behind
//! it inward and catches a thin glint from its light, and acrylic's
//! luminosity layer — each its own stage of the one material composite a
//! frosted panel already costs.

use viso_gpu::{CpuRaster, GpuBackend, RawWindowHandle, TextureFormat};
use viso_render::{
    Border, Corners, FrostedMaterial, Glint, Lens, Luminosity, Primitive, Quad, Rect, Renderer,
    Rgba,
};

const W: u32 = 96;
const H: u32 = 64;

fn quad(rect: Rect, color: Rgba) -> Primitive {
    Primitive::Quad(Quad {
        rect,
        color,
        radius: 0.0,
        border: Border::NONE,
    })
}

/// Black and white stripes 8 wide, a backdrop whose bend shows.
fn stripes() -> Vec<Primitive> {
    let mut out = vec![quad(
        Rect::new(0.0, 0.0, W as f32, H as f32),
        Rgba::new(0.0, 0.0, 0.0, 1.0),
    )];
    for x in (0..W).step_by(16) {
        out.push(quad(
            Rect::new(x as f32, 0.0, 8.0, H as f32),
            Rgba::new(1.0, 1.0, 1.0, 1.0),
        ));
    }
    out
}

/// The surface over the stripes, blurred by the little a lensed one is.
fn glass(lens: Lens, glint: Glint) -> Primitive {
    let mut surface = FrostedMaterial::new(
        Rect::new(16.0, 8.0, 64.0, 48.0),
        Corners::uniform(12.0),
        1.25,
    );
    surface.lens = lens;
    surface.glint = glint;
    Primitive::Frosted(Box::new(surface))
}

fn plain() -> Primitive {
    glass(Lens::NONE, Glint::NONE)
}

/// The picture of the stripes under `over`, as straight linear RGB rows.
fn picture(over: Option<Primitive>) -> (Vec<u8>, viso_render::FrameStats) {
    let mut gpu = CpuRaster::new();
    let surface = gpu.create_surface(RawWindowHandle::Headless, W, H);
    let format: TextureFormat = gpu.surface_format(surface);
    let mut r = Renderer::new(&mut gpu, format);
    r.set_surface_size([W as f32, H as f32], 1.0);
    let mut prims = stripes();
    prims.extend(over);
    r.upload(&mut gpu, &prims);
    let stats = r.frame_stats();
    r.submit(
        &mut gpu,
        surface,
        [0.0, 0.0, 0.0, 1.0],
        [W as f32, H as f32],
    );
    (gpu.read_pixels_bgra8(surface), stats)
}

fn red(px: &[u8], x: u32, y: u32) -> u8 {
    px[((y * W + x) * 4 + 2) as usize]
}

/// The row `y` of `px` across the surface, red channel.
fn row(px: &[u8], y: u32) -> Vec<u8> {
    (16..80).map(|x| red(px, x, y)).collect()
}

const LENS: Lens = Lens {
    refraction: 10.0,
    bevel: 16.0,
    dispersion: 0.0,
};

#[test]
fn the_rim_bends_the_backdrop_and_the_middle_shows_it_straight() {
    let (plain, _) = picture(Some(plain()));
    let (lensed, stats) = picture(Some(glass(LENS, Glint::NONE)));
    assert_eq!(
        stats.backdrop_captures, 1,
        "unblurred, it still reads its backdrop once"
    );
    // The middle of the surface is past the bevel: unbent.
    assert_eq!(red(&lensed, 48, 32), red(&plain, 48, 32));
    // The left rim pulls the stripes in from further inside.
    assert_ne!(
        row(&lensed, 32)[..10],
        row(&plain, 32)[..10],
        "{:?}",
        row(&lensed, 32)
    );
}

#[test]
fn the_glint_is_a_thin_line_on_the_walls_along_the_light() {
    // The light from straight above: the top and bottom walls catch it, the
    // top one, facing it, the more.
    let lit = Glint {
        strength: 1.0,
        light: 0.0,
        width: 1.5,
    };
    // Without its line, the glint leaves only its sheen.
    let unlined = Glint { width: 0.0, ..lit };
    let (plain, _) = picture(Some(glass(Lens::NONE, unlined)));
    let (shone, _) = picture(Some(glass(Lens::NONE, lit)));
    // On a black stripe (x 40..48): the edge rows brighten, the top more.
    let at = |px: &[u8], x, y| red(px, x, y) as i32;
    let near = at(&shone, 44, 8) - at(&plain, 44, 8);
    let far = at(&shone, 44, 55) - at(&plain, 44, 55);
    assert!(near > 40, "{near}");
    assert!(near > far + 20, "{near} {far}");
    assert!(far > 10, "the far wall glints faintly: {far}");
    // The middle of a side wall, across the light's axis, does not.
    assert_eq!(at(&shone, 16, 32), at(&plain, 16, 32), "a side wall");
    // A line: eight points in, past its bleed, nothing.
    assert_eq!(at(&shone, 44, 16), at(&plain, 44, 16), "past the line");
}

#[test]
fn the_luminosity_layer_evens_the_backdrop_light() {
    let mut surface = FrostedMaterial::new(Rect::new(16.0, 8.0, 64.0, 48.0), Corners::SHARP, 2.0);
    surface.luminosity = Luminosity {
        amount: 1.0,
        luminance: 0.5,
    };
    let (px, _) = picture(Some(Primitive::Frosted(Box::new(surface))));
    // A white stripe and a black one come out at one light.
    let (white, black) = (red(&px, 36, 32) as i32, red(&px, 44, 32) as i32);
    assert!((white - black).abs() < 24, "{white} {black}");
}

/// The picture of a white adaptive-tinted surface over a flat `ground`.
fn adapted(ground: f32) -> Vec<u8> {
    let mut gpu = CpuRaster::new();
    let surface = gpu.create_surface(RawWindowHandle::Headless, W, H);
    let format: TextureFormat = gpu.surface_format(surface);
    let mut r = Renderer::new(&mut gpu, format);
    r.set_surface_size([W as f32, H as f32], 1.0);
    let mut glass = FrostedMaterial::new(Rect::new(16.0, 8.0, 64.0, 48.0), Corners::SHARP, 2.0);
    glass.adaptive_tint = Some(Rgba::new(1.0, 1.0, 1.0, 0.6));
    r.upload(
        &mut gpu,
        &[
            quad(
                Rect::new(0.0, 0.0, W as f32, H as f32),
                Rgba::new(ground, ground, ground, 1.0),
            ),
            Primitive::Frosted(Box::new(glass)),
        ],
    );
    r.submit(
        &mut gpu,
        surface,
        [0.0, 0.0, 0.0, 1.0],
        [W as f32, H as f32],
    );
    gpu.read_pixels_bgra8(surface)
}

#[test]
fn an_adaptive_tint_goes_dark_over_dark_and_light_over_light() {
    let (dark, light) = (adapted(0.0), adapted(1.0));
    let (over_dark, over_light) = (red(&dark, 48, 32) as i32, red(&light, 48, 32) as i32);
    // A plain white tint at 0.6 would lift black far up; the adaptive one
    // keeps it a dark glass, and a white ground a light one.
    assert!(over_dark < 110, "{over_dark}");
    assert!(over_light > 220, "{over_light}");
}

/// The device pixels of row `y` (in points) across the left rim that the
/// lens moves, at `scale`.
fn bent_reach(scale: f32) -> usize {
    let (w, h) = ((W as f32 * scale) as u32, (H as f32 * scale) as u32);
    let draw = |lens: Lens| {
        let mut gpu = CpuRaster::new();
        let surface = gpu.create_surface(RawWindowHandle::Headless, w, h);
        let format: TextureFormat = gpu.surface_format(surface);
        let mut r = Renderer::new(&mut gpu, format);
        r.set_surface_size([w as f32, h as f32], scale);
        let mut prims = stripes();
        prims.push(glass(lens, Glint::NONE));
        r.upload(&mut gpu, &prims);
        r.submit(
            &mut gpu,
            surface,
            [0.0, 0.0, 0.0, 1.0],
            [W as f32, H as f32],
        );
        gpu.read_pixels_bgra8(surface)
    };
    let (plain, bent) = (draw(Lens::NONE), draw(LENS));
    let y = (32.0 * scale) as u32;
    let at = |px: &[u8], x: u32| px[((y * w + x) * 4 + 2) as usize];
    let left = (16.0 * scale) as u32;
    (left..left + (32.0 * scale) as u32)
        .filter(|&x| at(&plain, x).abs_diff(at(&bent, x)) > 8)
        .count()
}

#[test]
fn the_bend_is_in_points_and_spans_twice_the_pixels_at_twice_the_scale() {
    let (one, two) = (bent_reach(1.0), bent_reach(2.0));
    // The bevel, held to a quarter of the shorter side, is 12 points deep.
    assert!(one > 0 && one <= 12, "{one}");
    assert!(two > one && two <= 24, "{one} {two}");
}

/// The picture of a dark tinted surface over the stripes, set up by `make`.
fn tinted(make: impl FnOnce(&mut FrostedMaterial)) -> Vec<u8> {
    let mut surface = FrostedMaterial::new(Rect::new(16.0, 8.0, 64.0, 48.0), Corners::SHARP, 2.0);
    surface.color = viso_render::ColorOp {
        matrix: viso_render::ColorMatrix::tint([0.0, 0.0, 0.0], 0.8),
        gamma: 1.0,
        lookup: None,
    };
    make(&mut surface);
    picture(Some(Primitive::Frosted(Box::new(surface)))).0
}

#[test]
fn a_press_glows_from_where_it_lands_and_fades_with_its_reach() {
    let glow = viso_render::Glow {
        at: viso_render::Point::new(30.0, 20.0),
        radius: 20.0,
        strength: 0.6,
    };
    let (dark, lit) = (tinted(|_| {}), tinted(|s| s.glow = Some(glow)));
    let lift = |x, y| red(&lit, x, y) as i32 - red(&dark, x, y) as i32;
    assert!(
        lift(30, 20) > 80,
        "brightest where it landed: {}",
        lift(30, 20)
    );
    assert!(lift(30, 20) > lift(42, 20) + 20, "fainter out");
    assert_eq!(lift(70, 50), 0, "nothing past its reach");
}

#[test]
fn shapes_near_each_other_melt_into_one_and_far_ones_stay_apart() {
    let shapes = |gap: f32| {
        [
            (Rect::new(12.0, 16.0, 24.0, 32.0), 6.0),
            (Rect::new(36.0 + gap, 16.0, 24.0, 32.0), 6.0),
        ]
    };
    let melted = |gap: f32, spacing: f32| {
        tinted(|s| {
            let union = viso_render::GlassUnion::of(&shapes(gap), spacing).unwrap();
            s.rect = union.bounds();
            s.merged = Some(union);
        })
    };
    let (dark, plain) = (tinted(|_| {}), picture(None).0);
    // Glass: nearer the dark glass than what lies behind it.
    let glass = |px: &[u8], x, y| {
        let v = red(px, x, y) as i32;
        (v - red(&dark, x, y) as i32).abs() < (v - red(&plain, x, y) as i32).abs()
    };
    // Four points apart (over a white stripe), a blend of twelve fills the
    // gap between them.
    let near = melted(4.0, 12.0);
    assert!(glass(&near, 38, 32), "the gap is glass");
    // Without a blend, the gap shows what lies behind.
    let apart = melted(4.0, 0.0);
    assert_eq!(red(&apart, 38, 32), red(&plain, 38, 32), "the gap is clear");
    assert!(
        glass(&apart, 20, 32) && glass(&apart, 52, 32),
        "both shapes are glass"
    );
}

/// The red row picture of `over` on black, `W`×`H`.
fn on_black(over: Primitive) -> Vec<u8> {
    let mut gpu = CpuRaster::new();
    let surface = gpu.create_surface(RawWindowHandle::Headless, W, H);
    let format: TextureFormat = gpu.surface_format(surface);
    let mut r = Renderer::new(&mut gpu, format);
    r.set_surface_size([W as f32, H as f32], 1.0);
    let ground = quad(
        Rect::new(0.0, 0.0, W as f32, H as f32),
        Rgba::new(0.0, 0.0, 0.0, 1.0),
    );
    r.upload(&mut gpu, &[ground, over]);
    r.submit(
        &mut gpu,
        surface,
        [0.0, 0.0, 0.0, 1.0],
        [W as f32, H as f32],
    );
    gpu.read_pixels_bgra8(surface)
}

#[test]
fn glass_covers_what_a_box_of_its_corners_fills() {
    let rect = Rect::new(16.0, 8.0, 64.0, 48.0);
    let white = viso_render::ColorOp {
        matrix: viso_render::ColorMatrix::tint([1.0, 1.0, 1.0], 1.0),
        gamma: 1.0,
        lookup: None,
    };
    for shape in [
        viso_render::CornerShape::SMOOTH,
        viso_render::CornerShape::ROUND,
    ] {
        let corners = Corners::uniform(10.0).shaped(shape);
        let mut surface = FrostedMaterial::new(rect, corners, 2.0);
        surface.color = white;
        let glass = on_black(Primitive::Frosted(Box::new(surface)));
        let fill = on_black(Primitive::AnalyticRRect(viso_render::AnalyticRRect {
            rect,
            color: Rgba::new(1.0, 1.0, 1.0, 1.0),
            radius: corners,
            border: Border::NONE,
        }));
        let worst = (0..H)
            .flat_map(|y| (0..W).map(move |x| (x, y)))
            .map(|(x, y)| (red(&glass, x, y) as i32 - red(&fill, x, y) as i32).abs())
            .max()
            .unwrap();
        assert!(worst <= 2, "{shape:?}: glass and box part by {worst}");
    }
}

#[test]
fn a_sheen_falls_across_the_face_from_the_light() {
    let mut surface = FrostedMaterial::new(Rect::new(16.0, 8.0, 64.0, 48.0), Corners::SHARP, 1.25);
    let plain = on_black(Primitive::Frosted(Box::new(surface)));
    surface.glint = Glint {
        strength: 1.0,
        light: 0.0,
        width: 0.0,
    };
    let lit = on_black(Primitive::Frosted(Box::new(surface)));
    let lift = |y| red(&lit, 48, y) as i32 - red(&plain, 48, y) as i32;
    assert!(lift(12) >= 3, "near the light: {}", lift(12));
    assert!(lift(12) > lift(52) + 2, "{} {}", lift(12), lift(52));
    assert!(lift(52) <= 1, "faint to nothing away from it: {}", lift(52));
}

#[test]
fn the_bevel_shades_a_band_inside_the_rim_away_from_the_light() {
    let gray = |over: Option<FrostedMaterial>| {
        let mut gpu = CpuRaster::new();
        let surface = gpu.create_surface(RawWindowHandle::Headless, W, H);
        let format: TextureFormat = gpu.surface_format(surface);
        let mut r = Renderer::new(&mut gpu, format);
        r.set_surface_size([W as f32, H as f32], 1.0);
        let mut prims = vec![quad(
            Rect::new(0.0, 0.0, W as f32, H as f32),
            Rgba::new(0.2, 0.2, 0.2, 1.0),
        )];
        prims.extend(over.map(|m| Primitive::Frosted(Box::new(m))));
        r.upload(&mut gpu, &prims);
        r.submit(
            &mut gpu,
            surface,
            [0.0, 0.0, 0.0, 1.0],
            [W as f32, H as f32],
        );
        gpu.read_pixels_bgra8(surface)
    };
    let mut surface = FrostedMaterial::new(Rect::new(16.0, 8.0, 64.0, 48.0), Corners::SHARP, 1.25);
    surface.glint.light = 0.0;
    let flat = gray(Some(surface));
    // Over an even backdrop the lens bends nothing to see.
    surface.lens = Lens {
        refraction: 6.0,
        bevel: 12.0,
        dispersion: 0.0,
    };
    let shaded = gray(Some(surface));
    let shade = |y| red(&flat, 48, y) as i32 - red(&shaded, 48, y) as i32;
    // Six in from the bottom wall, away from the light, the band is darkest.
    assert!(shade(56 - 6) >= 2, "{}", shade(56 - 6));
    assert_eq!(shade(8 + 6), 0, "the wall facing the light");
    assert_eq!(shade(32), 0, "past the band");
    // Frosted glass that bends nothing has no bevel to shade.
    surface.lens.refraction = 0.0;
    let frosted = gray(Some(surface));
    assert_eq!(red(&frosted, 48, 56 - 6), red(&flat, 48, 56 - 6));
}

#[test]
fn a_press_ripples_the_backdrop_out_in_a_ring() {
    let glow = viso_render::Glow {
        at: viso_render::Point::new(48.0, 32.0),
        radius: 30.0,
        strength: 0.35,
    };
    let still = picture(Some(plain())).0;
    let pressed = {
        let mut surface = FrostedMaterial::new(
            Rect::new(16.0, 8.0, 64.0, 48.0),
            Corners::uniform(12.0),
            1.25,
        );
        surface.glow = Some(glow);
        picture(Some(Primitive::Frosted(Box::new(surface)))).0
    };
    // Along the ring, 21 out, the stripes move under the glass.
    let moved = (20..76)
        .map(|x| (red(&pressed, x, 32) as i32 - red(&still, x, 32) as i32).abs())
        .max()
        .unwrap();
    assert!(moved > 100, "{moved}");
    // Far past it, nothing.
    assert!((red(&pressed, 20, 12) as i32 - red(&still, 20, 12) as i32).abs() <= 1);
}
