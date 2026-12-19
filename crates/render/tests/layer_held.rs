//! An offscreen layer whose content holds still keeps the target it was drawn
//! into: once its content has held for a frame its target is pinned, and once
//! drawn into, a frame that redraws for anything else draws, blurs and filters
//! nothing of it, compositing the pixels it already has.

use viso_gpu::{CpuRaster, GpuBackend, RawWindowHandle, SurfaceId, TextureFormat};
use viso_render::{Border, LayerClip, Primitive, Quad, Rect, Renderer, Rgba};

const W: u32 = 160;
const H: u32 = 120;

fn renderer() -> (CpuRaster, SurfaceId, Renderer) {
    let mut gpu = CpuRaster::new();
    let surface = gpu.create_surface(RawWindowHandle::Headless, W, H);
    let format: TextureFormat = gpu.surface_format(surface);
    let mut r = Renderer::new(&mut gpu, format);
    r.set_surface_size([W as f32, H as f32], 1.0);
    (gpu, surface, r)
}

fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
    Rect { x, y, w, h }
}

fn tinted(rect: Rect, color: Rgba) -> Primitive {
    Primitive::Quad(Quad {
        rect,
        color,
        radius: 0.0,
        border: Border::NONE,
    })
}

fn layer(clip: Rect, opacity: f32, blur_sigma: f32) -> Primitive {
    Primitive::Layer(LayerClip {
        clip,
        opacity,
        blur_sigma,
        backdrop_sigma: 0.0,
    })
}

const WARM: Rgba = Rgba::new(0.75, 0.4, 0.25, 1.0);
const GREEN: Rgba = Rgba::new(0.05, 0.9, 0.35, 1.0);
const SKY: Rgba = Rgba::new(0.2, 0.35, 0.5, 1.0);

/// A blurred card holding `inside`, faded to `opacity`, with a translucent
/// badge of its own, beside a tile colored `apart`.
fn scene(inside: Rgba, opacity: f32, apart: Rgba) -> Vec<Primitive> {
    vec![
        tinted(rect(0.0, 0.0, W as f32, H as f32), SKY),
        layer(rect(10.0, 10.0, 80.0, 70.0), opacity, 2.5),
        tinted(rect(16.0, 16.0, 50.0, 40.0), inside),
        layer(rect(40.0, 30.0, 40.0, 40.0), 0.5, 0.0),
        tinted(rect(44.0, 34.0, 30.0, 30.0), WARM),
        tinted(rect(52.0, 42.0, 24.0, 24.0), GREEN),
        Primitive::LayerEnd,
        Primitive::LayerEnd,
        tinted(rect(120.0, 80.0, 24.0, 24.0), apart),
    ]
}

/// What a renderer that never saw an earlier frame draws.
fn fresh(primitives: &[Primitive]) -> Vec<u8> {
    let (mut gpu, surface, mut r) = renderer();
    r.upload(&mut gpu, primitives);
    r.submit(
        &mut gpu,
        surface,
        [0.0, 0.0, 0.0, 1.0],
        [W as f32, H as f32],
    );
    gpu.read_pixels_bgra8(surface)
}

#[test]
fn a_still_layer_keeps_its_drawn_target() {
    let (mut gpu, surface, mut r) = renderer();
    let mut kept = 0;
    let mut draw = |primitives: &[Primitive]| {
        r.upload(&mut gpu, primitives);
        r.submit(
            &mut gpu,
            surface,
            [0.0, 0.0, 0.0, 1.0],
            [W as f32, H as f32],
        );
        let now = r.damage_stats().layers_kept;
        let this = now - kept;
        kept = now;
        let pixels = gpu.read_pixels_bgra8(surface);
        assert!(pixels == fresh(primitives), "a kept layer is the drawn one");
        this
    };

    assert_eq!(draw(&scene(WARM, 1.0, WARM)), 0, "a first frame draws");
    assert_eq!(draw(&scene(WARM, 1.0, GREEN)), 0, "held still for a frame");
    assert_eq!(draw(&scene(WARM, 1.0, WARM)), 0, "pinned, and drawn into");
    assert_eq!(
        draw(&scene(WARM, 1.0, GREEN)),
        2,
        "the card and the badge in it draw nothing"
    );
    assert_eq!(
        draw(&scene(WARM, 0.6, WARM)),
        2,
        "fading the card composites the same pixels"
    );
    assert_eq!(draw(&scene(GREEN, 0.6, GREEN)), 0, "its content changed");
    assert_eq!(draw(&scene(GREEN, 0.6, WARM)), 0);
    assert_eq!(draw(&scene(GREEN, 0.6, GREEN)), 0);
    assert_eq!(draw(&scene(GREEN, 0.6, WARM)), 2, "held again");
}

#[test]
fn a_layer_still_through_patched_frames_asks_for_the_upload_that_pins_it() {
    let (mut gpu, surface, mut r) = renderer();
    let mut uploads = 0;
    let mut kept = 0;
    let mut frame = |primitives: &[Primitive], first: bool| {
        // What the window driver does: patch the tile that changed, unless
        // the renderer asks for the whole upload that pins its layers.
        if first || r.upload_pins_layers() || !r.patch(&mut gpu, primitives, &[8]) {
            r.upload(&mut gpu, primitives);
            uploads += 1;
        }
        r.submit(
            &mut gpu,
            surface,
            [0.0, 0.0, 0.0, 1.0],
            [W as f32, H as f32],
        );
        assert!(gpu.read_pixels_bgra8(surface) == fresh(primitives));
        let now = r.damage_stats().layers_kept;
        let this = now - kept;
        kept = now;
        this
    };
    frame(&scene(WARM, 1.0, WARM), true);
    let mut drawn = 0;
    for i in 0..12 {
        let apart = if i % 2 == 0 { GREEN } else { WARM };
        drawn += 2 - frame(&scene(WARM, 1.0, apart), false);
    }
    assert_eq!(uploads, 2, "one whole upload pinned the card");
    assert!(
        drawn <= 2 * (LAYER_STILL_ENCODES + 2),
        "the card and its badge stopped drawing: drawn {drawn} times"
    );
    assert!(!r.upload_pins_layers(), "nothing more to pin");
}

/// How many still frames a layer waits before asking to be pinned.
const LAYER_STILL_ENCODES: u64 = 3;

/// A faded group of overlapping tiles: a layer a raster that draws only
/// what is composited would fold into its composite.
fn group(opacity: f32, apart: Rgba) -> Vec<Primitive> {
    vec![
        tinted(rect(0.0, 0.0, W as f32, H as f32), SKY),
        layer(rect(20.0, 20.0, 60.0, 40.0), opacity, 0.0),
        tinted(rect(20.0, 20.0, 40.0, 40.0), WARM),
        tinted(rect(40.0, 20.0, 40.0, 40.0), GREEN),
        Primitive::LayerEnd,
        tinted(rect(120.0, 80.0, 24.0, 24.0), apart),
    ]
}

#[test]
fn a_kept_layer_composited_again_shows_what_it_drew() {
    let (mut gpu, surface, mut r) = renderer();
    let mut draw = |primitives: &[Primitive]| {
        r.upload(&mut gpu, primitives);
        r.submit(
            &mut gpu,
            surface,
            [0.0, 0.0, 0.0, 1.0],
            [W as f32, H as f32],
        );
        assert!(gpu.read_pixels_bgra8(surface) == fresh(primitives));
        r.damage_stats().layers_kept
    };
    draw(&group(0.5, WARM));
    draw(&group(0.5, GREEN));
    // Pinned, and drawn into as its composite is drawn again.
    assert_eq!(draw(&group(0.6, WARM)), 0);
    assert_eq!(draw(&group(0.6, GREEN)), 1, "held still: kept");
    // Its composite drawn again over its whole box, from the target it kept.
    assert_eq!(draw(&group(0.7, GREEN)), 2);
    assert_eq!(draw(&group(0.4, WARM)), 3);
}

#[test]
fn a_snapshot_draws_offscreen_what_draws_in_place_and_keeps_it() {
    let tiles = |snapshot: bool, apart: Rgba| {
        let mut out = vec![
            tinted(rect(0.0, 0.0, W as f32, H as f32), SKY),
            layer(rect(10.0, 10.0, 100.0, 80.0), 1.0, 0.0),
        ];
        if snapshot {
            out.push(Primitive::Snapshot);
        }
        for i in 0..12 {
            let t = i as f32 / 12.0;
            out.push(tinted(
                rect(12.0 + 7.0 * i as f32, 14.0 + 5.0 * i as f32, 20.5, 13.25),
                Rgba::new(0.9 - 0.6 * t, 0.3 + 0.5 * t, 0.4, 0.5 + 0.5 * t),
            ));
        }
        out.push(Primitive::LayerEnd);
        out.push(tinted(rect(120.0, 80.0, 24.0, 24.0), apart));
        out
    };
    // Translucent tiles over each other round once more through a target.
    let (a, b) = (fresh(&tiles(true, WARM)), fresh(&tiles(false, WARM)));
    let worst = a.iter().zip(&b).map(|(x, y)| x.abs_diff(*y)).max();
    assert!(
        worst <= Some(1),
        "drawn offscreen, the pixels drawn in place"
    );
    let (mut gpu, surface, mut r) = renderer();
    for apart in [WARM, GREEN, WARM] {
        r.upload(&mut gpu, &tiles(true, apart));
        r.submit(
            &mut gpu,
            surface,
            [0.0, 0.0, 0.0, 1.0],
            [W as f32, H as f32],
        );
    }
    assert_eq!(r.frame_stats().offscreen_passes, 1);
    let scene = tiles(true, GREEN);
    r.upload(&mut gpu, &scene);
    r.submit(
        &mut gpu,
        surface,
        [0.0, 0.0, 0.0, 1.0],
        [W as f32, H as f32],
    );
    assert_eq!(r.damage_stats().layers_kept, 1);
    assert!(gpu.read_pixels_bgra8(surface) == fresh(&scene));
}
