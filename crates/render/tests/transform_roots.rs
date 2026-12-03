//! Transform roots: moving a root re-encodes its draws and rewrites no
//! instance.
//!
//! Each case paints a scene once, moves its roots with `set_transforms`, and
//! requires the frame to be pixel-identical to the same scene painted from
//! scratch at the moved positions — while uploading nothing.

use viso_gpu::{CpuRaster, GpuBackend, RawWindowHandle, SurfaceId};
use viso_render::{
    Affine2, Border, LayerClip, Primitive, Quad, Rect, Renderer, Rgba, TransformSlot,
    TransformUpdate,
};

const W: u32 = 64;
const H: u32 = 64;

fn renderer() -> (CpuRaster, SurfaceId, Renderer) {
    let mut gpu = CpuRaster::new();
    let surface = gpu.create_surface(RawWindowHandle::Headless, W, H);
    let format = gpu.surface_format(surface);
    let mut r = Renderer::new(&mut gpu, format);
    r.set_surface_size([W as f32, H as f32], 1.0);
    (gpu, surface, r)
}

fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
    Rect { x, y, w, h }
}

fn quad(r: Rect, color: Rgba) -> Primitive {
    Primitive::Quad(Quad {
        rect: r,
        color,
        radius: 0.0,
        border: Border::NONE,
    })
}

fn clip(r: Rect) -> Primitive {
    Primitive::Layer(LayerClip {
        clip: r,
        opacity: 1.0,
        blur_sigma: 0.0,
        backdrop_sigma: 0.0,
    })
}

fn draw(gpu: &mut CpuRaster, surface: SurfaceId, r: &mut Renderer) -> Vec<u8> {
    r.submit(gpu, surface, [0.0, 0.0, 0.0, 1.0], [W as f32, H as f32]);
    gpu.read_pixels_bgra8(surface)
}

/// A viewport clipped to the top half, scrolled by `dy`: three rows, the last
/// under a clip of its own that scrolls with the content. With `root`, the rows
/// sit in transform root 0.
fn scrolled(dy: f32, root: bool) -> Vec<Primitive> {
    let mut out = vec![quad(
        rect(0.0, 0.0, 64.0, 64.0),
        Rgba::new(0.2, 0.2, 0.2, 1.0),
    )];
    out.push(clip(rect(0.0, 0.0, 64.0, 32.0)));
    if root {
        out.push(Primitive::Transform(TransformSlot(0)));
    }
    out.push(quad(
        rect(0.0, dy, 64.0, 16.0),
        Rgba::new(1.0, 0.0, 0.0, 1.0),
    ));
    out.push(quad(
        rect(4.0, 16.0 + dy, 56.0, 16.0),
        Rgba::new(0.0, 1.0, 0.0, 1.0),
    ));
    out.push(clip(rect(0.0, 36.0 + dy, 32.0, 12.0)));
    out.push(quad(
        rect(0.0, 32.0 + dy, 64.0, 16.0),
        Rgba::new(0.0, 0.0, 1.0, 1.0),
    ));
    out.push(Primitive::LayerEnd);
    if root {
        out.push(Primitive::TransformEnd);
    }
    out.push(Primitive::LayerEnd);
    out
}

#[test]
fn a_moved_root_draws_what_painting_it_there_draws_and_uploads_nothing() {
    let (mut gpu, surface, mut moved) = renderer();
    moved.upload_with_transforms(
        &mut gpu,
        &scrolled(0.0, true),
        &[Affine2::translate(0.0, 0.0)],
    );
    let still = draw(&mut gpu, surface, &mut moved);
    assert_eq!(
        moved.set_transforms(&[Affine2::translate(0.0, -20.0)]),
        TransformUpdate::Moved
    );
    let shifted = draw(&mut gpu, surface, &mut moved);

    let (mut gpu2, surface2, mut fresh) = renderer();
    fresh.upload(&mut gpu2, &scrolled(-20.0, false));
    let expected = draw(&mut gpu2, surface2, &mut fresh);

    assert_ne!(still, shifted, "the scroll is visible");
    assert_eq!(
        shifted, expected,
        "a shift equals painting at the new place"
    );

    // Moving back restores the painted frame.
    assert_eq!(
        moved.set_transforms(&[Affine2::translate(0.0, 0.0)]),
        TransformUpdate::Unchanged
    );
    assert_eq!(draw(&mut gpu, surface, &mut moved), still);
}

#[test]
fn rows_in_one_root_still_batch_and_a_static_neighbour_does_not_join_them() {
    let (mut gpu, _surface, mut r) = renderer();
    let mut stream = vec![Primitive::Transform(TransformSlot(0))];
    for i in 0..8 {
        stream.push(quad(
            rect(0.0, i as f32 * 8.0, 64.0, 8.0),
            Rgba::new(1.0, 1.0, 1.0, 1.0),
        ));
    }
    stream.push(Primitive::TransformEnd);
    stream.push(quad(
        rect(0.0, 0.0, 8.0, 8.0),
        Rgba::new(1.0, 1.0, 1.0, 1.0),
    ));
    r.upload_with_transforms(&mut gpu, &stream, &[Affine2::translate(0.0, 0.0)]);
    assert_eq!(r.frame_stats().draw_calls, 2);
}

/// Two overlapping quads under a fade blurred by `blur` in root 0, and a quad
/// in root 1.
fn faded_in_roots(blur: f32) -> Vec<Primitive> {
    vec![
        quad(rect(0.0, 0.0, 64.0, 64.0), Rgba::new(0.2, 0.2, 0.2, 1.0)),
        Primitive::Transform(TransformSlot(0)),
        Primitive::Layer(LayerClip {
            clip: rect(0.0, 0.0, 32.0, 32.0),
            opacity: 0.5,
            blur_sigma: blur,
            backdrop_sigma: 0.0,
        }),
        quad(rect(4.0, 4.0, 12.0, 12.0), Rgba::new(1.0, 0.0, 0.0, 1.0)),
        quad(rect(8.0, 8.0, 12.0, 12.0), Rgba::new(0.0, 1.0, 0.0, 1.0)),
        Primitive::LayerEnd,
        Primitive::TransformEnd,
        Primitive::Transform(TransformSlot(1)),
        quad(rect(32.0, 32.0, 16.0, 16.0), Rgba::new(0.0, 0.0, 1.0, 1.0)),
        Primitive::TransformEnd,
    ]
}

#[test]
fn a_root_holding_a_translucent_layer_moves_it_while_its_region_holds() {
    let at = |x: f32, y: f32| Affine2::translate(x, y);
    for blur in [0.0, 1.5] {
        let (mut gpu, surface, mut r) = renderer();
        let stream = faded_in_roots(blur);
        r.upload_with_transforms(&mut gpu, &stream, &[at(0.0, 0.0), at(0.0, 0.0)]);
        // Held still, its target is kept from frame to frame.
        for _ in 0..3 {
            draw(&mut gpu, surface, &mut r);
        }
        // The layer's region lies on the surface before and after: its pass
        // and composite move with the root.
        for places in [[at(0.0, 0.0), at(5.0, 0.0)], [at(20.0, 9.0), at(5.0, 0.0)]] {
            assert_eq!(r.set_transforms(&places), TransformUpdate::Moved);
            let moved = draw(&mut gpu, surface, &mut r);
            let (mut gpu2, surface2, mut fresh) = renderer();
            fresh.upload_with_transforms(&mut gpu2, &stream, &places);
            assert!(
                moved == draw(&mut gpu2, surface2, &mut fresh),
                "blur {blur}, {places:?}: what painting it there draws"
            );
        }
        // Half off the surface, it shows less of the region it draws: an
        // unblurred one still moves, a blurred one's spread would read past
        // the edge that cut it.
        let half = [at(-10.0, 0.0), at(5.0, 0.0)];
        if blur == 0.0 {
            assert_eq!(r.set_transforms(&half), TransformUpdate::Moved);
            let moved = draw(&mut gpu, surface, &mut r);
            let (mut gpu2, surface2, mut fresh) = renderer();
            fresh.upload_with_transforms(&mut gpu2, &stream, &half);
            assert!(moved == draw(&mut gpu2, surface2, &mut fresh), "half off");
        } else {
            assert_eq!(r.set_transforms(&half), TransformUpdate::NeedsUpload);
        }
        // Painted half off, it moves back on only by drawing again.
        let (mut gpu, surface, mut r) = renderer();
        r.upload_with_transforms(&mut gpu, &stream, &half);
        draw(&mut gpu, surface, &mut r);
        assert_eq!(
            r.set_transforms(&[at(-4.0, 0.0), at(5.0, 0.0)]),
            TransformUpdate::NeedsUpload
        );
    }
}

#[test]
fn a_plain_upload_never_moves() {
    let (mut gpu, surface, mut r) = renderer();
    r.upload(&mut gpu, &scrolled(0.0, true));
    let before = draw(&mut gpu, surface, &mut r);
    assert_eq!(
        r.set_transforms(&[Affine2::translate(0.0, -20.0)]),
        TransformUpdate::Unchanged
    );
    assert_eq!(draw(&mut gpu, surface, &mut r), before);
}

/// Whether pixel `(x, y)` of a BGRA frame is mostly red.
fn red(frame: &[u8], x: u32, y: u32) -> bool {
    let at = ((y * W + x) * 4) as usize;
    frame[at + 2] > 200 && frame[at + 1] < 60 && frame[at] < 60
}

/// A quarter turn clockwise about `(32, 32)`.
fn quarter_turn() -> Affine2 {
    Affine2::translate(-32.0, -32.0)
        .then(&Affine2::from_rotation(std::f32::consts::FRAC_PI_2))
        .then(&Affine2::translate(32.0, 32.0))
}

#[test]
fn a_turned_root_draws_its_content_turned_and_uploads_nothing() {
    let (mut gpu, surface, mut r) = renderer();
    // A tall bar, 20 wide and 40 high, centered on (32, 32).
    let stream = vec![
        Primitive::Transform(TransformSlot(0)),
        quad(rect(22.0, 12.0, 20.0, 40.0), Rgba::new(1.0, 0.0, 0.0, 1.0)),
        Primitive::TransformEnd,
    ];
    r.upload_with_transforms(&mut gpu, &stream, &[Affine2::IDENTITY]);
    let upright = draw(&mut gpu, surface, &mut r);
    assert!(red(&upright, 32, 14) && !red(&upright, 14, 32));
    assert_eq!(r.set_transforms(&[quarter_turn()]), TransformUpdate::Moved);
    let turned = draw(&mut gpu, surface, &mut r);
    assert!(red(&turned, 14, 32), "the bar lies across");
    assert!(red(&turned, 50, 32));
    assert!(!red(&turned, 32, 14), "and no longer stands");
    assert!(!red(&turned, 32, 50));
}

#[test]
fn a_clip_inside_a_turned_root_turns_with_it() {
    let (mut gpu, surface, mut r) = renderer();
    // The bar clipped to its top half, then the whole root turned: the half
    // that stays lies on the right.
    let stream = vec![
        Primitive::Transform(TransformSlot(0)),
        clip(rect(0.0, 0.0, 64.0, 32.0)),
        quad(rect(22.0, 12.0, 20.0, 40.0), Rgba::new(1.0, 0.0, 0.0, 1.0)),
        Primitive::LayerEnd,
        Primitive::TransformEnd,
    ];
    r.upload_with_transforms(&mut gpu, &stream, &[quarter_turn()]);
    let frame = draw(&mut gpu, surface, &mut r);
    assert!(red(&frame, 48, 32), "the kept half turned onto the right");
    assert!(!red(&frame, 16, 32), "the clipped half stays away");

    // A scissored clip in a root that turns later cannot follow it.
    let (mut gpu, _surface, mut r) = renderer();
    r.upload_with_transforms(&mut gpu, &stream, &[Affine2::IDENTITY]);
    assert_eq!(
        r.set_transforms(&[quarter_turn()]),
        TransformUpdate::NeedsUpload
    );
}

/// A red line from `(8, 16)` to `(24, 16)` built as its centerline, each
/// vertex extruded half its 4-point width, in transform root 0.
fn extruded_line() -> Vec<Primitive> {
    let red = [1.0, 0.0, 0.0, 1.0];
    let v = |x: f32, side: f32| viso_render::MeshVertex {
        extrude: [0.0, 2.0 * side],
        ..viso_render::MeshVertex::new([x, 16.0], red, 1.0)
    };
    vec![
        Primitive::Transform(TransformSlot(0)),
        Primitive::Mesh(viso_render::Mesh::new(
            vec![v(8.0, -1.0), v(24.0, -1.0), v(24.0, 1.0), v(8.0, 1.0)],
            vec![0, 1, 2, 0, 2, 3],
        )),
        Primitive::TransformEnd,
    ]
}

/// The red pixels of `frame` in column `x` and in row `y`.
fn red_runs(frame: &[u8], x: usize, y: usize) -> (usize, usize) {
    let red = |i: usize| frame[i * 4 + 2] > 128 && frame[i * 4 + 1] < 64;
    let column = (0..H as usize).filter(|&r| red(r * W as usize + x)).count();
    let row = (0..W as usize).filter(|&c| red(y * W as usize + c)).count();
    (column, row)
}

#[test]
fn an_extruded_line_keeps_its_width_as_its_root_zooms_and_turns() {
    let (mut gpu, surface, mut r) = renderer();
    r.upload_with_transforms(&mut gpu, &extruded_line(), &[Affine2::IDENTITY]);
    let flat = draw(&mut gpu, surface, &mut r);
    assert_eq!(red_runs(&flat, 16, 16), (4, 16), "4 points wide, 16 long");
    // A flat line moved: its extent has no height, its extrusion does.
    assert_eq!(
        r.set_transforms(&[Affine2::translate(0.0, 10.0)]),
        TransformUpdate::Moved
    );
    let frame = draw(&mut gpu, surface, &mut r);
    assert_eq!(red_runs(&frame, 16, 26), (4, 16), "moved");

    // Twice the size about the line's start: twice as long, as wide.
    let zoomed = Affine2::translate(-8.0, -16.0)
        .then(&Affine2::scale(2.0, 2.0))
        .then(&Affine2::translate(8.0, 32.0));
    assert_eq!(r.set_transforms(&[zoomed]), TransformUpdate::Moved);
    let frame = draw(&mut gpu, surface, &mut r);
    assert_eq!(red_runs(&frame, 24, 32), (4, 32));

    // A quarter turn as well: the line runs down the view, still 4 wide.
    let turned = Affine2::translate(-8.0, -16.0)
        .then(&Affine2::scale(2.0, 2.0))
        .then(&Affine2::from_rotation(std::f32::consts::FRAC_PI_2))
        .then(&Affine2::translate(32.0, 8.0));
    assert_eq!(r.set_transforms(&[turned]), TransformUpdate::Moved);
    let frame = draw(&mut gpu, surface, &mut r);
    assert_eq!(red_runs(&frame, 32, 24), (32, 4));
}

/// A card with rounded corners in transform root 0 at `(8, 8 + dy)`, and a
/// rounded viewport around it whose corners stay put.
fn rounded(dy: f32, root: bool) -> Vec<Primitive> {
    let mut out = vec![
        clip(rect(0.0, 0.0, 64.0, 64.0)),
        Primitive::ClipCorners(viso_render::Corners::uniform(12.0)),
    ];
    if root {
        out.push(Primitive::Transform(TransformSlot(0)));
    }
    out.push(quad(
        rect(0.0, dy, 64.0, 64.0),
        Rgba::new(0.0, 0.0, 1.0, 1.0),
    ));
    out.push(clip(rect(8.0, 8.0 + dy, 48.0, 32.0)));
    out.push(Primitive::ClipCorners(viso_render::Corners::uniform(8.0)));
    out.push(quad(
        rect(0.0, dy, 64.0, 64.0),
        Rgba::new(1.0, 0.0, 0.0, 1.0),
    ));
    out.push(Primitive::LayerEnd);
    if root {
        out.push(Primitive::TransformEnd);
    }
    out.push(Primitive::LayerEnd);
    out
}

#[test]
fn rounded_clips_move_with_their_root_and_upload_nothing() {
    let (mut gpu, surface, mut moved) = renderer();
    moved.upload_with_transforms(&mut gpu, &rounded(0.0, true), &[Affine2::IDENTITY]);
    let still = draw(&mut gpu, surface, &mut moved);
    assert_eq!(moved.frame_stats().offscreen_passes, 0, "drawn in the pass");
    assert!(red(&still, 32, 24), "the card's inside is drawn");
    assert!(!red(&still, 9, 9), "and its corner is cut");
    let px = |f: &[u8], x: u32, y: u32| f[((y * W + x) * 4) as usize];
    assert!(px(&still, 1, 1) < 30, "the viewport's corner is cut");
    assert!(px(&still, 1, 32) > 200, "and its edge is not");

    assert_eq!(
        moved.set_transforms(&[Affine2::translate(0.0, 12.0)]),
        TransformUpdate::Moved
    );
    let shifted = draw(&mut gpu, surface, &mut moved);
    let (mut gpu2, surface2, mut fresh) = renderer();
    fresh.upload(&mut gpu2, &rounded(12.0, false));
    assert_eq!(shifted, draw(&mut gpu2, surface2, &mut fresh));
    assert!(!red(&shifted, 9, 21), "the card's corner moved with it");
}

#[test]
fn a_rounded_clip_in_the_pass_draws_what_its_offscreen_layer_draws() {
    let (mut gpu, surface, mut r) = renderer();
    r.upload(&mut gpu, &rounded(0.0, false));
    let in_pass = draw(&mut gpu, surface, &mut r);
    // All but invisibly translucent: each rounded clip takes a layer of its own.
    let mut layered = rounded(0.0, false);
    for prim in &mut layered {
        if let Primitive::Layer(layer) = prim {
            layer.opacity = 0.9999;
        }
    }
    r.upload(&mut gpu, &layered);
    let offscreen = draw(&mut gpu, surface, &mut r);
    assert_eq!(r.frame_stats().offscreen_passes, 2);
    let worst = in_pass
        .iter()
        .zip(&offscreen)
        .map(|(a, b)| a.abs_diff(*b))
        .max();
    assert!(worst <= Some(2), "off by {worst:?}");
}

/// A red card `card` with corners `radius` over blue, in transform root 0
/// when `root`, inside a rounded viewport that stays put.
fn card(card: Rect, radius: f32, root: bool) -> Vec<Primitive> {
    let all = rect(-64.0, -64.0, 192.0, 192.0);
    let mut out = vec![
        clip(rect(0.0, 0.0, 64.0, 64.0)),
        Primitive::ClipCorners(viso_render::Corners::uniform(12.0)),
    ];
    if root {
        out.push(Primitive::Transform(TransformSlot(0)));
    }
    out.push(quad(all, Rgba::new(0.0, 0.0, 1.0, 1.0)));
    out.push(clip(card));
    out.push(Primitive::ClipCorners(viso_render::Corners::uniform(
        radius,
    )));
    out.push(quad(all, Rgba::new(1.0, 0.0, 0.0, 1.0)));
    out.push(Primitive::LayerEnd);
    if root {
        out.push(Primitive::TransformEnd);
    }
    out.push(Primitive::LayerEnd);
    out
}

#[test]
fn clips_in_an_evenly_scaled_root_zoom_with_it_in_the_pass() {
    // A half and a double about the middle.
    for s in [0.5, 2.0] {
        let zoom = Affine2::translate(-32.0, -32.0)
            .then(&Affine2::scale(s, s))
            .then(&Affine2::translate(32.0, 32.0));
        let painted = rect(16.0, 24.0, 32.0, 16.0);
        let (mut gpu, surface, mut fresh) = renderer();
        fresh.upload(
            &mut gpu,
            &card(painted.transform_bounds(&zoom), 6.0 * s, false),
        );
        let expected = draw(&mut gpu, surface, &mut fresh);

        // Zoomed after it was painted: nothing uploads.
        let (mut gpu, surface, mut moved) = renderer();
        moved.upload_with_transforms(&mut gpu, &card(painted, 6.0, true), &[Affine2::IDENTITY]);
        draw(&mut gpu, surface, &mut moved);
        assert_eq!(moved.set_transforms(&[zoom]), TransformUpdate::Moved);
        let frame = draw(&mut gpu, surface, &mut moved);
        assert_eq!(frame, expected, "zoomed {s}× after painting");

        // Painted zoomed: still in the pass, no layer of its own.
        let (mut gpu, surface, mut baked) = renderer();
        baked.upload_with_transforms(&mut gpu, &card(painted, 6.0, true), &[zoom]);
        let frame = draw(&mut gpu, surface, &mut baked);
        assert_eq!(baked.frame_stats().offscreen_passes, 0, "drawn in the pass");
        assert_eq!(frame, expected, "painted {s}× zoomed");
    }
    let zoom = Affine2::translate(-32.0, -32.0)
        .then(&Affine2::scale(2.0, 2.0))
        .then(&Affine2::translate(32.0, 32.0));
    let (mut gpu, surface, mut r) = renderer();
    r.upload_with_transforms(
        &mut gpu,
        &card(rect(16.0, 24.0, 32.0, 16.0), 6.0, true),
        &[zoom],
    );
    let frame = draw(&mut gpu, surface, &mut r);
    // Twice the size, the card runs from 0 to 64 across and 16 to 48 down.
    assert!(red(&frame, 32, 32), "its inside is drawn");
    assert!(!red(&frame, 32, 12), "above it stays blue");
    assert!(!red(&frame, 2, 18), "its corner is cut, twice as round");
}

#[test]
fn a_layer_of_its_own_in_a_turned_root_fills_and_keeps_to_the_clip_around_it() {
    let (mut gpu, surface, mut r) = renderer();
    // A static clip over the middle; inside it a root turned an eighth
    // about the middle, holding an all but opaque layer over two red
    // quads that overlap, so the layer is a pass of its own.
    let eighth = Affine2::translate(-32.0, -32.0)
        .then(&Affine2::from_rotation(std::f32::consts::FRAC_PI_4))
        .then(&Affine2::translate(32.0, 32.0));
    let ink = Rgba::new(1.0, 0.0, 0.0, 1.0);
    let stream = vec![
        clip(rect(16.0, 16.0, 32.0, 32.0)),
        Primitive::Transform(TransformSlot(0)),
        Primitive::Layer(LayerClip {
            clip: rect(0.0, 0.0, 64.0, 64.0),
            opacity: 0.9999,
            blur_sigma: 0.0,
            backdrop_sigma: 0.0,
        }),
        quad(rect(0.0, 0.0, 64.0, 40.0), ink),
        quad(rect(0.0, 24.0, 64.0, 40.0), ink),
        Primitive::LayerEnd,
        Primitive::TransformEnd,
        Primitive::LayerEnd,
    ];
    r.upload_with_transforms(&mut gpu, &stream, &[eighth]);
    let frame = draw(&mut gpu, surface, &mut r);
    assert_eq!(r.frame_stats().offscreen_passes, 1, "the layer is a pass");
    // The turned layer covers the whole clip, its corners too.
    for (x, y) in [(17, 17), (46, 17), (17, 46), (46, 46), (32, 32)] {
        assert!(red(&frame, x, y), "filled at ({x}, {y})");
    }
    // And draws nothing past it.
    for (x, y) in [(8, 32), (56, 32), (32, 8), (32, 56)] {
        assert!(!red(&frame, x, y), "kept out of ({x}, {y})");
    }
}

#[test]
fn a_translucent_layer_holds_a_root_zoomed_inside_its_turned_root() {
    use viso_render::{Mesh, MeshVertex};
    // A 10-point red square in a root that zooms it twice over, inside a
    // half-opaque layer, inside a root zoomed 1.8 times and shifted: the
    // layer holds all of the square, as large as it draws without the
    // layer.
    let square = |alpha: f32| {
        let c = [1.0, 0.0, 0.0, alpha];
        let v = |x: f32, y: f32| MeshVertex::new([x, y], c, 1.0);
        Primitive::Mesh(Mesh::new(
            vec![v(0.0, 0.0), v(10.0, 0.0), v(10.0, 10.0), v(0.0, 10.0)],
            vec![0, 1, 2, 0, 2, 3],
        ))
    };
    let outer = Affine2 {
        a: 1.8,
        b: 0.0,
        c: 0.0,
        d: 1.8,
        e: 10.0,
        f: 6.0,
    };
    let inner = Affine2 {
        a: 2.0,
        b: 0.0,
        c: 0.0,
        d: 2.0,
        e: 0.0,
        f: 0.0,
    }
    .then(&outer);
    let frame = |layered: bool| {
        let (mut gpu, surface, mut r) = renderer();
        let mut s = vec![Primitive::Transform(TransformSlot(0))];
        if layered {
            s.push(Primitive::Layer(LayerClip {
                clip: rect(0.0, 0.0, 20.0, 20.0),
                opacity: 0.5,
                blur_sigma: 0.0,
                backdrop_sigma: 0.0,
            }));
        }
        s.push(Primitive::Transform(TransformSlot(1)));
        s.push(square(if layered { 1.0 } else { 0.5 }));
        s.push(Primitive::TransformEnd);
        if layered {
            s.push(Primitive::LayerEnd);
        }
        s.push(Primitive::TransformEnd);
        r.upload_with_transforms(&mut gpu, &s, &[outer, inner]);
        draw(&mut gpu, surface, &mut r)
    };
    let (plain, layered) = (frame(false), frame(true));
    let reds = |f: &[u8]| (0..W * H).filter(|i| f[(i * 4 + 2) as usize] > 50).count();
    // 36 points across, from 10 to 46 and from 6 to 42.
    assert!(reds(&plain) >= 34 * 34, "{}", reds(&plain));
    assert_eq!(reds(&layered), reds(&plain));
    for (x, y) in [(12, 8), (44, 8), (12, 40), (44, 40)] {
        let i = ((y * W + x) * 4 + 2) as usize;
        assert!(
            (i32::from(layered[i]) - i32::from(plain[i])).abs() <= 2,
            "({x}, {y})"
        );
    }
}

#[test]
fn a_translucent_layer_draws_quads_of_a_root_shifted_inside_it() {
    use viso_render::{MeshPlace, QuadBatch};
    // A batch of one disc, placed small and far off, in a root that zooms
    // it twice over and shifts it back on screen, inside a half-opaque
    // layer: the layer draws it where it draws without the layer.
    let inner = Affine2 {
        a: 2.0,
        b: 0.0,
        c: 0.0,
        d: 2.0,
        e: 352.0,
        f: 392.0,
    };
    let place = MeshPlace {
        scale: [0.125, 0.125],
        offset: [-352.0, -392.0],
    };
    let frame = |layered: bool| {
        let disc = Quad {
            rect: rect(1448.0, 1608.0, 80.0, 80.0),
            color: Rgba::new(1.0, 0.0, 0.0, if layered { 1.0 } else { 0.5 }),
            radius: 40.0,
            border: Border::NONE,
        };
        let (mut gpu, surface, mut r) = renderer();
        let mut s = vec![Primitive::Transform(TransformSlot(0))];
        if layered {
            s.push(Primitive::Layer(LayerClip {
                clip: rect(0.0, 0.0, 64.0, 64.0),
                opacity: 0.5,
                blur_sigma: 0.0,
                backdrop_sigma: 0.0,
            }));
        }
        s.push(Primitive::Transform(TransformSlot(1)));
        s.push(Primitive::Quads(QuadBatch::new(vec![disc]).placed(place)));
        s.push(Primitive::TransformEnd);
        if layered {
            s.push(Primitive::LayerEnd);
        }
        s.push(Primitive::TransformEnd);
        r.upload_with_transforms(&mut gpu, &s, &[Affine2::IDENTITY, inner]);
        draw(&mut gpu, surface, &mut r)
    };
    let (plain, layered) = (frame(false), frame(true));
    let reds = |f: &[u8]| (0..W * H).filter(|i| f[(i * 4 + 2) as usize] > 50).count();
    assert!(reds(&plain) > 300, "{}", reds(&plain));
    assert_eq!(reds(&layered), reds(&plain));
}
