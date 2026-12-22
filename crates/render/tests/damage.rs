//! Damage-driven present: a frame redraws only what changed, and what
//! it shows is exactly what drawing the whole frame shows.
//!
//! Each case presents a scene on a renderer that keeps its surface, changes
//! it, presents again, and requires the surface to be pixel-identical to the
//! changed scene drawn from scratch on a fresh surface — while the kept one
//! redrew only part of it, or nothing.

use viso_gpu::{CpuRaster, GpuBackend, RawWindowHandle, SurfaceId};
use viso_render::damage::Region;
use viso_render::{
    Affine2, Border, LayerClip, Primitive, Quad, Rect, Renderer, Rgba, TransformSlot,
    TransformUpdate,
};

const W: u32 = 96;
const H: u32 = 96;
const CLEAR: [f32; 4] = [0.05, 0.05, 0.1, 1.0];

struct Kept {
    gpu: CpuRaster,
    surface: SurfaceId,
    r: Renderer,
}

impl Kept {
    fn new() -> Kept {
        let mut gpu = CpuRaster::new();
        let surface = gpu.create_surface(RawWindowHandle::Headless, W, H);
        let format = gpu.surface_format(surface);
        let mut r = Renderer::new(&mut gpu, format);
        r.set_surface_size([W as f32, H as f32], 1.0);
        Kept { gpu, surface, r }
    }

    fn upload(&mut self, scene: &[Primitive]) {
        self.r.upload(&mut self.gpu, scene);
    }

    fn present(&mut self) -> Vec<u8> {
        self.r
            .submit(&mut self.gpu, self.surface, CLEAR, [W as f32, H as f32]);
        self.gpu.read_pixels_bgra8(self.surface)
    }
}

/// `scene` drawn whole on a fresh surface.
fn fresh(scene: &[Primitive]) -> Vec<u8> {
    let mut k = Kept::new();
    k.upload(scene);
    k.present()
}

fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
    Rect { x, y, w, h }
}

fn quad(r: Rect, color: Rgba) -> Primitive {
    Primitive::Quad(Quad {
        rect: r,
        color,
        radius: 2.0,
        border: Border::NONE,
    })
}

fn layer(clip: Rect, opacity: f32) -> Primitive {
    Primitive::Layer(LayerClip {
        clip,
        opacity,
        blur_sigma: 0.0,
        backdrop_sigma: 0.0,
    })
}

/// Rows of translucent quads, so a redraw that drew one twice would show.
fn rows(n: usize, changed: Option<usize>) -> Vec<Primitive> {
    (0..n)
        .map(|i| {
            let alpha = if changed == Some(i) { 0.9 } else { 0.5 };
            quad(
                rect(4.0, 4.0 + i as f32 * 8.0, 80.0, 6.0),
                Rgba::new(0.9, 0.4 + i as f32 * 0.03, 0.2, alpha),
            )
        })
        .collect()
}

/// Requires two frames to be pixel-identical, naming where they differ.
#[track_caller]
fn same(a: &[u8], b: &[u8]) {
    let diffs: Vec<(u32, u32, [u8; 4], [u8; 4])> = a
        .chunks(4)
        .zip(b.chunks(4))
        .enumerate()
        .filter(|(_, (p, q))| p != q)
        .map(|(i, (p, q))| {
            let i = i as u32;
            (i % W, i / W, p.try_into().unwrap(), q.try_into().unwrap())
        })
        .collect();
    assert!(
        diffs.is_empty(),
        "{} pixels differ, first {:?}",
        diffs.len(),
        &diffs[..diffs.len().min(6)]
    );
}

fn redrew(r: &Renderer) -> f32 {
    match r.last_damage() {
        Region::Empty => 0.0,
        Region::Full => (W * H) as f32,
        Region::Rects(rects) => rects.iter().map(|r| r.w * r.h).sum(),
    }
}

#[test]
fn an_unchanged_frame_is_not_submitted() {
    let mut k = Kept::new();
    k.upload(&rows(8, None));
    let first = k.present();
    assert_eq!(
        k.r.last_damage(),
        &Region::Full,
        "the first frame draws whole"
    );
    k.upload(&rows(8, None));
    let again = k.present();
    assert_eq!(k.r.last_damage(), &Region::Empty);
    assert_eq!(k.r.damage_stats().skipped_frames, 1);
    assert_eq!(first, again);
}

#[test]
fn a_changed_row_redraws_that_row_only_and_matches_a_whole_frame() {
    let mut k = Kept::new();
    k.upload(&rows(10, None));
    k.present();
    let changed = rows(10, Some(4));
    k.upload(&changed);
    let partial = k.present();
    let Region::Rects(rects) = *k.r.last_damage() else {
        panic!("one row is a partial redraw: {:?}", k.r.last_damage());
    };
    assert_eq!(rects.len(), 1);
    assert!(redrew(&k.r) < 0.1 * (W * H) as f32, "{rects:?}");
    same(&partial, &fresh(&changed));
    assert_eq!(k.r.damage_stats().partial_frames, 1);
}

/// `rows` over an opaque backdrop filling the surface, which the renderer
/// clears to rather than draws.
fn on_backdrop(changed: Option<usize>) -> Vec<Primitive> {
    let backdrop = Primitive::Quad(Quad {
        rect: rect(0.0, 0.0, W as f32, H as f32),
        color: Rgba {
            r: 0.3,
            g: 0.2,
            b: 0.1,
            a: 1.0,
        },
        radius: 0.0,
        border: Border::NONE,
    });
    std::iter::once(backdrop).chain(rows(10, changed)).collect()
}

#[test]
fn a_changed_row_over_a_backdrop_clears_to_the_backdrop() {
    let mut k = Kept::new();
    k.upload(&on_backdrop(None));
    k.present();
    let changed = on_backdrop(Some(4));
    k.upload(&changed);
    let partial = k.present();
    assert!(matches!(k.r.last_damage(), Region::Rects(_)));
    same(&partial, &fresh(&changed));
}

#[test]
fn an_inserted_row_damages_where_it_lands_not_everything_after() {
    let mut k = Kept::new();
    let mut scene = rows(10, None);
    k.upload(&scene);
    k.present();
    scene.insert(
        3,
        quad(rect(60.0, 60.0, 10.0, 10.0), Rgba::new(0.0, 1.0, 0.0, 0.7)),
    );
    k.upload(&scene);
    let partial = k.present();
    assert!(
        redrew(&k.r) < 0.05 * (W * H) as f32,
        "{:?}",
        k.r.last_damage()
    );
    same(&partial, &fresh(&scene));

    scene.remove(3);
    k.upload(&scene);
    same(&k.present(), &fresh(&scene));
}

#[test]
fn a_moved_root_damages_where_it_was_and_where_it_is() {
    let scene = |dy: f32, root: bool| {
        let mut out = vec![quad(
            rect(0.0, 0.0, 96.0, 96.0),
            Rgba::new(0.2, 0.2, 0.2, 1.0),
        )];
        out.push(layer(rect(10.0, 10.0, 40.0, 40.0), 1.0));
        if root {
            out.push(Primitive::Transform(TransformSlot(0)));
        }
        out.push(quad(
            rect(12.0, 12.0 + dy, 20.0, 10.0),
            Rgba::new(1.0, 0.0, 0.0, 0.8),
        ));
        out.push(quad(
            rect(12.0, 30.0 + dy, 20.0, 10.0),
            Rgba::new(0.0, 0.0, 1.0, 0.8),
        ));
        if root {
            out.push(Primitive::TransformEnd);
        }
        out.push(Primitive::LayerEnd);
        out.push(quad(
            rect(70.0, 70.0, 10.0, 10.0),
            Rgba::new(1.0, 1.0, 1.0, 1.0),
        ));
        out
    };
    let mut k = Kept::new();
    k.r.upload_with_transforms(
        &mut k.gpu,
        &scene(0.0, true),
        &[Affine2::translate(0.0, 0.0)],
    );
    k.present();
    assert_eq!(
        k.r.set_transforms(&[Affine2::translate(0.0, -6.0)]),
        TransformUpdate::Moved
    );
    let moved = k.present();
    assert!(
        redrew(&k.r) <= 50.0 * 50.0,
        "the clip bounds it: {:?}",
        k.r.last_damage()
    );
    same(&moved, &fresh(&scene(-6.0, false)));
    k.present();
    assert_eq!(
        k.r.last_damage(),
        &Region::Empty,
        "a held position is no damage"
    );
}

#[test]
fn a_translucent_layer_s_content_damages_its_composite() {
    let scene = |inner: Rgba| {
        vec![
            quad(rect(0.0, 0.0, 96.0, 96.0), Rgba::new(0.3, 0.3, 0.3, 1.0)),
            layer(rect(20.0, 20.0, 40.0, 40.0), 0.5),
            quad(rect(22.0, 22.0, 30.0, 30.0), inner),
            quad(rect(30.0, 30.0, 30.0, 30.0), Rgba::new(0.0, 0.0, 1.0, 1.0)),
            Primitive::LayerEnd,
        ]
    };
    let mut k = Kept::new();
    k.upload(&scene(Rgba::new(1.0, 0.0, 0.0, 1.0)));
    k.present();
    let changed = scene(Rgba::new(0.0, 1.0, 0.0, 1.0));
    k.upload(&changed);
    let partial = k.present();
    assert!(
        matches!(k.r.last_damage(), Region::Rects(_)),
        "{:?}",
        k.r.last_damage()
    );
    same(&partial, &fresh(&changed));
}

#[test]
fn a_new_clear_color_or_size_redraws_whole() {
    let mut k = Kept::new();
    k.upload(&rows(4, None));
    k.present();
    k.r.submit(
        &mut k.gpu,
        k.surface,
        [0.0, 0.0, 0.0, 1.0],
        [W as f32, H as f32],
    );
    assert_eq!(k.r.last_damage(), &Region::Full);
    k.r.damage_all();
    k.r.submit(
        &mut k.gpu,
        k.surface,
        [0.0, 0.0, 0.0, 1.0],
        [W as f32, H as f32],
    );
    assert_eq!(k.r.last_damage(), &Region::Full);
}

#[test]
fn most_of_the_surface_changing_is_a_whole_frame() {
    let mut k = Kept::new();
    k.upload(&[quad(
        rect(0.0, 0.0, 90.0, 90.0),
        Rgba::new(1.0, 0.0, 0.0, 1.0),
    )]);
    k.present();
    let changed = [quad(
        rect(0.0, 0.0, 90.0, 90.0),
        Rgba::new(0.0, 1.0, 0.0, 1.0),
    )];
    k.upload(&changed);
    same(&k.present(), &fresh(&changed));
    assert_eq!(k.r.last_damage(), &Region::Full);
    assert_eq!(k.r.damage_stats().full_frame_fallbacks, 2);
}

#[test]
fn partial_redraw_off_draws_every_frame_whole() {
    let mut k = Kept::new();
    k.r.set_partial_redraw(false);
    k.upload(&rows(4, None));
    k.present();
    k.present();
    assert_eq!(k.r.last_damage(), &Region::Full);
    assert_eq!(k.r.damage_stats().skipped_frames, 0);
}

/// A renderer on a surface whose drawable comes back to every frame with
/// nothing in it, as a Metal drawable or a WebGPU canvas texture does.
fn forgetful() -> Kept {
    let mut gpu = CpuRaster::new();
    gpu.set_keeps_frames(false);
    let surface = gpu.create_surface(RawWindowHandle::Headless, W, H);
    let mut r = Renderer::for_surface(&mut gpu, surface);
    r.set_surface_size([W as f32, H as f32], 1.0);
    Kept { gpu, surface, r }
}

#[test]
fn a_drawable_that_keeps_nothing_is_redrawn_in_part_from_a_kept_frame() {
    let mut k = forgetful();
    k.upload(&rows(10, None));
    same(&k.present(), &fresh(&rows(10, None)));
    // The first frame, damaged whole, went straight to the drawable: the
    // first one damaged in part draws whole into the kept frame.
    k.upload(&rows(10, Some(2)));
    same(&k.present(), &fresh(&rows(10, Some(2))));
    assert_eq!(k.r.last_damage(), &Region::Full);
    let changed = rows(10, Some(4));
    k.upload(&changed);
    let partial = k.present();
    assert!(
        matches!(k.r.last_damage(), Region::Rects(_)),
        "one row redraws in part: {:?}",
        k.r.last_damage()
    );
    assert_eq!(k.r.damage_stats().partial_frames, 1);
    same(&partial, &fresh(&changed));
}

#[test]
fn a_frame_drawn_whole_past_the_kept_frame_leaves_it_stale() {
    let mut k = forgetful();
    k.upload(&rows(10, None));
    k.present();
    // Every row changes: damaged whole, drawn straight into the drawable.
    let all: Vec<Primitive> = (0..10).map(|i| rows(10, Some(i)).remove(i)).collect();
    k.upload(&all);
    same(&k.present(), &fresh(&all));
    assert_eq!(k.r.last_damage(), &Region::Full);
    // The kept frame missed that one, so the next damaged in part draws whole
    // into it, and the one after in part again.
    let mut one = all.clone();
    one[2] = rows(10, None).remove(2);
    k.upload(&one);
    same(&k.present(), &fresh(&one));
    assert_eq!(k.r.last_damage(), &Region::Full);
    let mut two = one.clone();
    two[7] = rows(10, None).remove(7);
    k.upload(&two);
    same(&k.present(), &fresh(&two));
    assert!(matches!(k.r.last_damage(), Region::Rects(_)));
}

/// A frame damaged in part that does not pay for the kept frame, right after
/// one that did, is drawn whole: the drawable holds nothing to draw over.
#[test]
fn a_frame_not_kept_after_a_kept_one_is_drawn_whole() {
    let mut k = forgetful();
    let marker = quad(rect(4.0, 4.0, 20.0, 20.0), Rgba::new(1.0, 0.0, 0.0, 1.0));
    // Many instances in a small corner: heavy to draw whole, little damaged.
    let pile = |color: Rgba| -> Vec<Primitive> {
        std::iter::once(marker.clone())
            .chain((0..200).map(|_| quad(rect(60.0, 60.0, 10.0, 10.0), color)))
            .collect()
    };
    let (blue, green) = (Rgba::new(0.0, 0.0, 1.0, 0.5), Rgba::new(0.0, 1.0, 0.0, 0.5));
    for scene in [pile(blue), pile(green), pile(blue)] {
        k.upload(&scene);
        same(&k.present(), &fresh(&scene));
    }
    assert!(
        matches!(k.r.last_damage(), Region::Rects(_)),
        "the pile redraws in part from the kept frame"
    );
    // The pile goes: little is damaged, and the marker alone does not pay
    // for the kept frame.
    let alone = [marker.clone()];
    k.upload(&alone);
    same(&k.present(), &fresh(&alone));
    assert_eq!(k.r.last_damage(), &Region::Full);
}

/// The kept frame is let go after a run of frames drawn whole, and on a
/// memory warning; the next frame damaged in part makes it again, drawing it
/// whole, and the one after redraws in part.
#[test]
fn a_kept_frame_unused_for_a_while_is_let_go_and_made_again() {
    let kept_bytes = (W * H * 4) as usize;
    let mut k = forgetful();
    let base = rows(10, None);
    let all: Vec<Primitive> = (0..10).map(|i| rows(10, Some(i)).remove(i)).collect();
    let mut one = base.clone();
    one[3] = all[3].clone();
    for scene in [&base, &one, &base] {
        k.upload(scene);
        same(&k.present(), &fresh(scene));
    }
    assert!(matches!(k.r.last_damage(), Region::Rects(_)));
    assert!(
        k.r.trim_caches(&mut k.gpu) >= kept_bytes,
        "held, then let go"
    );
    for scene in [&one, &base] {
        k.upload(scene);
        same(&k.present(), &fresh(scene));
    }
    assert!(matches!(k.r.last_damage(), Region::Rects(_)));

    // Every row changes every frame: each is drawn whole, past the kept
    // frame, until it is let go.
    for i in 0..300 {
        let scene = if i % 2 == 0 { &all } else { &base };
        k.upload(scene);
        k.present();
        assert_eq!(k.r.last_damage(), &Region::Full);
    }
    assert!(k.r.trim_caches(&mut k.gpu) < kept_bytes, "already let go");
    k.upload(&one);
    same(&k.present(), &fresh(&one));
    assert_eq!(k.r.last_damage(), &Region::Full, "made again, drawn whole");
    k.upload(&base);
    same(&k.present(), &fresh(&base));
    assert!(matches!(k.r.last_damage(), Region::Rects(_)));
}

/// A 24×24 grid of small quads, the `hot` one brighter: one draw of many
/// instances, which a partial redraw cuts to the run its rect reaches.
fn grid(hot: Option<usize>) -> Vec<Primitive> {
    (0..576)
        .map(|i| {
            let a = if hot == Some(i) { 0.95 } else { 0.6 };
            quad(
                rect((i % 24) as f32 * 4.0, (i / 24) as f32 * 4.0, 3.5, 3.5),
                Rgba::new(0.2, 0.7, 0.9, a),
            )
        })
        .collect()
}

#[test]
fn a_draw_cut_to_the_instances_a_rect_reaches_matches_a_whole_frame() {
    for keeps in [true, false] {
        let mut k = if keeps { Kept::new() } else { forgetful() };
        for hot in [None, Some(3), Some(300), Some(301), Some(575)] {
            let scene = grid(hot);
            k.upload(&scene);
            same(&k.present(), &fresh(&scene));
        }
        assert!(
            k.r.damage_stats().partial_frames >= 3,
            "{:?}",
            k.r.damage_stats()
        );
    }
}

#[test]
fn a_frame_too_light_to_pay_for_the_copy_is_drawn_whole() {
    let mut k = forgetful();
    let spot = |a: f32| {
        vec![quad(
            rect(40.0, 40.0, 8.0, 8.0),
            Rgba::new(0.9, 0.3, 0.2, a),
        )]
    };
    for a in [0.5, 0.7, 0.9] {
        k.upload(&spot(a));
        same(&k.present(), &fresh(&spot(a)));
        assert_eq!(k.r.last_damage(), &Region::Full);
    }
    assert_eq!(k.r.damage_stats().partial_frames, 0);
}

/// A block of ink over a dark ground, on glass when `glass`; `light` lays a
/// light patch under it, reaching over a corner of the block only, or on
/// glass far from it.
fn inked(glass: bool, light: bool) -> Vec<Primitive> {
    let mut scene = vec![quad(
        rect(0.0, 0.0, 96.0, 96.0),
        Rgba::new(0.03, 0.03, 0.05, 1.0),
    )];
    let patch = match glass {
        true => rect(52.0, 12.0, 18.0, 56.0),
        false => rect(26.0, 26.0, 40.0, 40.0),
    };
    let tone = if light { 0.95 } else { 0.03 };
    scene.push(quad(patch, Rgba::new(tone, tone, tone, 1.0)));
    if glass {
        let mut glass = viso_render::FrostedMaterial::new(
            rect(8.0, 8.0, 64.0, 64.0),
            viso_render::Corners::uniform(8.0),
            3.0,
        );
        glass.adaptive_tint = Some(Rgba::new(0.5, 0.5, 0.5, 0.9));
        scene.push(Primitive::Frosted(Box::new(glass)));
    }
    let block = rect(16.0, 16.0, 30.0, 30.0);
    scene.extend([
        layer(block, 1.0),
        Primitive::Ink(viso_render::Ink {
            light: Rgba::new(1.0, 1.0, 1.0, 1.0),
            dark: Rgba::new(0.0, 0.0, 0.0, 1.0),
        }),
        quad(block, Rgba::new(1.0, 0.0, 0.0, 1.0)),
        Primitive::LayerEnd,
    ]);
    scene
}

#[test]
fn ink_turning_with_what_lies_behind_it_redraws_whole() {
    for glass in [false, true] {
        let mut k = Kept::new();
        k.upload(&inked(glass, false));
        let before = k.present();
        let changed = inked(glass, true);
        k.upload(&changed);
        let after = k.present();
        assert!(
            matches!(k.r.last_damage(), Region::Rects(_)),
            "{:?}",
            k.r.last_damage()
        );
        // Where the patch does not reach, the ink turned all the same.
        let at = |px: &[u8]| px[((20 * W + 20) * 4) as usize];
        assert!(at(&before) > 200 && at(&after) < 60, "glass: {glass}");
        same(&after, &fresh(&changed));
    }
}
