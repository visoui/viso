//! Point and spot lights in the 3D scene lane: a point light brightens the
//! ground near it and nothing past its range, a spot lights inside its cone
//! only, a fill lights with the brightest of more lights than it holds, and
//! each tile of the screen with the lights that reach it; a casting spot
//! shadows the ground behind what stands in its light, a casting point
//! light behind what stands around it, and a view that sees nothing move
//! (still bodies too, however far behind a frame draws them) is kept and
//! not drawn again, while one over a caster the wind sways is drawn each
//! frame it blows; a blob shadow darkens the ground under
//! it, softly.

use viso_gpu::{CpuRaster, GpuBackend, RawWindowHandle, SurfaceId};
use viso_math::{LinearStraight, Quat, Vec3, vec3};
use viso_render::scene3d::{
    Camera, Light, MAX_LIGHTS, Material, MaterialId, SceneBodies, SceneFrame, Shadows, Shape,
    Silhouette, StaticLights, Sway, Wind, instance,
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
        viso_render::scene3d::link_for(&gpu);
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
fn a_view_over_a_swaying_caster_is_drawn_again_while_the_wind_blows() {
    let mut k = Kit::new();
    let light = Light::point(vec3(0.0, 1.5, 0.0), [1.0, 1.0, 1.0], 24.0, 8.0).casting();
    let tree = Material {
        sway: Some(Sway::tree(1.0)),
        ..Material::default()
    };
    let tree = k.r.create_scene_material(&mut k.gpu, &tree);
    let gale = Wind {
        direction: [1.0, 0.0],
        strength: 1.0,
        ..Wind::BREEZE
    };
    let drawn = |k: &mut Kit, wind: Wind, time: f64| {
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
        frame.lighting.occlusion = viso_render::scene3d::AmbientOcclusion::NONE;
        frame.wind = Wind { time, ..wind };
        frame.push_with(
            Shape::Cube,
            tree,
            instance(
                vec3(1.5, 0.5, 0.0),
                Quat::IDENTITY,
                vec3(0.3, 0.3, 0.3),
                LinearStraight::new(0.5, 0.5, 0.5, 1.0),
            ),
        );
        frame.push(
            Shape::Plane,
            instance(
                Vec3::ZERO,
                Quat::IDENTITY,
                vec3(20.0, 1.0, 20.0),
                LinearStraight::new(0.8, 0.8, 0.8, 1.0),
            ),
        );
        frame.push_light(light);
        k.draw_frame(frame);
        k.r.take_scene_stats()
    };
    // In still air the tree stands: its views are kept as time goes on.
    drawn(&mut k, Wind::STILL, 0.0);
    let still = drawn(&mut k, Wind::STILL, 1.0);
    assert_eq!(
        (still.shadow_views_kept, still.shadow_passes),
        (6, 0),
        "{still:?}"
    );
    // A material made for something else keeps them too.
    k.r.create_scene_material(&mut k.gpu, &Material::default());
    let made = drawn(&mut k, Wind::STILL, 1.0);
    assert_eq!(
        (made.shadow_views_kept, made.shadow_passes),
        (6, 0),
        "{made:?}"
    );
    // In a gale it sways: the views that see it are drawn every frame.
    drawn(&mut k, gale, 1.0);
    for time in [1.25, 1.5] {
        let blown = drawn(&mut k, gale, time);
        assert_eq!(blown.shadow_passes, 1, "{blown:?}");
        assert!(blown.shadow_views_kept < 6, "{blown:?}");
    }
}

/// The ground of [`Kit::draw_over`] by night, lit by `light`, and `bodies`
/// over it, drawn `lag` of a step behind.
fn over_bodies(light: Light, bodies: &mut SceneBodies, lag: f32) -> SceneFrame {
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
    frame.lighting.occlusion = viso_render::scene3d::AmbientOcclusion::NONE;
    frame.lag = lag;
    frame.push(
        Shape::Plane,
        instance(
            Vec3::ZERO,
            Quat::IDENTITY,
            vec3(20.0, 1.0, 20.0),
            LinearStraight::new(0.8, 0.8, 0.8, 1.0),
        ),
    );
    frame.push_bodies(bodies);
    frame.push_light(light);
    frame
}

#[test]
fn a_view_over_still_bodies_is_kept_however_far_behind_the_frame_draws() {
    let mut k = Kit::new();
    let light = Light::point(vec3(0.0, 1.5, 0.0), [1.0, 1.0, 1.0], 24.0, 8.0).casting();
    let mut bodies = SceneBodies::new();
    let cube = |x: f32| {
        instance(
            vec3(x, 0.5, 0.0),
            Quat::IDENTITY,
            vec3(0.3, 0.3, 0.3),
            LinearStraight::new(0.5, 0.5, 0.5, 1.0),
        )
    };
    bodies.put(0, Shape::Cube, MaterialId::LIT, 0, cube(1.5));
    bodies.put(1, Shape::Cube, MaterialId::LIT, 0, cube(-1.5));
    let first = k.draw_frame(over_bodies(light, &mut bodies, 0.0));
    let drawn = k.r.take_scene_stats();
    assert_eq!(
        (drawn.shadow_views, drawn.shadow_views_kept),
        (6, 0),
        "{drawn:?}"
    );
    // Still bodies drawn another share of a step behind: every view kept.
    let again = k.draw_frame(over_bodies(light, &mut bodies, 0.4));
    let kept = k.r.take_scene_stats();
    assert_eq!(
        (kept.shadow_views_kept, kept.shadow_passes),
        (6, 0),
        "{kept:?}"
    );
    assert_eq!(first, again);
    // A body moved: the views that see it are drawn again.
    bodies.put(0, Shape::Cube, MaterialId::LIT, 0, cube(1.2));
    k.draw_frame(over_bodies(light, &mut bodies, 0.0));
    let moved = k.r.take_scene_stats();
    assert_eq!(moved.shadow_passes, 1, "{moved:?}");
    assert!(moved.shadow_views_kept < 6, "{moved:?}");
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

/// The ground seen from above under a cube (and a sphere beside it) in the
/// sun toward `toward`: its shadow mapped, or projected, or neither; the
/// casters drawn too.
fn sunlit(k: &mut Kit, toward: Vec3, shadow: Option<bool>) -> Vec<u8> {
    let mut f = SceneFrame::new();
    f.camera = Camera {
        eye: vec3(0.0, 14.0, 0.01),
        target: Vec3::ZERO,
        ..Camera::default()
    };
    f.lighting.direction = toward;
    f.lighting.ambient = 0.2;
    f.lighting.reflections = 0.0;
    f.lighting.occlusion = viso_render::scene3d::AmbientOcclusion::NONE;
    f.lighting.shadows = if shadow == Some(false) {
        Shadows::default()
    } else {
        Shadows::NONE
    };
    f.push(
        Shape::Plane,
        instance(
            Vec3::ZERO,
            Quat::IDENTITY,
            vec3(20.0, 1.0, 20.0),
            LinearStraight::new(0.8, 0.8, 0.8, 1.0),
        ),
    );
    let grey = LinearStraight::new(0.3, 0.3, 0.9, 1.0);
    let casters = [
        (
            Shape::Cube,
            instance(
                vec3(-1.5, 1.0, 0.0),
                Quat::IDENTITY,
                vec3(0.6, 1.0, 0.6),
                grey,
            ),
        ),
        (
            Shape::Sphere,
            instance(vec3(1.5, 0.7, 0.5), Quat::IDENTITY, Vec3::splat(0.7), grey),
        ),
    ];
    for (shape, i) in casters {
        f.push(shape, i);
        if shadow == Some(true) {
            f.push_projected_shadow(shape, &i, 0.0, 0.6);
        }
    }
    k.draw_frame(f)
}

#[test]
fn a_projected_shadow_falls_where_the_mapped_one_does_and_darkens_once() {
    let mut k = Kit::new();
    let toward = vec3(-0.5, 1.0, 0.3);
    let lit = sunlit(&mut k, toward, None);
    let mapped = sunlit(&mut k, toward, Some(false));
    let projected = sunlit(&mut k, toward, Some(true));
    // The ground's pixels each darkens: red, where the casters show blue.
    let dark = |px: &[u8]| -> Vec<bool> {
        lit.as_chunks::<4>()
            .0
            .iter()
            .zip(px.as_chunks::<4>().0)
            .map(|(l, p)| {
                u16::from(l[0]) <= u16::from(l[2]) + 10 && u16::from(p[2]) + 25 < u16::from(l[2])
            })
            .collect()
    };
    let (a, b) = (dark(&mapped), dark(&projected));
    let both = a.iter().zip(&b).filter(|(x, y)| **x && **y).count();
    let either = a.iter().zip(&b).filter(|(x, y)| **x || **y).count();
    assert!(either > 80, "{either}");
    assert!(both * 100 > either * 75, "{both} of {either} alike");
    // Once over: the shadowed ground one shade.
    let shades: Vec<u8> = projected
        .as_chunks::<4>()
        .0
        .iter()
        .zip(&b)
        .filter(|(_, d)| **d)
        .map(|(p, _)| p[2])
        .collect();
    let (lo, hi) = (shades.iter().min().unwrap(), shades.iter().max().unwrap());
    assert!(hi - lo <= 2, "{lo}..{hi}");
}

/// The casters of [`sunlit`] shadowed by their silhouettes, baked toward
/// the light as each stands, soft over `soft` metres.
fn silhouetted(k: &mut Kit, toward: Vec3, soft: f32) -> Vec<u8> {
    let mut f = SceneFrame::new();
    f.camera = Camera {
        eye: vec3(0.0, 14.0, 0.01),
        target: Vec3::ZERO,
        ..Camera::default()
    };
    f.lighting.direction = toward;
    f.lighting.ambient = 0.2;
    f.lighting.reflections = 0.0;
    f.lighting.occlusion = viso_render::scene3d::AmbientOcclusion::NONE;
    f.lighting.shadows = Shadows::NONE;
    f.push(
        Shape::Plane,
        instance(
            Vec3::ZERO,
            Quat::IDENTITY,
            vec3(20.0, 1.0, 20.0),
            LinearStraight::new(0.8, 0.8, 0.8, 1.0),
        ),
    );
    let grey = LinearStraight::new(0.3, 0.3, 0.9, 1.0);
    let casters = [
        (
            Shape::Cube,
            instance(
                vec3(-1.5, 1.0, 0.0),
                Quat::IDENTITY,
                vec3(0.6, 1.0, 0.6),
                grey,
            ),
        ),
        (
            Shape::Sphere,
            instance(vec3(1.5, 0.7, 0.5), Quat::IDENTITY, Vec3::splat(0.7), grey),
        ),
    ];
    for (shape, i) in casters {
        f.push(shape, i);
        let local = f.silhouette_toward(&i).expect("a light from above");
        // Soft in the caster's own units: these are about a metre across.
        let s = Silhouette::of_shape(shape, local, 64, soft).expect("a silhouette");
        let m =
            k.r.create_scene_silhouette(&mut k.gpu, &s)
                .expect("a material");
        f.push_silhouette_shadow(m, &s.place, &i, 0.0, 0.6);
    }
    k.draw_frame(f)
}

#[test]
fn a_silhouette_shadow_covers_the_projected_one_s_ground_soft_at_its_edge() {
    let mut k = Kit::new();
    let toward = vec3(-0.5, 1.0, 0.3);
    let lit = sunlit(&mut k, toward, None);
    let projected = sunlit(&mut k, toward, Some(true));
    let hard = silhouetted(&mut k, toward, 0.0);
    let soft = silhouetted(&mut k, toward, 0.4);
    // The ground darkened, where the casters do not show.
    let ground: Vec<bool> = lit
        .as_chunks::<4>()
        .0
        .iter()
        .map(|l| u16::from(l[0]) <= u16::from(l[2]) + 10)
        .collect();
    let dark = |px: &[u8]| -> Vec<bool> {
        lit.as_chunks::<4>()
            .0
            .iter()
            .zip(px.as_chunks::<4>().0)
            .map(|(l, p)| u16::from(p[2]) + 25 < u16::from(l[2]))
            .collect()
    };
    let (a, b) = (dark(&projected), dark(&hard));
    let on = |x: &[bool]| x.iter().zip(&ground).filter(|(d, g)| **d && **g).count();
    let both = a
        .iter()
        .zip(&b)
        .zip(&ground)
        .filter(|((x, y), g)| **x && **y && **g)
        .count();
    let either = a
        .iter()
        .zip(&b)
        .zip(&ground)
        .filter(|((x, y), g)| (**x || **y) && **g)
        .count();
    assert!(on(&a) > 80, "{}", on(&a));
    assert!(both * 100 > either * 85, "{both} of {either} alike");
    // Soft, the ground between lit and fully shadowed is a band of shades
    // around the shadow; the projected one's rim, a pixel.
    let partial = |px: &[u8]| -> usize {
        lit.as_chunks::<4>()
            .0
            .iter()
            .zip(px.as_chunks::<4>().0)
            .zip(&ground)
            .filter(|((l, p), g)| {
                let (l, p) = (i32::from(l[2]), i32::from(p[2]));
                // Past the shadow's 0.4 of the light (0.66 encoded).
                **g && p + 8 < l && p * 10 >= l * 7
            })
            .count()
    };
    let (rim, band) = (partial(&projected), partial(&soft));
    assert!(band > rim * 4 + 60, "{band} against {rim}");
    // Within it, as dark as the projected one: the middle shade, the
    // picture's filtered rim aside.
    let shade = |px: &[u8], mask: &[bool]| -> u32 {
        let mut v: Vec<u32> = px
            .as_chunks::<4>()
            .0
            .iter()
            .zip(mask)
            .filter(|(_, d)| **d)
            .map(|(p, _)| u32::from(p[2]))
            .collect();
        v.sort_unstable();
        v[v.len() / 2]
    };
    let core: Vec<bool> = a.iter().zip(&b).map(|(x, y)| *x && *y).collect();
    let (p, h) = (shade(&projected, &core), shade(&hard, &core));
    assert!(p.abs_diff(h) <= 3, "{p} against {h}");
}

#[test]
fn a_low_sun_casts_as_from_the_lowest_and_one_below_the_horizon_none() {
    let mut k = Kit::new();
    let lit = sunlit(&mut k, vec3(1.0, -0.2, 0.0), None);
    assert_eq!(sunlit(&mut k, vec3(1.0, -0.2, 0.0), Some(true)), lit);
    // Grazing, the shadow stretches no farther than the lowest sun's: the
    // same ground darkened.
    let mut shadowed = |toward: Vec3| -> Vec<bool> {
        let lit = sunlit(&mut k, toward, None);
        let px = sunlit(&mut k, toward, Some(true));
        lit.as_chunks::<4>()
            .0
            .iter()
            .zip(px.as_chunks::<4>().0)
            .map(|(a, b)| u16::from(b[2]) * 10 < u16::from(a[2]) * 8)
            .collect()
    };
    let lowest = viso_render::scene3d::LOWEST_SUN;
    let at_lowest = shadowed(vec3(-(1.0 - lowest * lowest).sqrt(), lowest, 0.0));
    let grazing = shadowed(vec3(-1.0, 0.01, 0.0));
    let n = at_lowest.iter().filter(|&&d| d).count();
    let apart = at_lowest
        .iter()
        .zip(&grazing)
        .filter(|(a, b)| a != b)
        .count();
    assert!(n > 100, "{n}");
    assert!(apart * 50 < n, "{apart} of {n}");
}
