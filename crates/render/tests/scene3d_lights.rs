//! Point and spot lights in the 3D scene lane: a point light brightens the
//! ground near it and nothing past its range, a spot lights inside its cone
//! only, a fill lights with the brightest of more lights than it holds, and
//! each tile of the screen with the lights that reach it; a casting spot
//! shadows the ground behind what stands in its light, a casting point
//! light behind what stands around it, and a view that sees nothing move
//! is kept and not drawn again; a blob shadow darkens the ground under
//! it, softly.

use viso_gpu::{CpuRaster, GpuBackend, RawWindowHandle, SurfaceId};
use viso_math::{LinearStraight, Quat, Vec3, vec3};
use viso_render::scene3d::{
    Camera, Light, MAX_LIGHTS, SceneFrame, Shadows, Shape, StaticLights, instance,
};
use viso_render::{Primitive, Rect, Renderer, SceneDraw, SceneSlot};

const W: u32 = 96;
const H: u32 = 96;
const SLOT: SceneSlot = SceneSlot(0);

struct Kit {
    gpu: CpuRaster,
    surface: SurfaceId,
    r: Renderer,
    /// Each draw's revision, so the 2D stream draws its scene anew.
    revision: u64,
}

impl Kit {
    fn new() -> Kit {
        let mut gpu = CpuRaster::new();
        let surface = gpu.create_surface(RawWindowHandle::Headless, W, H);
        let format = gpu.surface_format(surface);
        let mut r = Renderer::new(&mut gpu, format);
        r.set_surface_size([W as f32, H as f32], 1.0);
        Kit {
            gpu,
            surface,
            r,
            revision: 0,
        }
    }

    fn draw(&mut self, lights: &[Light]) -> Vec<u8> {
        self.draw_over(lights, &[], Shadows::NONE)
    }

    /// The ground under `lights` with grey cubes at `cubes` (centre, half
    /// extent), casting as `shadows` say.
    fn draw_over(&mut self, lights: &[Light], cubes: &[(Vec3, f32)], shadows: Shadows) -> Vec<u8> {
        let mut frame = SceneFrame::new();
        // Straight down onto a grey ground, by night.
        frame.camera = Camera {
            eye: vec3(0.0, 10.0, 0.01),
            target: Vec3::ZERO,
            ..Camera::default()
        };
        frame.background = LinearStraight::new(0.0, 0.0, 0.0, 1.0);
        frame.lighting.intensity = 0.0;
        frame.lighting.ambient = 0.0;
        frame.lighting.reflections = 0.0;
        frame.lighting.shadows = shadows;
        for &(at, half) in cubes {
            frame.push(
                Shape::Cube,
                instance(
                    at,
                    Quat::IDENTITY,
                    vec3(half, half, half),
                    LinearStraight::new(0.5, 0.5, 0.5, 1.0),
                ),
            );
        }
        frame.lighting.occlusion = viso_render::scene3d::AmbientOcclusion::NONE;
        frame.push(
            Shape::Plane,
            instance(
                Vec3::ZERO,
                Quat::IDENTITY,
                vec3(20.0, 1.0, 20.0),
                LinearStraight::new(0.8, 0.8, 0.8, 1.0),
            ),
        );
        for &l in lights {
            frame.push_light(l);
        }
        self.draw_frame(frame)
    }

    /// `frame` drawn anew.
    fn draw_frame(&mut self, mut frame: SceneFrame) -> Vec<u8> {
        self.r.swap_scene(SLOT, &mut frame);
        self.revision += 1;
        let rect = Rect {
            x: 0.0,
            y: 0.0,
            w: W as f32,
            h: H as f32,
        };
        self.r.upload(
            &mut self.gpu,
            &[Primitive::Scene(SceneDraw {
                rect,
                slot: SLOT,
                revision: self.revision,
                mask: None,
            })],
        );
        self.r.submit(
            &mut self.gpu,
            self.surface,
            [0.0, 0.0, 0.0, 1.0],
            [W as f32, H as f32],
        );
        self.gpu.read_pixels_bgra8(self.surface)
    }
}

/// The red at `(x, y)`.
fn red(px: &[u8], x: u32, y: u32) -> u8 {
    px[((y * W + x) * 4 + 2) as usize]
}

/// Where world `(x, z)` on the ground shows, seen from above.
fn pixel(x: f32, z: f32) -> (u32, u32) {
    // 50° field of view from 10 m up: the view spans 2·10·tan 25° ≈ 9.33 m.
    let span = 2.0 * 10.0 * (25f32).to_radians().tan();
    let u = (x / span + 0.5) * W as f32;
    let v = (z / span + 0.5) * H as f32;
    (u as u32, v as u32)
}

#[test]
fn a_point_light_lights_the_ground_near_it_and_nothing_past_its_range() {
    let mut k = Kit::new();
    let dark = k.draw(&[]);
    let (cx, cy) = pixel(0.0, 0.0);
    assert!(red(&dark, cx, cy) < 3, "unlit by night");
    let light = Light::point(vec3(0.0, 1.0, 0.0), [1.0, 1.0, 1.0], 1.0, 3.0);
    let lit = k.draw(&[light]);
    let under = red(&lit, cx, cy);
    let (nx, ny) = pixel(1.5, 0.0);
    let near = red(&lit, nx, ny);
    let (fx, fy) = pixel(3.5, 0.0);
    assert!(under > 100, "under it: {under}");
    assert!(near > 10 && near < under, "falling off: {near} < {under}");
    assert!(
        red(&lit, fx, fy) < 3,
        "past its range: {}",
        red(&lit, fx, fy)
    );
    assert_eq!(k.r.take_scene_stats().lights, 1);
}

#[test]
fn a_spot_lights_inside_its_cone_only() {
    let mut k = Kit::new();
    let spot = Light::point(vec3(0.0, 4.0, 0.0), [1.0, 1.0, 1.0], 16.0, 10.0).spot(
        vec3(0.0, -1.0, 0.0),
        0.2,
        0.3,
    );
    let px = k.draw(&[spot]);
    let (cx, cy) = pixel(0.0, 0.0);
    // tan 0.3 · 4 m ≈ 1.24 m: past it, outside the cone.
    let (ox, oy) = pixel(2.0, 0.0);
    assert!(red(&px, cx, cy) > 100, "in the cone: {}", red(&px, cx, cy));
    assert!(red(&px, ox, oy) < 3, "outside: {}", red(&px, ox, oy));
}

#[test]
fn a_fill_lights_with_the_brightest_lights_it_holds() {
    let mut k = Kit::new();
    // Dim lights in a grid over the view, a bright one in a corner pushed
    // last.
    let mut lights: Vec<Light> = (0..MAX_LIGHTS + 4)
        .map(|i| {
            let (x, z) = ((i % 33) as f32 * 0.18 - 3.0, (i / 33) as f32 * 0.18 - 3.0);
            Light::point(vec3(x, 0.3, z), [1.0, 1.0, 1.0], 0.01, 0.5)
        })
        .collect();
    let bright = Light::point(vec3(3.0, 1.0, 3.0), [1.0, 1.0, 1.0], 2.0, 3.0);
    lights.push(bright);
    let px = k.draw(&lights);
    assert_eq!(k.r.take_scene_stats().lights, MAX_LIGHTS as u32);
    let (bx, by) = pixel(3.0, 3.0);
    assert!(
        red(&px, bx, by) > 100,
        "the bright one is kept: {}",
        red(&px, bx, by)
    );
    // A light whose reach the camera cannot see lights nothing and takes no place.
    let behind = Light::point(vec3(0.0, 30.0, 0.0), [1.0, 1.0, 1.0], 100.0, 5.0);
    k.draw(&[behind]);
    assert_eq!(k.r.take_scene_stats().lights, 0);
}

#[test]
fn static_lights_light_as_the_same_lights_pushed_do() {
    // More than a fill holds, of brightnesses that differ, the bright one
    // among them.
    let mut lights: Vec<Light> = (0..MAX_LIGHTS + 200)
        .map(|i| {
            let (x, z) = ((i % 35) as f32 * 0.17 - 3.0, (i / 35) as f32 * 0.17 - 3.0);
            let warm = [1.0, 0.4 + (i % 7) as f32 * 0.1, 0.2];
            Light::point(vec3(x, 0.3, z), warm, 0.01 + (i % 13) as f32 * 0.003, 0.5)
        })
        .collect();
    lights.push(Light::point(vec3(3.0, 1.0, 3.0), [1.0, 1.0, 1.0], 2.0, 3.0));
    let mut k = Kit::new();
    let pushed = k.draw(&lights);
    let n = k.r.take_scene_stats().lights;
    let mut frame = SceneFrame::new();
    frame.camera = Camera {
        eye: vec3(0.0, 10.0, 0.01),
        target: Vec3::ZERO,
        ..Camera::default()
    };
    frame.background = LinearStraight::new(0.0, 0.0, 0.0, 1.0);
    frame.lighting.intensity = 0.0;
    frame.lighting.ambient = 0.0;
    frame.lighting.reflections = 0.0;
    frame.lighting.shadows = Shadows::NONE;
    frame.lighting.occlusion = viso_render::scene3d::AmbientOcclusion::NONE;
    frame.push(
        Shape::Plane,
        instance(
            Vec3::ZERO,
            Quat::IDENTITY,
            vec3(20.0, 1.0, 20.0),
            LinearStraight::new(0.8, 0.8, 0.8, 1.0),
        ),
    );
    frame.push_static_lights(&std::sync::Arc::new(StaticLights::new(lights)));
    let held = k.draw_frame(frame);
    assert_eq!(k.r.take_scene_stats().lights, n);
    // Alike but for the order a cluster sums its lights in.
    let off = pushed
        .iter()
        .zip(&held)
        .filter(|(a, b)| a.abs_diff(**b) > 1)
        .count();
    assert_eq!(off, 0);
}

#[test]
fn each_tile_of_the_screen_lights_with_its_own_lights() {
    let mut k = Kit::new();
    // Far more lights than one pixel is lit by, each over its own spot.
    let at = |i: usize| vec3((i % 8) as f32 * 1.1 - 3.85, 0.3, (i / 8) as f32 * 1.4 - 3.5);
    let lights: Vec<Light> = (0..48)
        .map(|i| Light::point(at(i), [1.0, 1.0, 1.0], 0.3, 0.5))
        .collect();
    let px = k.draw(&lights);
    assert_eq!(k.r.take_scene_stats().lights, 48);
    for i in 0..48 {
        let p = at(i);
        let (x, y) = pixel(p.x, p.z);
        assert!(
            red(&px, x, y) > 60,
            "light {i} lights its spot: {}",
            red(&px, x, y)
        );
    }
    // Between them, dark.
    let (x, y) = pixel(-3.3, -2.8);
    assert!(red(&px, x, y) < 3, "between: {}", red(&px, x, y));
}

#[test]
fn a_casting_spot_shadows_the_ground_behind_a_cube() {
    let mut k = Kit::new();
    // A spot 4 m up, straight down, over a cube 2 m up and 1 m aside: the
    // cube's shadow falls 2 m aside, twice its size.
    let spot = Light::point(vec3(0.0, 4.0, 0.0), [1.0, 1.0, 1.0], 16.0, 10.0).spot(
        vec3(0.0, -1.0, 0.0),
        0.5,
        0.6,
    );
    let cube = [(vec3(1.0, 2.0, 0.0), 0.3)];
    let (sx, sy) = pixel(2.0, 0.0);
    let (ox, oy) = pixel(-2.0, 0.0);
    let open = k.draw_over(&[spot], &cube, Shadows::default());
    let lit = u32::from(red(&open, ox, oy));
    assert!(lit > 40, "the other side is lit: {lit}");
    assert!(
        u32::from(red(&open, sx, sy)) * 2 > lit,
        "a spot that casts nothing: {} against {lit}",
        red(&open, sx, sy)
    );
    let cast = k.draw_over(&[spot.casting()], &cube, Shadows::default());
    assert!(
        u32::from(red(&cast, sx, sy)) * 4 < u32::from(red(&cast, ox, oy)),
        "in the cube's shadow: {} against {}",
        red(&cast, sx, sy),
        red(&cast, ox, oy)
    );
    assert!(k.r.take_scene_stats().shadow_draws > 0);
    // Without shadows, none.
    let none = k.draw_over(&[spot.casting()], &cube, Shadows::NONE);
    assert!(u32::from(red(&none, sx, sy)) * 2 > u32::from(red(&none, ox, oy)));
}

#[test]
fn a_casting_point_light_shadows_every_way_round() {
    let mut k = Kit::new();
    // A light 1.5 m up between four cubes 1.5 m away on each side: each
    // cube's shadow falls on the ground beyond it, through the cube face
    // that looks that way, and the ground between the cubes stays lit.
    let light = Light::point(vec3(0.0, 1.5, 0.0), [1.0, 1.0, 1.0], 24.0, 8.0).casting();
    let cubes = [
        (vec3(1.5, 0.5, 0.0), 0.3),
        (vec3(-1.5, 0.5, 0.0), 0.3),
        (vec3(0.0, 0.5, 1.5), 0.3),
        (vec3(0.0, 0.5, -1.5), 0.3),
    ];
    let px = k.draw_over(&[light], &cubes, Shadows::default());
    let stats = k.r.take_scene_stats();
    assert!(stats.shadow_draws >= 4, "{stats:?}");
    for (dx, dz) in [(1.0, 0.0), (-1.0, 0.0), (0.0, 1.0), (0.0, -1.0)] {
        let (sx, sy) = pixel(dx * 3.0, dz * 3.0);
        // The same distance a little round, past the shadow's edge.
        let (ox, oy) = pixel(dx * 2.6 - dz * 1.5, dz * 2.6 + dx * 1.5);
        let (shade, open) = (u32::from(red(&px, sx, sy)), u32::from(red(&px, ox, oy)));
        assert!(open > 20, "lit beside the shadow toward {dx}, {dz}: {open}");
        assert!(
            shade * 3 < open,
            "shadow toward {dx}, {dz}: {shade} against {open}"
        );
    }
}

#[test]
fn a_view_that_sees_nothing_move_is_kept_and_one_that_does_is_drawn_again() {
    let mut k = Kit::new();
    let light = Light::point(vec3(0.0, 1.5, 0.0), [1.0, 1.0, 1.0], 24.0, 8.0).casting();
    let mut cubes = vec![(vec3(1.5, 0.5, 0.0), 0.3), (vec3(-1.5, 0.5, 0.0), 0.3)];
    let first = k.draw_over(&[light], &cubes, Shadows::default());
    let drawn = k.r.take_scene_stats();
    assert!(
        drawn.shadow_passes == 1 && drawn.shadow_draws > 0,
        "{drawn:?}"
    );
    assert_eq!((drawn.shadow_views, drawn.shadow_views_kept), (6, 0));
    // The same again: every view is kept, so no pass at all, and the same
    // picture.
    let again = k.draw_over(&[light], &cubes, Shadows::default());
    let kept = k.r.take_scene_stats();
    assert_eq!(kept.shadow_passes, 0, "{kept:?}");
    assert_eq!((kept.shadow_views, kept.shadow_views_kept), (6, 6));
    assert_eq!(first, again);
    // One cube moved: only the views that see it are drawn, over the kept
    // ones, and the picture is as if every view were drawn anew.
    cubes[0].0.z = 0.4;
    let moved = k.draw_over(&[light], &cubes, Shadows::default());
    let redrawn = k.r.take_scene_stats();
    assert_eq!(redrawn.shadow_passes, 1, "{redrawn:?}");
    assert!(
        redrawn.shadow_views_kept > 0 && redrawn.shadow_views_kept < 6,
        "{redrawn:?}"
    );
    let mut fresh = Kit::new();
    let whole = fresh.draw_over(&[light], &cubes, Shadows::default());
    assert_eq!(moved, whole);
}

#[test]
fn a_casting_point_light_over_open_ground_lights_it_as_one_that_casts_nothing() {
    // Its cube faces meet along the ground's diagonals and under it: no
    // seam, and no ground shadowing itself.
    let mut k = Kit::new();
    let light = Light::point(vec3(0.3, 1.2, -0.2), [1.0, 1.0, 1.0], 24.0, 8.0);
    let open = k.draw_over(&[light], &[], Shadows::default());
    let cast = k.draw_over(&[light.casting()], &[], Shadows::default());
    let mut worst = (0, 0, 0);
    for y in 0..H {
        for x in 0..W {
            let d = red(&open, x, y).abs_diff(red(&cast, x, y));
            if d > worst.0 {
                worst = (d, x, y);
            }
        }
    }
    assert!(worst.0 <= 2, "the casting light differs by {worst:?}");
}

#[test]
fn a_rectangle_lights_the_side_it_faces_and_far_off_as_a_point_light_does() {
    let mut k = Kit::new();
    let at = vec3(0.0, 3.0, 0.0);
    let down = Light::point(at, [1.0; 3], 9.0, 10.0).rect(vec3(0.4, 0.0, 0.0), vec3(0.0, 0.0, 0.4));
    let up = Light::point(at, [1.0; 3], 9.0, 10.0).rect(vec3(0.0, 0.0, 0.4), vec3(0.4, 0.0, 0.0));
    let (cx, cy) = pixel(0.0, 0.0);
    let (ex, ey) = pixel(2.5, 0.0);
    let facing = k.draw(&[down]);
    let (under, aside) = (red(&facing, cx, cy), red(&facing, ex, ey));
    assert!(
        under > 60 && aside > 10 && aside < under,
        "{under} under, {aside} aside"
    );
    // Turned away from the ground, it lights none of it.
    let away = k.draw(&[up]);
    assert!(red(&away, cx, cy) < 3 && red(&away, ex, ey) < 3);
    // A small panel lights the ground under it as a point light there
    // does, less what its spread takes at that distance.
    let small =
        Light::point(at, [1.0; 3], 9.0, 10.0).rect(vec3(0.05, 0.0, 0.0), vec3(0.0, 0.0, 0.05));
    let panel = k.draw(&[small]);
    let point = k.draw(&[Light::point(at, [1.0; 3], 9.0, 10.0)]);
    let (p, q) = (
        i32::from(red(&panel, cx, cy)),
        i32::from(red(&point, cx, cy)),
    );
    assert!((p - q).abs() <= 3, "a small panel {p} against a point {q}");
}

#[test]
fn a_blob_darkens_the_ground_under_it_softly() {
    let mut k = Kit::new();
    let frame = |blob: bool| {
        let mut f = SceneFrame::new();
        f.camera = Camera {
            eye: vec3(0.0, 10.0, 0.01),
            target: Vec3::ZERO,
            ..Camera::default()
        };
        f.lighting.shadows = Shadows::NONE;
        f.lighting.occlusion = viso_render::scene3d::AmbientOcclusion::NONE;
        f.push(
            Shape::Plane,
            instance(
                Vec3::ZERO,
                Quat::IDENTITY,
                vec3(20.0, 1.0, 20.0),
                LinearStraight::new(0.8, 0.8, 0.8, 1.0),
            ),
        );
        if blob {
            let (radius, darkness) = viso_render::scene3d::blob_under(0.8, 0.0);
            f.push_blob(Vec3::ZERO, radius, darkness);
        }
        f
    };
    let open = k.draw_frame(frame(false));
    let under = k.draw_frame(frame(true));
    let at = |px: &[u8], x: f32| {
        let (i, j) = pixel(x, 0.0);
        f32::from(red(px, i, j))
    };
    let (mid, half, out) = (
        at(&under, 0.0) / at(&open, 0.0),
        at(&under, 0.45) / at(&open, 0.45),
        at(&under, 1.2) / at(&open, 1.2),
    );
    // Six tenths taken away in linear light, about a third once encoded.
    assert!(mid < 0.75, "under its middle: {mid}");
    assert!(half > mid && half < 0.95, "half way out: {half}");
    assert!(out > 0.99, "past its rim: {out}");
    // Up off the ground, fainter; three times its width up, none.
    let (_, high) = viso_render::scene3d::blob_under(0.8, 2.0);
    assert!(high < 0.6 * 0.5);
    assert_eq!(viso_render::scene3d::blob_under(0.8, 5.0).1, 0.0);
}
