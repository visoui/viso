//! Particles move in a closed form of their emitter's time: a burst
//! spreads, falls and is gone, any moment drawn alike on its own; an
//! emitter keeps as many alive as its rate and stops giving birth; they
//! fade where they near what lies behind them, play their flipbook over
//! their life, glow and add; and each GPU device here draws them as the
//! CPU raster does.

mod devices;

use devices::{Device, Draw, differing, on_devices};
use viso_gpu::{CpuRaster, TextureDesc, TextureFormat};
use viso_math::{LinearStraight, Quat, vec3};
use viso_render::scene3d::model::{ImageKind, ModelImage};
use viso_render::scene3d::{
    Camera, Firework, FireworkLooks, Flipbook, ParticleEmitter, Particles, Post, SceneFrame,
    Shadows, Shape, instance,
};
use viso_render::{Primitive, Rect, Renderer, SceneDraw, SceneSlot};

const W: u32 = 96;
const H: u32 = 64;
const SLOT: SceneSlot = SceneSlot(0);

/// `particles` from an emitter at the origin `time` seconds into its run
/// (none: no emitter), over a gray ground and before a sky `background`,
/// seen from ahead and a little above; drawn on `gpu`.
fn drawn<B: Device>(
    gpu: &mut B,
    particles: Option<&Particles>,
    time: f64,
    stop: Option<f64>,
    background: f32,
) -> Vec<u8> {
    viso_render::scene3d::link_for(gpu);
    let mut r = Renderer::new(gpu, TextureFormat::Bgra8Unorm);
    r.set_surface_size([W as f32, H as f32], 1.0);
    let target = gpu.create_texture(&TextureDesc {
        width: W,
        height: H,
        format: TextureFormat::Bgra8Unorm,
        render_target: true,
        label: "particles",
    });
    let look = particles.map(|p| r.create_scene_particles(gpu, p).expect("they upload"));
    let mut f = SceneFrame::new();
    f.camera = Camera {
        eye: vec3(0.0, 1.0, 5.0),
        target: vec3(0.0, 1.0, 0.0),
        ..Camera::default()
    };
    f.background = LinearStraight::new(background, background, background, 1.0);
    f.lighting.direction = vec3(0.3, 1.0, 0.5);
    f.lighting.shadows = Shadows::NONE;
    f.push(
        Shape::Plane,
        instance(
            vec3(0.0, 0.0, 0.0),
            Quat::IDENTITY,
            vec3(6.0, 1.0, 6.0),
            LinearStraight::new(0.3, 0.3, 0.3, 1.0),
        ),
    );
    if let Some(look) = look {
        f.push_particles(ParticleEmitter {
            stop,
            ..ParticleEmitter::new(look, vec3(0.0, 1.0, 0.0), time)
        });
    }
    r.swap_scene(SLOT, &mut f);
    r.upload(
        gpu,
        &[Primitive::Scene(SceneDraw {
            rect: Rect {
                x: 0.0,
                y: 0.0,
                w: W as f32,
                h: H as f32,
            },
            slot: SLOT,
            revision: 1,
            mask: None,
        })],
    );
    r.render_to_texture(gpu, target, [0.0, 0.0, 0.0, 1.0], [W as f32, H as f32]);
    gpu.read(target)
}

/// The pixels of `px` brighter than `bare`'s by more than `by` in green,
/// and their mean row.
fn lit(px: &[u8], bare: &[u8], by: u8) -> (usize, f32) {
    let (mut n, mut rows) = (0, 0.0);
    for (i, (a, b)) in px.chunks(4).zip(bare.chunks(4)).enumerate() {
        if a[1] > b[1].saturating_add(by) {
            n += 1;
            rows += (i as u32 / W) as f32;
        }
    }
    (n, rows / n.max(1) as f32)
}

/// A burst of bright, unlit, hard-edged particles thrown out and falling.
fn burst() -> Particles {
    Particles {
        burst: 200,
        life: 1.0,
        life_spread: 0.0,
        fade_in: 0.0,
        fade_out: 0.0,
        speed: 2.0,
        speed_spread: 0.3,
        spread: core::f32::consts::PI,
        gravity: 4.0,
        drag: 0.2,
        wind: 0.0,
        size: [0.06, 0.06],
        size_spread: 0.0,
        birth: LinearStraight::new(1.0, 0.9, 0.6, 1.0),
        death: LinearStraight::new(1.0, 0.9, 0.6, 1.0),
        lit: 0.0,
        soft: 0.0,
        ..Particles::sparks()
    }
}

#[test]
fn a_burst_spreads_falls_and_is_gone_and_any_moment_draws_alike() {
    let cpu = |p: Option<&Particles>, t| drawn(&mut CpuRaster::new(), p, t, None, 0.05);
    let bare = cpu(None, 0.0);
    let early = cpu(Some(&burst()), 0.1);
    let later = cpu(Some(&burst()), 0.6);
    let (a, ya) = lit(&early, &bare, 60);
    let (b, yb) = lit(&later, &bare, 60);
    // Thrown out, it covers more of the view; falling, it sinks.
    assert!(a > 10 && b > a, "{a} pixels early, {b} later");
    assert!(yb > ya + 1.0, "its mean row: {ya} early, {yb} later");
    // Gone past its life, and drawn alike at the same moment however it
    // got there.
    let (gone, _) = lit(&cpu(Some(&burst()), 1.5), &bare, 60);
    assert_eq!(gone, 0);
    assert_eq!(differing(&later, &cpu(Some(&burst()), 0.6), 0), 0);
}

#[test]
fn an_emitter_keeps_its_rate_and_stops_giving_birth() {
    let steady = Particles {
        burst: 0,
        rate: 120.0,
        ..burst()
    };
    let cpu = |t, stop| drawn(&mut CpuRaster::new(), Some(&steady), t, stop, 0.05);
    let bare = drawn(&mut CpuRaster::new(), None, 0.0, None, 0.05);
    let (starting, _) = lit(&cpu(0.1, None), &bare, 60);
    let (running, _) = lit(&cpu(3.0, None), &bare, 60);
    let (long, _) = lit(&cpu(300.0, None), &bare, 60);
    assert!(
        running > starting * 2,
        "{starting} pixels starting, {running} running"
    );
    // As many alive after five minutes as after three seconds, about.
    assert!(
        long * 2 > running && long < running * 2,
        "{running} pixels running, {long} after five minutes"
    );
    // Stopped, those born live out their lives, then none is left.
    let (dying, _) = lit(&cpu(3.5, Some(3.0)), &bare, 60);
    let (none, _) = lit(&cpu(4.5, Some(3.0)), &bare, 60);
    assert!(dying > 0 && none == 0, "{dying} pixels dying, {none} after");
}

/// One big still puff resting where it cuts the ground.
fn puff(soft: f32) -> Particles {
    Particles {
        burst: 1,
        life: 10.0,
        speed: 0.0,
        gravity: 0.0,
        drag: 0.0,
        spin: 0.0,
        size: [1.4, 1.4],
        birth: LinearStraight::new(0.9, 0.9, 0.9, 1.0),
        death: LinearStraight::new(0.9, 0.9, 0.9, 1.0),
        emission: 1.0,
        additive: 0.0,
        soft,
        ..burst()
    }
}

#[test]
fn particles_fade_where_they_near_what_lies_behind_them() {
    let cpu = |p: &Particles| drawn(&mut CpuRaster::new(), Some(p), 1.0, None, 0.05);
    let bare = drawn(&mut CpuRaster::new(), None, 0.0, None, 0.05);
    let (hard, soft) = (cpu(&puff(0.0)), cpu(&puff(1.0)));
    // Where it meets the ground, the soft one has all but faded; above,
    // where only the sky lies behind it, they are alike.
    let green = |px: &[u8], y: u32| px[((y * W + W / 2) * 4 + 1) as usize];
    let faded = (H / 2..H)
        .map(|y| (y, green(&hard, y).saturating_sub(green(&soft, y))))
        .max_by_key(|&(_, d)| d)
        .expect("rows");
    let (y, d) = faded;
    let over = green(&hard, y).saturating_sub(green(&bare, y));
    assert!(
        over > 20 && d * 4 > over * 3,
        "row {y}: the soft one {d} under the hard one, which is {over} over the ground"
    );
    for y in 4..H / 2 - 4 {
        assert!(green(&hard, y).abs_diff(green(&soft, y)) < 4, "row {y}");
    }
}

#[test]
fn a_flipbook_plays_over_their_life() {
    // Two frames: red, then green.
    let mut pixels = Vec::new();
    for _ in 0..8 {
        for x in 0..16 {
            pixels.extend(if x < 8 {
                [255, 0, 0, 255]
            } else {
                [0, 255, 0, 255]
            });
        }
    }
    let book = Particles {
        life: 2.0,
        flipbook: Some(Flipbook {
            image: ModelImage {
                width: 16,
                height: 8,
                rgba: pixels,
                kind: ImageKind::Color,
                mips: Vec::new(),
                encoded: None,
            },
            columns: 2,
            rows: 1,
            frames: 2,
            fps: 0.0,
        }),
        ..puff(0.0)
    };
    let at = |t| drawn(&mut CpuRaster::new(), Some(&book), t, None, 0.05);
    let rgb = |px: &[u8]| {
        let i = (((H / 2 - 6) * W + W / 2) * 4) as usize;
        (px[i + 2], px[i + 1])
    };
    let ((r0, g0), (r1, g1)) = (rgb(&at(0.01)), rgb(&at(1.99)));
    assert!(
        r0 > g0 + 60 && g1 > r1 + 60,
        "({r0}, {g0}) early, ({r1}, {g1}) late"
    );
}

#[test]
fn glowing_particles_add_their_light() {
    let over = |p: &Particles| drawn(&mut CpuRaster::new(), Some(p), 1.0, None, 0.6);
    let bare = drawn(&mut CpuRaster::new(), None, 0.0, None, 0.6);
    let dim = Particles {
        birth: LinearStraight::new(0.2, 0.2, 0.2, 1.0),
        death: LinearStraight::new(0.2, 0.2, 0.2, 1.0),
        ..puff(0.0)
    };
    let sky = |px: &[u8]| px[(((H / 2 - 12) * W + W / 2) * 4 + 1) as usize];
    // Covering, a dim one darkens the sky behind it; adding, it brightens
    // it; glowing, brighter still.
    let covered = sky(&over(&dim));
    let added = sky(&over(&Particles {
        additive: 1.0,
        ..dim.clone()
    }));
    let glowing = sky(&over(&Particles {
        additive: 1.0,
        emission: 3.0,
        ..dim.clone()
    }));
    let behind = sky(&bare);
    assert!(
        covered < behind && added > behind && glowing > added,
        "{behind} bare, {covered} covered, {added} added, {glowing} glowing"
    );
}

#[test]
fn lit_particles_are_shaded_as_balls() {
    let cpu = |p: &Particles| drawn(&mut CpuRaster::new(), Some(p), 1.0, None, 0.05);
    let lit = cpu(&Particles {
        lit: 1.0,
        ..puff(0.0)
    });
    // Lit from the right: its right brighter than its left, the sky
    // behind both; unlit, alike.
    let unlit = cpu(&puff(0.0));
    let green = |px: &[u8], x: u32| px[(((H / 2 - 6) * W + x) * 4 + 1) as usize];
    // Its centre lies between two columns.
    let (right_x, left_x) = (W / 2 + 7, W / 2 - 8);
    let (right, left) = (green(&lit, right_x), green(&lit, left_x));

    assert!(right > left + 4, "{right} right, {left} left");
    assert!(green(&unlit, right_x).abs_diff(green(&unlit, left_x)) <= 1);
}

/// A firework launched from the ground to burst 20 up, `now` seconds into
/// the show, against the night; drawn on `gpu`.
fn show<B: Device>(gpu: &mut B, now: f64) -> Vec<u8> {
    viso_render::scene3d::link_for(gpu);
    let mut r = Renderer::new(gpu, TextureFormat::Bgra8Unorm);
    r.set_surface_size([W as f32, H as f32], 1.0);
    let target = gpu.create_texture(&TextureDesc {
        width: W,
        height: H,
        format: TextureFormat::Bgra8Unorm,
        render_target: true,
        label: "fireworks",
    });
    let mut look = |p: Particles| r.create_scene_particles(gpu, &p).expect("they upload");
    let looks = FireworkLooks {
        trail: look(Particles::firework_trail()),
        burst: look(Particles::firework_burst()),
        flash: look(Particles::firework_flash()),
    };
    let mut f = SceneFrame::new();
    f.camera = Camera {
        eye: vec3(0.0, 12.0, 22.0),
        target: vec3(0.0, 12.0, 0.0),
        ..Camera::default()
    };
    f.background = LinearStraight::new(0.0, 0.0, 0.02, 1.0);
    f.lighting.shadows = Shadows::NONE;
    f.post = Post::NONE;
    Firework::up(
        vec3(0.0, 0.0, 0.0),
        20.0,
        0.0,
        LinearStraight::new(0.3, 1.0, 0.4, 1.0),
    )
    .push(&mut f, &looks, now);
    r.swap_scene(SLOT, &mut f);
    r.upload(
        gpu,
        &[Primitive::Scene(SceneDraw {
            rect: Rect {
                x: 0.0,
                y: 0.0,
                w: W as f32,
                h: H as f32,
            },
            slot: SLOT,
            revision: 1,
            mask: None,
        })],
    );
    r.render_to_texture(gpu, target, [0.0, 0.0, 0.0, 1.0], [W as f32, H as f32]);
    gpu.read(target)
}

/// How far the pixels of `px` brighter than `by` in green reach across,
/// from the leftmost to the rightmost, and their mean row.
fn spread(px: &[u8], by: u8) -> (u32, f32) {
    let (mut lo, mut hi, mut rows, mut n) = (W, 0, 0.0, 0.0);
    for (i, p) in px.chunks(4).enumerate() {
        if p[1] > by {
            let (x, y) = (i as u32 % W, i as u32 / W);
            lo = lo.min(x);
            hi = hi.max(x);
            rows += y as f32;
            n += 1.0;
        }
    }
    (hi.saturating_sub(lo), rows / f32::max(n, 1.0))
}

#[test]
fn a_firework_rises_bursts_and_is_gone_at_any_moment_of_the_show() {
    let fuse = Firework::up(
        vec3(0.0, 0.0, 0.0),
        20.0,
        0.0,
        LinearStraight::new(1.0, 1.0, 1.0, 1.0),
    )
    .fuse;
    let at = |t: f32| show(&mut CpuRaster::new(), f64::from(t));
    let (rising_wide, rising_row) = spread(&at(0.6), 8);
    let (burst_wide, burst_row) = spread(&at(fuse + 0.6), 30);
    // Rising, a narrow trail low in the sky; burst, stars wide about where
    // it topped out, higher.
    assert!(
        rising_row > 0.0 && rising_wide < 10 && burst_wide > 20,
        "{rising_wide} pixels across rising, {burst_wide} burst"
    );
    assert!(
        burst_row < rising_row,
        "rows: {rising_row} rising, {burst_row} burst"
    );
    // Gone when its stars die, and any moment drawn alike on its own.
    assert_eq!(spread(&at(fuse + 4.0), 8), (0, 0.0));
    assert_eq!(differing(&at(fuse + 0.6), &at(fuse + 0.6), 0), 0);
}

struct Emitted;

impl Draw for Emitted {
    fn draw<B: Device>(&self, gpu: &mut B) -> Vec<u8> {
        let mut px = drawn(gpu, Some(&burst()), 0.4, None, 0.05);
        px.extend(drawn(
            gpu,
            Some(&Particles {
                size: [0.3, 0.8],
                ..Particles::smoke()
            }),
            2.0,
            None,
            0.4,
        ));
        px.extend(drawn(gpu, Some(&puff(1.0)), 1.0, None, 0.05));
        px.extend(show(gpu, 2.6));
        px
    }
}

#[test]
fn particles_draw_alike_on_every_device_here() {
    let cpu = Emitted.draw(&mut CpuRaster::new());
    for (device, px) in on_devices(&Emitted) {
        let off = differing(&cpu, &px, 4);
        assert!(
            off * 50 < (4 * W * H) as usize,
            "{off} pixels differ between the CPU raster and {device}"
        );
    }
}
