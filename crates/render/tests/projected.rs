//! A layer seen in perspective: drawn offscreen and composited through a
//! homography, its slanted edges antialiased, its back hidden when it asks,
//! and the target it drew kept while only its turn moves.

use viso_gpu::{CpuRaster, GpuBackend, RawWindowHandle, SurfaceId, TextureFormat};
use viso_math::Vec2;
use viso_render::{
    Border, Homography, LayerClip, Primitive, Projection, Quad, Rect, Renderer, Rgba,
};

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

fn tinted(rect: Rect, color: Rgba) -> Primitive {
    Primitive::Quad(Quad {
        rect,
        color,
        radius: 0.0,
        border: Border::NONE,
    })
}

const SKY: Rgba = Rgba::new(0.05, 0.05, 0.1, 1.0);
const CARD: Rgba = Rgba::new(0.9, 0.5, 0.2, 1.0);
const GREEN: Rgba = Rgba::new(0.05, 0.9, 0.35, 1.0);

const BOX: Rect = Rect {
    x: 40.0,
    y: 30.0,
    w: 80.0,
    h: 60.0,
};

/// A card with a stripe across it, turned `x` then `y` radians about its
/// center, seen from 200 points away, beside a tile colored `apart`.
fn card(turn: Option<(f32, f32, bool)>, apart: Rgba) -> Vec<Primitive> {
    let mut out = vec![
        tinted(Rect::new(0.0, 0.0, W as f32, H as f32), SKY),
        Primitive::Layer(LayerClip {
            clip: BOX,
            opacity: 1.0,
            blur_sigma: 0.0,
            backdrop_sigma: 0.0,
        }),
    ];
    if let Some((x, y, hide_back)) = turn {
        let center = Vec2::new(BOX.x + BOX.w * 0.5, BOX.y + BOX.h * 0.5);
        out.push(Primitive::Project(Projection {
            homography: Homography::tilt(center, x, y, 200.0),
            hide_back,
        }));
    }
    out.push(tinted(BOX, CARD));
    out.push(tinted(Rect::new(BOX.x, BOX.y + 24.0, BOX.w, 12.0), GREEN));
    out.push(Primitive::LayerEnd);
    out.push(tinted(Rect::new(4.0, 4.0, 12.0, 12.0), apart));
    out
}

fn draw(gpu: &mut CpuRaster, surface: SurfaceId, r: &mut Renderer, frame: &[Primitive]) -> Vec<u8> {
    r.upload(gpu, frame);
    r.submit(gpu, surface, [0.0, 0.0, 0.0, 1.0], [W as f32, H as f32]);
    gpu.read_pixels_bgra8(surface)
}

fn fresh(frame: &[Primitive]) -> Vec<u8> {
    let (mut gpu, surface, mut r) = renderer();
    draw(&mut gpu, surface, &mut r, frame)
}

/// Whether pixel `(x, y)` of `px` is the card's color, give or take.
fn is_card(px: &[u8], x: u32, y: u32) -> bool {
    let at = ((y * W + x) * 4) as usize;
    // BGRA: an orange card is red-heavy and blue-light.
    px[at + 2] > 200 && px[at] < 140
}

/// How many rows of column `x` show the card.
fn height(px: &[u8], x: u32) -> u32 {
    (0..H).filter(|&y| is_card(px, x, y)).count() as u32
}

#[test]
fn an_unturned_plane_draws_what_the_layer_draws() {
    let flat = fresh(&card(None, SKY));
    let projected = fresh(&card(Some((0.0, 0.0, false)), SKY));
    let worst = flat
        .iter()
        .zip(&projected)
        .map(|(a, b)| a.abs_diff(*b))
        .max();
    assert_eq!(worst, Some(0));
}

#[test]
fn a_card_turned_about_its_upright_narrows_its_far_side() {
    let px = fresh(&card(Some((0.0, 0.6, false)), SKY));
    let lit: Vec<u32> = (0..W).filter(|&x| height(&px, x) > 0).collect();
    let (left, right) = (*lit.first().unwrap(), *lit.last().unwrap());
    // Foreshortened: narrower than the card, and its far edge shorter.
    assert!(right - left < 70, "{left}..{right}");
    assert!(
        height(&px, left + 2) > height(&px, right - 2) + 6,
        "{} {}",
        height(&px, left + 2),
        height(&px, right - 2)
    );
    // Its slanted edges ramp over a pixel: some pixels lie between the card
    // and the sky.
    let between = (0..W * H).filter(|&i| {
        let at = (i * 4) as usize;
        px[at + 2] > 60 && px[at + 2] < 180 && px[at + 1] < 120
    });
    assert!(between.count() > 20);
}

#[test]
fn a_card_turned_past_a_quarter_shows_its_back_unless_it_hides_it() {
    let shown = fresh(&card(Some((0.0, 2.6, false)), SKY));
    assert!((0..W).any(|x| height(&shown, x) > 0), "its back, mirrored");
    let hidden = fresh(&card(Some((0.0, 2.6, true)), SKY));
    assert!((0..W).all(|x| height(&hidden, x) == 0), "nothing of it");
}

#[test]
fn turning_a_still_card_composites_the_target_it_drew() {
    let (mut gpu, surface, mut r) = renderer();
    let mut kept = 0;
    let mut frame = |turn: f32, apart: Rgba| {
        let scene = card(Some((0.2, turn, false)), apart);
        let px = draw(&mut gpu, surface, &mut r, &scene);
        assert!(px == fresh(&scene), "a turn draws what a fresh frame draws");
        let now = r.damage_stats().layers_kept;
        let this = now - kept;
        kept = now;
        this
    };
    assert_eq!(frame(0.0, SKY), 0);
    assert_eq!(frame(0.1, SKY), 0, "held still for a frame");
    assert_eq!(frame(0.2, SKY), 0, "pinned, and drawn into");
    assert_eq!(frame(0.3, SKY), 1, "turned: the same pixels");
    assert_eq!(frame(0.3, GREEN), 1, "beside it: the same pixels");
}
