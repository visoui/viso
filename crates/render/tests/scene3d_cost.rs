//! What a scene costs to fill and draw on the Metal device: a ground of
//! 400 shapes under the sun's shadow, with point and spot lights over it,
//! some casting, drawn at 1280 × 720 while the camera turns, so every
//! frame fills and renders anew; then the same through post chains. Run
//! by hand:
//!
//! `cargo test --release -p viso-render --test scene3d_cost -- --ignored --nocapture`

#![cfg(target_vendor = "apple")]

use std::sync::Arc;
use std::time::Instant;

use viso_gpu::{GpuBackend, MetalBackend, TextureDesc, TextureFormat};
use viso_math::{LinearStraight, Mat4, Quat, Vec3, vec3};
use viso_render::scene3d::model::{
    ImageKind, ModelAsset, ModelImage, ModelMesh, ModelNode, ModelPrimitive, ModelRig, MorphTarget,
    NodeMorph, Trs,
};
use viso_render::scene3d::{
    AmbientOcclusion, AoQuality, BakeScene, Camera, Decal, DepthOfField, Dome, Environment,
    FogVolume, Grass, GrassField, Highlight, Interior, Light, LightShafts, Material, MaterialHooks,
    MaterialId, MaterialMaps, MotionBlur, Outline, ParticleEmitter, Particles, Post, ProbeGrid,
    ProbeLight, Probes, River, SceneFrame, SceneMesh, ScreenReflections, Shadows, Shape,
    Silhouette, SilhouettePlace, Sky, SurfaceHooks, Sway, Terrain, TerrainLayer, TracedWorld,
    VoxelScene, Water, instance,
};
use viso_render::{Primitive, Rect, Renderer, SceneDraw, SceneSlot};

const W: u32 = 1280;
const H: u32 = 720;
const FRAMES: u32 = 120;

/// The scene at turn `t`, lit by `lights` lights of which `casting` cast,
/// each rising and falling when `moving`, through `post`.
fn frame(
    t: f32,
    lights: usize,
    casting: usize,
    moving: bool,
    shadows: Shadows,
    post: Post,
) -> SceneFrame {
    let mut frame = SceneFrame::new();
    frame.post = post;
    let a = 0.6 + t * 0.01;
    frame.camera = Camera {
        eye: vec3(18.0 * a.cos(), 9.0, 18.0 * a.sin()),
        target: Vec3::ZERO,
        ..Camera::default()
    };
    frame.lighting.shadows = shadows;
    frame.push(
        Shape::Plane,
        instance(
            vec3(0.0, 0.0, 0.0),
            Quat::IDENTITY,
            vec3(30.0, 1.0, 30.0),
            LinearStraight::new(0.6, 0.6, 0.6, 1.0),
        ),
    );
    for i in 0..400 {
        let (x, z) = ((i % 20) as f32 * 2.0 - 19.0, (i / 20) as f32 * 2.0 - 19.0);
        let shape = if i % 3 == 0 {
            Shape::Sphere
        } else {
            Shape::Cube
        };
        let h = 0.3 + (i % 7) as f32 * 0.15;
        let placed = instance(
            vec3(x, h, z),
            Quat::from_axis_angle(vec3(0.0, 1.0, 0.0), i as f32 * 0.37),
            vec3(0.4, h, 0.4),
            LinearStraight::new(0.3 + (i % 5) as f32 * 0.1, 0.5, 0.7, 1.0),
        );
        frame.push(shape, placed);
        // A selection of a few.
        if post.highlight.on() && i % 40 == 0 {
            frame.highlight(shape, MaterialId::LIT, placed);
        }
    }
    for k in 0..lights {
        let (x, z) = (
            ((k * 37) % 40) as f32 - 19.5,
            ((k * 61 + 7) % 40) as f32 - 19.5,
        );
        let color = [
            0.5 + 0.5 * ((k % 3) as f32 * 0.5),
            0.6,
            1.0 - (k % 4) as f32 * 0.2,
        ];
        let y = if moving {
            1.5 + 0.3 * (t * 0.2 + k as f32).sin()
        } else {
            1.5
        };
        let mut light = Light::point(vec3(x, y, z), color, 3.0, 5.0);
        if k % 2 == 1 {
            light = light.spot(vec3(0.2, -1.0, 0.1), 0.4, 0.7);
        }
        if k < casting {
            light = light.casting();
        }
        frame.push_light(light);
    }
    frame
}

/// Frames of `lights` lights, `casting` of them casting, moving or not,
/// filled and drawn; prints the mean fill and the mean frame through the
/// device.
fn run(name: &str, lights: usize, casting: usize, moving: bool, shadows: Shadows) {
    run_through(
        name,
        lights,
        casting,
        moving,
        shadows,
        Post::NONE,
        None,
        ScreenReflections::NONE,
        None,
    );
}

/// [`run`] through `post`, reading `probes`, with `mirrors`, over `water`.
#[allow(clippy::too_many_arguments)]
fn run_through(
    name: &str,
    lights: usize,
    casting: usize,
    moving: bool,
    shadows: Shadows,
    post: Post,
    probes: Option<Arc<ProbeGrid>>,
    mirrors: ScreenReflections,
    water: Option<Water>,
) {
    run_through_with(
        name,
        lights,
        casting,
        moving,
        shadows,
        post,
        probes,
        mirrors,
        water,
        None,
        &[],
        None,
    );
}

/// What else a frame holds: a floor over the ground drawn in a material, a
/// terrain or a facade; or a sky or a dome of a photographed sky behind it.
#[derive(Clone)]
enum Floor {
    Of(Material),
    /// A floor in a material with pictures.
    Mapped(Material, Box<MaterialMaps>),
    /// A terrain of its relief, with cliffs or not.
    Terrain(f32, bool),
    /// Rooms behind windows, furnished and curtained or not.
    Interior(bool),
    River,
    /// Four hundred trees among the shapes, swayed by the wind or not.
    Forest(bool),
    /// Emitters among the shapes: sixteen each of smoke, fire and sparks,
    /// and a cloud of dust `n` strong.
    Particles(u32),
    /// `n` decals over the ground about the shapes, each a picture with a
    /// normal map.
    Decals(u32),
    /// Lines a pixel and a half wide over the ground, the axes and the
    /// view cube.
    Lines(u32),
    Sky(Sky),
    Dome(Dome),
    /// The floor in a material whose hooks tint it in rusted patches,
    /// roughen them and punch a grid of holes through it, or the same
    /// material without them.
    Hooked(bool),
}

/// Rust in patches, rougher where it lies, and holes a grid apart.
const RUSTED: &str = r#"
shader Rusted {
    uniform tint: Vec3F32;
    uniform holes: F32;

    fn patch(p: Vec3F32) -> F32 {
        let a = sin(p.x * 0.7 + sin(p.z * 0.45) * 2.0) * sin(p.z * 0.6 + sin(p.x * 0.3) * 1.5);
        return smoothstep(0.1, 0.6, a);
    }

    fn albedo(world: Vec3F32, normal: Vec3F32, uv: Vec2F32, base: Vec4F32, tint: Vec3F32, time: F32) -> Vec4F32 {
        let k = patch(world) * (0.8 + 0.2 * sin(time));
        return Vec4F32(mix(base.rgb, base.rgb * tint, k), base.a);
    }

    fn surface(world: Vec3F32, normal: Vec3F32, uv: Vec2F32, rm: Vec2F32) -> Vec2F32 {
        let k = patch(world);
        return Vec2F32(mix(rm.x, 0.95, k), rm.y * (1.0 - k));
    }

    fn clip(world: Vec3F32, uv: Vec2F32, holes: F32) -> Bool {
        let c = fract(Vec2F32(world.x, world.z) / holes) - Vec2F32(0.5, 0.5);
        return length(c) < 0.12;
    }

    fragment() -> Vec4F32 {
        return Vec4F32(0.0, 0.0, 0.0, 0.0);
    }
}
"#;

fn rusted() -> MaterialHooks {
    let origin = viso_dsl::frontend::Origin {
        package: "app".to_owned(),
        module: vec!["main".to_owned()],
        language: None,
        ..Default::default()
    };
    let compiled = viso_dsl::frontend::compile_file(RUSTED, &origin);
    let errors: Vec<_> = compiled.errors().collect();
    assert!(errors.is_empty(), "{errors:?}");
    let program = compiled
        .shaders
        .into_iter()
        .find_map(|s| s.program)
        .expect("a program");
    let hooks = SurfaceHooks::new(&program).unwrap_or_else(|e| panic!("{e:?}"));
    MaterialHooks::new(Arc::new(hooks))
        .with("tint", &[0.55, 0.25, 0.1])
        .with("holes", &[3.0])
}

/// A terrain of four 256 × 256 layers of noise, each its own color and
/// height, mixed by a 128 × 128 splat map of overlapping blobs.
fn terrain() -> Terrain {
    let hash = |x: u32, y: u32, k: u32| {
        let mut h = x.wrapping_mul(374_761_393)
            ^ y.wrapping_mul(668_265_263)
            ^ k.wrapping_mul(2_246_822_519);
        h = (h ^ (h >> 13)).wrapping_mul(1_274_126_177);
        (h ^ (h >> 16)) as u8
    };
    let layer = |k: u32, rgb: [u8; 3]| {
        let mut px = Vec::with_capacity(256 * 256 * 4);
        for y in 0..256 {
            for x in 0..256 {
                let n = hash(x / 4, y / 4, k);
                px.extend(rgb.map(|c| (u32::from(c) * (192 + u32::from(n) / 4) / 255) as u8));
                px.push(n);
            }
        }
        TerrainLayer {
            image: ModelImage::mipped(256, 256, px, ImageKind::Color),
            roughness: 0.6 + 0.1 * k as f32,
        }
    };
    let mut splat = Vec::with_capacity(128 * 128 * 4);
    for y in 0..128 {
        for x in 0..128 {
            let (u, v) = (x as f32 / 128.0, y as f32 / 128.0);
            let w = [
                (u * 6.0).sin() * 0.5 + 0.5,
                (v * 5.0).cos() * 0.5 + 0.5,
                ((u + v) * 4.0).sin() * 0.5 + 0.5,
                0.2,
            ];
            splat.extend(w.map(|w| (w * 255.0) as u8));
        }
    }
    Terrain {
        layers: [
            layer(0, [120, 100, 70]),
            layer(1, [70, 110, 50]),
            layer(2, [130, 130, 125]),
            layer(3, [200, 190, 150]),
        ],
        splat: ModelImage::mipped(128, 128, splat, ImageKind::Data),
        tile: 4.0,
        blend: 0.1,
        relief: 0.0,
        cliffs: false,
    }
}

/// A facade of windows framed by wall, over rooms from a strip of four
/// 256 × 256 pictures, half of them lit.
fn interior(furnished: bool) -> Interior {
    let mut facade = Vec::with_capacity(256 * 256 * 4);
    for y in 0..256u32 {
        for x in 0..256u32 {
            let window = (x % 64).abs_diff(32) < 24 && (y % 64).abs_diff(32) < 20;
            facade.extend([180, 170, 150, if window { 0 } else { 255 }]);
        }
    }
    let mut rooms = Vec::with_capacity(1024 * 256 * 4);
    for y in 0..256u32 {
        for x in 0..1024u32 {
            let k = (x / 256) as u8;
            rooms.extend([
                90 + 30 * k,
                80 + (y / 4) as u8,
                70 + (x % 256 / 4) as u8,
                255,
            ]);
        }
    }
    Interior {
        facade: Some(ModelImage::mipped(256, 256, facade, ImageKind::Color)),
        rooms: ModelImage::mipped(1024, 256, rooms, ImageKind::Color),
        pictures: 4,
        across: [4.0, 4.0],
        back: 0.5,
        light: [1.0, 0.9, 0.7],
        lit: 0.5,
        dark: 0.1,
        roughness: 0.8,
        furniture: furnished.then(|| {
            let mut px = Vec::with_capacity(1024 * 256 * 4);
            for y in 0..256u32 {
                for x in 0..1024u32 {
                    let solid = (x % 256).abs_diff(128) < 60 && y > 150;
                    px.extend([120, 90, 60, if solid { 255 } else { 0 }]);
                }
            }
            ModelImage::mipped(1024, 256, px, ImageKind::Color)
        }),
        furniture_depth: 0.6,
        curtain: furnished.then(|| {
            let mut px = Vec::with_capacity(256 * 256 * 4);
            for _ in 0..256u32 {
                for x in 0..256u32 {
                    px.extend([200, 190, 170, if x.abs_diff(128) > 80 { 255 } else { 0 }]);
                }
            }
            ModelImage::mipped(256, 256, px, ImageKind::Color)
        }),
        curtained: 0.5,
    }
}

/// A 4096 × 2048 photographed sky of noise over a gradient, its sun taken
/// out.
fn photographed_sky() -> Arc<Environment> {
    let (w, h) = (4096usize, 2048usize);
    let mut texels = Vec::with_capacity(w * h);
    for y in 0..h {
        let up = ((y as f32 + 0.5) / h as f32 * core::f32::consts::PI).cos();
        for x in 0..w {
            let n = ((x * 7 + y * 13) % 31) as f32 / 31.0;
            let k = 0.6 + 0.4 * up.max(0.0) + 0.05 * n;
            texels.push([0.3 * k, 0.45 * k, 0.8 * k]);
        }
    }
    Arc::new(Environment::from_equirect_sunlit(
        w as u32, h as u32, &texels,
    ))
}

/// [`run_through`] with a grass over the ground too, fog volumes and a floor.
#[allow(clippy::too_many_arguments)]
fn run_through_with(
    name: &str,
    lights: usize,
    casting: usize,
    moving: bool,
    shadows: Shadows,
    post: Post,
    probes: Option<Arc<ProbeGrid>>,
    mirrors: ScreenReflections,
    water: Option<Water>,
    grass: Option<Grass>,
    volumes: &[FogVolume],
    floor: Option<Floor>,
) {
    let Some(mut gpu) = MetalBackend::try_new() else {
        return;
    };
    viso_render::scene3d::link_for(&gpu);
    let mut r = Renderer::new(&mut gpu, TextureFormat::Bgra8Unorm);
    r.set_surface_size([W as f32, H as f32], 1.0);
    let target = gpu.create_texture(&TextureDesc {
        width: W,
        height: H,
        format: TextureFormat::Bgra8Unorm,
        render_target: true,
        label: "cost",
    });
    let slot = SceneSlot(0);
    let rect = Rect {
        x: 0.0,
        y: 0.0,
        w: W as f32,
        h: H as f32,
    };
    // With the screen's reflections set, on or not, a glossy floor over the
    // ground to show them on.
    // Or `floor` over it.
    let backdrop = floor.clone();
    let glossy = floor
        .or((mirrors != ScreenReflections::NONE).then(|| {
            Floor::Of(Material {
                roughness: 0.1,
                ..Material::default()
            })
        }))
        .and_then(|floor| match floor {
            Floor::Of(m) => Some(r.create_scene_material(&mut gpu, &m)),
            Floor::Mapped(m, maps) => r.create_scene_material_mapped(&mut gpu, &m, &maps),
            Floor::Terrain(relief, cliffs) => r.create_scene_terrain(
                &mut gpu,
                &Terrain {
                    relief,
                    cliffs,
                    ..terrain()
                },
            ),
            Floor::Interior(furnished) => r.create_scene_interior(&mut gpu, &interior(furnished)),
            Floor::River => r.create_scene_river(
                &mut gpu,
                &River {
                    foam: 0.0,
                    ..River::default()
                },
            ),
            Floor::Forest(swaying) => Some(r.create_scene_material(
                &mut gpu,
                &Material {
                    roughness: 0.8,
                    sway: swaying.then(|| Sway::tree(2.0)),
                    ..Material::default()
                },
            )),
            Floor::Hooked(hooked) => {
                let floor = r.create_scene_material(
                    &mut gpu,
                    &Material {
                        roughness: 0.4,
                        ..Material::default()
                    },
                );
                if hooked {
                    assert!(r.hook_scene_material(&mut gpu, floor, &rusted()));
                }
                Some(floor)
            }
            Floor::Sky(_)
            | Floor::Dome(_)
            | Floor::Particles(_)
            | Floor::Decals(_)
            | Floor::Lines(_) => None,
        });
    // The particles' looks: smoke, fire, sparks and the dust.
    let looks: Vec<MaterialId> = match &backdrop {
        Some(Floor::Particles(n)) => [
            Particles::smoke(),
            Particles::fire(),
            Particles::sparks(),
            Particles {
                rate: *n as f32 / 5.0,
                life: 5.0,
                ..Particles::dust()
            },
        ]
        .iter()
        .filter_map(|p| r.create_scene_particles(&mut gpu, p))
        .collect(),
        _ => Vec::new(),
    };
    // The decals' look: a soft stain with a rippled normal map.
    let decal = match &backdrop {
        Some(Floor::Decals(_)) => {
            let n = 64u32;
            let mut color = Vec::new();
            let mut normal = Vec::new();
            for y in 0..n {
                for x in 0..n {
                    let (u, v) = (x as f32 / n as f32 - 0.5, y as f32 / n as f32 - 0.5);
                    let r = (u * u + v * v).sqrt() * 2.0;
                    let a = ((1.0 - r) * 3.0).clamp(0.0, 1.0);
                    color.extend([90, 60, 40, (a * 255.0) as u8]);
                    let s = (r * 20.0).sin();
                    normal.extend([
                        (128.0 + 60.0 * s * u) as u8,
                        (128.0 + 60.0 * s * v) as u8,
                        230,
                        255,
                    ]);
                }
            }
            let image = |rgba, kind| ModelImage::mipped(n, n, rgba, kind);
            r.create_scene_decal(
                &mut gpu,
                &Decal {
                    image: Some(image(color, ImageKind::Color)),
                    normal: Some(image(normal, ImageKind::Normal)),
                    ..Decal::default()
                },
            )
        }
        _ => None,
    };
    let photographed = matches!(backdrop, Some(Floor::Dome(_))).then(photographed_sky);
    let mut fill = 0.0;
    let mut start = Instant::now();
    for f in 0..FRAMES + 10 {
        if f == 10 {
            // Warmed up: pipelines made, the atlas and the buffers sized.
            let _ = gpu.read_texture(target);
            fill = 0.0;
            start = Instant::now();
        }
        let mut next = frame(f as f32, lights, casting, moving, shadows, post);
        next.probes = probes.clone();
        if post.shafts.on() {
            next.lighting.fog_density = 0.02;
        }
        next.lighting.screen_reflections = mirrors;
        next.water = water.map(|w| Water {
            time: f64::from(f) / 60.0,
            ..w
        });
        next.grass = grass.clone();
        next.fog_volumes.extend_from_slice(volumes);
        next.wind.time = f64::from(f) / 60.0;
        match &backdrop {
            Some(Floor::Sky(sky)) => next.sky = Some(*sky),
            Some(Floor::Dome(dome)) => {
                next.environment = photographed.clone();
                next.dome = Some(*dome);
            }
            _ => {}
        }
        if let [smoke, fire, sparks, dust] = looks[..] {
            let t = f64::from(f) / 60.0 + 10.0;
            for k in 0..48u32 {
                let (x, z) = ((k % 8) as f32 * 4.0 - 14.0, (k / 8) as f32 * 5.0 - 12.5);
                let look = [smoke, fire, sparks][(k % 3) as usize];
                next.push_particles(ParticleEmitter {
                    seed: k,
                    ..ParticleEmitter::new(look, vec3(x, 0.5, z), t)
                });
            }
            next.push_particles(ParticleEmitter::new(dust, vec3(0.0, 3.0, 0.0), t));
        }
        if let (Some(decal), Some(Floor::Decals(n))) = (decal, &backdrop) {
            for k in 0..*n {
                let (x, z) = ((k % 16) as f32 * 2.0 - 15.0, (k / 16) as f32 * 2.0 - 15.0);
                next.push_decal(
                    decal,
                    instance(
                        vec3(x, 0.0, z),
                        Quat::from_axis_angle(vec3(0.0, 1.0, 0.0), k as f32),
                        vec3(1.2, 0.5, 1.2),
                        LinearStraight::new(1.0, 1.0, 1.0, 1.0),
                    ),
                );
            }
        }
        if let Some(Floor::Lines(n)) = &backdrop {
            let side = (*n as f32 / 2.0).max(1.0);
            let gray = LinearStraight::new(0.9, 0.9, 0.9, 0.6);
            for k in 0..*n / 2 {
                let t = k as f32 / side * 40.0 - 20.0;
                next.push_line(vec3(t, 0.02, -20.0), vec3(t, 0.02, 20.0), gray, 1.5);
                next.push_line(vec3(-20.0, 0.02, t), vec3(20.0, 0.02, t), gray, 1.5);
            }
            viso_render::scene3d::Axes::default().push(&mut next);
            viso_render::scene3d::ViewCube::default().push(&mut next);
        }
        if let (Some(trees), Some(Floor::Forest(_))) = (glossy, &backdrop) {
            for i in 0..400 {
                let (x, z) = ((i % 20) as f32 * 2.0 - 18.0, (i / 20) as f32 * 2.0 - 18.0);
                next.push_with(
                    Shape::Cone,
                    trees,
                    instance(
                        vec3(x, 1.0, z),
                        Quat::IDENTITY,
                        vec3(0.6, 1.0, 0.6),
                        LinearStraight::new(0.2, 0.45, 0.15, 1.0),
                    ),
                );
            }
        } else if let Some(glossy) = glossy {
            next.push_with(
                Shape::Plane,
                glossy,
                instance(
                    vec3(0.0, 0.01, 0.0),
                    Quat::IDENTITY,
                    vec3(30.0, 1.0, 30.0),
                    LinearStraight::new(0.5, 0.5, 0.55, 1.0),
                ),
            );
        }
        r.swap_scene(slot, &mut next);
        let t = Instant::now();
        r.upload(
            &mut gpu,
            &[Primitive::Scene(SceneDraw {
                rect,
                slot,
                revision: u64::from(f) + 1,
                mask: None,
            })],
        );
        fill += t.elapsed().as_secs_f64();
        r.render_to_texture(&mut gpu, target, [0.0, 0.0, 0.0, 1.0], [W as f32, H as f32]);
    }
    let _ = gpu.read_texture(target);
    let total = start.elapsed().as_secs_f64();
    let stats = r.take_scene_stats();
    println!(
        "{name:>30}: fill {:6.3} ms, frame {:6.3} ms ({} shadow draws, {} lights, {} of {} views kept)",
        fill * 1e3 / f64::from(FRAMES),
        total * 1e3 / f64::from(FRAMES),
        stats.shadow_draws / (FRAMES + 10),
        stats.lights / (FRAMES + 10),
        stats.shadow_views_kept / (FRAMES + 10),
        stats.shadow_views / (FRAMES + 10),
    );
}

#[test]
#[ignore]
fn what_a_scene_costs() {
    let on = Shadows::default();
    run("sun, no shadows", 0, 0, false, Shadows::NONE);
    run("sun shadows", 0, 0, false, on);
    run("sun + 8 lights", 8, 0, false, on);
    run("sun + 64 lights", 64, 0, false, on);
    run("sun + 64 lights, 3 cast", 64, 3, false, on);
    run("sun + 64 lights, 3 cast moving", 64, 3, true, on);
    run("sun + 256 lights", 256, 0, false, on);
    run("sun + 1024 lights", 1024, 0, false, on);
    run("sun + 256 lights, 16 cast", 256, 16, false, on);
    run("sun + 256 lights, 16 cast moving", 256, 16, true, on);
}

#[test]
#[ignore]
fn what_the_post_chain_costs() {
    let on = Shadows::default();
    let lens = |blur| DepthOfField {
        distance: 20.0,
        range: 4.0,
        blur,
    };
    let focus = |post: Post, blur| Post {
        focus: lens(blur),
        ..post
    };
    // In turn, so a busy machine weighs on each alike.
    for _ in 0..6 {
        for (name, post) in [
            ("glow", Post::GLOW),
            ("glow + depth of field", focus(Post::GLOW, 0.01)),
            ("glow + wide depth of field", focus(Post::GLOW, 0.04)),
            ("temporal", Post::TEMPORAL),
            ("temporal + depth of field", focus(Post::TEMPORAL, 0.01)),
            (
                "temporal + outlines",
                Post {
                    outline: Outline::INK,
                    ..Post::TEMPORAL
                },
            ),
            (
                "temporal + highlight",
                Post {
                    highlight: Highlight::SELECTED,
                    ..Post::TEMPORAL
                },
            ),
            (
                "temporal + motion blur",
                Post {
                    motion_blur: MotionBlur::FILM,
                    ..Post::TEMPORAL
                },
            ),
            (
                "temporal + shafts",
                Post {
                    shafts: LightShafts::HAZE,
                    ..Post::TEMPORAL
                },
            ),
            (
                "temporal + shafts, sun alone",
                Post {
                    shafts: LightShafts {
                        local_lights: false,
                        ..LightShafts::HAZE
                    },
                    ..Post::TEMPORAL
                },
            ),
            (
                "temporal + 32-step shafts",
                Post {
                    shafts: LightShafts {
                        steps: 32,
                        ..LightShafts::HAZE
                    },
                    ..Post::TEMPORAL
                },
            ),
        ] {
            run_through(
                name,
                8,
                0,
                false,
                on,
                post,
                None,
                ScreenReflections::NONE,
                None,
            );
        }
    }
}

/// What the light shafts cost with three of the eight lights casting, so
/// the march reads their shadows. Run by hand, in release.
#[test]
#[ignore]
fn what_shafts_through_casting_lights_cost() {
    let on = Shadows::default();
    for _ in 0..6 {
        for (name, casting) in [("shafts, none casting", 0), ("shafts, 3 casting", 3)] {
            run_through(
                name,
                8,
                casting,
                false,
                on,
                Post {
                    shafts: LightShafts::HAZE,
                    ..Post::TEMPORAL
                },
                None,
                ScreenReflections::NONE,
                None,
            );
        }
    }
}

/// The scene's shapes, each its shape, place, turn, half extents and color.
fn shapes() -> Vec<(Shape, Vec3, Quat, Vec3, [f32; 3])> {
    let mut out = vec![(
        Shape::Plane,
        Vec3::ZERO,
        Quat::IDENTITY,
        vec3(30.0, 1.0, 30.0),
        [0.6, 0.6, 0.6],
    )];
    for i in 0..400 {
        let (x, z) = ((i % 20) as f32 * 2.0 - 19.0, (i / 20) as f32 * 2.0 - 19.0);
        let shape = if i % 3 == 0 {
            Shape::Sphere
        } else {
            Shape::Cube
        };
        let h = 0.3 + (i % 7) as f32 * 0.15;
        out.push((
            shape,
            vec3(x, h, z),
            Quat::from_axis_angle(vec3(0.0, 1.0, 0.0), i as f32 * 0.37),
            vec3(0.4, h, 0.4),
            [0.3 + (i % 5) as f32 * 0.1, 0.5, 0.7],
        ));
    }
    out
}

#[test]
#[ignore]
fn what_probes_cost() {
    let mesh = |s: Shape| {
        let (v, i) = s.geometry();
        let i: Vec<u32> = i.into_iter().map(u32::from).collect();
        SceneMesh::new(v, &[], &i)
    };
    let meshes = [Shape::Plane, Shape::Cube, Shape::Sphere].map(|s| (s, mesh(s)));
    let placed: Vec<(&SceneMesh, Mat4, [f32; 3])> = shapes()
        .into_iter()
        .map(|(shape, at, turn, half, color)| {
            let m = &meshes.iter().find(|(s, _)| *s == shape).expect("a mesh").1;
            let place = Mat4::from_translation(at)
                .mul(&turn.to_mat4())
                .mul(&Mat4::from_scale(half));
            (m, place, color)
        })
        .collect();
    let t = Instant::now();
    let world = BakeScene::tinted(placed.iter().map(|(m, p, c)| (*m, *p, *c)));
    println!(
        "world: {} triangles in {:.1} ms",
        world.triangles(),
        t.elapsed().as_secs_f64() * 1e3
    );
    let f = frame(0.0, 0, 0, false, Shadows::default(), Post::NONE);
    let light = ProbeLight::of(&f.lighting, &f.lighting.sky_environment());
    let mut probes = Probes::new([16, 8, 16], 1.0, 3);
    probes.follow([0.0, 2.0, 0.0]);
    let (mut calls, mut traced) = (0, 0);
    let t = Instant::now();
    loop {
        let n = probes.trace(&world, &light, 512);
        if n == 0 {
            break;
        }
        calls += 1;
        traced += n;
    }
    let total = t.elapsed().as_secs_f64() * 1e3;
    println!(
        "settled: {traced} probe traces in {calls} calls of 512, {total:.0} ms, {:.2} ms a call",
        total / f64::from(calls)
    );
    // Traced on the device, a batch of 512 a frame, each frame (drawing
    // nothing else) waited on: against the frames of the settled probes and
    // of those traced on the CPU.
    if let Some(mut gpu) = MetalBackend::try_new() {
        let traced = Arc::new(TracedWorld::new(&world).expect("a world"));
        let mut on_device = Probes::new([16, 8, 16], 1.0, 3);
        on_device.follow([0.0, 2.0, 0.0]);
        viso_render::scene3d::link_for(&gpu);
        let mut r = Renderer::new(&mut gpu, TextureFormat::Bgra8Unorm);
        r.set_surface_size([W as f32, H as f32], 1.0);
        let target = gpu.create_texture(&TextureDesc {
            width: W,
            height: H,
            format: TextureFormat::Bgra8Unorm,
            render_target: true,
            label: "cost",
        });
        let rect = Rect {
            x: 0.0,
            y: 0.0,
            w: W as f32,
            h: H as f32,
        };
        let (mut cpu, mut tracing, mut still) = (Vec::new(), Vec::new(), Vec::new());
        let on_cpu = probes.grid();
        for k in 1..400u64 {
            let n = if cpu.len() < 40 {
                usize::MAX
            } else {
                on_device.trace_on_device(&traced, &light, 512)
            };
            // Nothing drawn but the probes' passes.
            let mut f = SceneFrame::new();
            f.probes = Some(if n == usize::MAX {
                Arc::clone(&on_cpu)
            } else {
                on_device.grid()
            });
            let t = Instant::now();
            r.swap_scene(SceneSlot(0), &mut f);
            r.upload(
                &mut gpu,
                &[Primitive::Scene(SceneDraw {
                    rect,
                    slot: SceneSlot(0),
                    revision: k,
                    mask: None,
                })],
            );
            r.render_to_texture(&mut gpu, target, [0.0, 0.0, 0.0, 1.0], [W as f32, H as f32]);
            let _ = gpu.read_texture(target);
            let ms = t.elapsed().as_secs_f64() * 1e3;
            if n == usize::MAX {
                cpu.push(ms);
            } else if n > 0 {
                tracing.push(ms);
            } else {
                still.push(ms);
                if still.len() == 40 {
                    break;
                }
            }
        }
        let median = |v: &mut Vec<f64>| {
            v.sort_by(f64::total_cmp);
            v[v.len() / 2]
        };
        println!(
            "on the device: {} frames of 512 probes, {:.2} ms a frame against {:.2} settled, \
             {:.2} traced on the CPU",
            tracing.len(),
            median(&mut tracing),
            median(&mut still),
            median(&mut cpu)
        );
    }
    // The same world as a voxel clipmap: built, settled through, and kept
    // as one shape moves.
    let mut voxels = VoxelScene::new(0.25, 64, 3);
    let listed = |moved: f32| {
        placed.iter().enumerate().map(move |(i, (m, p, c))| {
            let p = if i == 210 {
                Mat4::from_translation(vec3(moved, 0.0, 0.0)).mul(p)
            } else {
                *p
            };
            (i as u64, *m, p, *c)
        })
    };
    let t = Instant::now();
    voxels.update([0.0, 2.0, 0.0], listed(0.0));
    println!(
        "voxels: {} bricks in {:.1} ms",
        voxels.bricks_voxelized(),
        t.elapsed().as_secs_f64() * 1e3
    );
    let mut by_voxels = Probes::new([16, 8, 16], 1.0, 3);
    by_voxels.follow([0.0, 2.0, 0.0]);
    let (mut calls, mut traced) = (0, 0);
    let t = Instant::now();
    loop {
        let n = by_voxels.trace(&voxels, &light, 512);
        if n == 0 {
            break;
        }
        calls += 1;
        traced += n;
    }
    let total = t.elapsed().as_secs_f64() * 1e3;
    println!(
        "settled through voxels: {traced} probe traces in {calls} calls of 512, {total:.0} ms, \
         {:.2} ms a call",
        total / f64::from(calls)
    );
    let mut worst = 0.0f64;
    for k in 1..=20 {
        let t = Instant::now();
        let changed = voxels
            .update([0.0, 2.0, 0.0], listed(k as f32 * 0.1))
            .to_vec();
        for (lo, hi) in changed {
            by_voxels.touch(lo, hi);
        }
        worst = worst.max(t.elapsed().as_secs_f64() * 1e3);
    }
    println!(
        "a shape moving: {} bricks, at most {worst:.2} ms an update",
        voxels.bricks_voxelized()
    );
    let grid = probes.grid();
    let on = Shadows::default();
    for _ in 0..4 {
        run_through(
            "no probes",
            0,
            0,
            false,
            on,
            Post::NONE,
            None,
            ScreenReflections::NONE,
            None,
        );
        run_through(
            "probes, 3 cascades",
            0,
            0,
            false,
            on,
            Post::NONE,
            Some(Arc::clone(&grid)),
            ScreenReflections::NONE,
            None,
        );
    }
}

#[test]
#[ignore]
fn what_reflections_cost() {
    let on = Shadows::default();
    for _ in 0..6 {
        for (name, mirrors) in [
            ("glossy floor", ScreenReflections::NONE),
            ("glossy floor + reflections", ScreenReflections::ON),
            (
                "glossy floor + 48-step reflections",
                ScreenReflections {
                    steps: 48,
                    ..ScreenReflections::ON
                },
            ),
        ] {
            // The floor is glossy alike in each, reflecting or not.
            let mirrors = if mirrors.on() {
                mirrors
            } else {
                ScreenReflections {
                    reach: 0.0,
                    ..ScreenReflections::NONE
                }
            };
            run_through(name, 8, 0, false, on, Post::TEMPORAL, None, mirrors, None);
        }
    }
}

#[test]
#[ignore]
fn what_water_costs() {
    let on = Shadows::default();
    let low = |w: Water| Water { level: 0.6, ..w };
    for _ in 0..6 {
        for (name, water) in [
            ("no water", None),
            (
                "calm water, sky only",
                Some(low(Water {
                    reflection_steps: 0,
                    ..Water::CALM
                })),
            ),
            (
                "calm water, no caustics",
                Some(low(Water {
                    caustics: 0.0,
                    ..Water::CALM
                })),
            ),
            ("calm water", Some(low(Water::CALM))),
            ("ocean", Some(low(Water::OCEAN))),
        ] {
            run_through(
                name,
                8,
                0,
                false,
                on,
                Post::TEMPORAL,
                None,
                ScreenReflections::NONE,
                water,
            );
        }
    }
}

#[test]
#[ignore]
fn what_grass_costs() {
    let on = Shadows::default();
    let field = Arc::new(GrassField::meadow([-200.0, -200.0], [400.0, 400.0], 0.0));
    for _ in 0..6 {
        for (name, grass) in [
            ("no grass", None),
            ("meadow", Some(Grass::new(field.clone()))),
            (
                "sparse meadow",
                Some(Grass {
                    density: 64.0,
                    ..Grass::new(field.clone())
                }),
            ),
        ] {
            run_through_with(
                name,
                8,
                0,
                false,
                on,
                Post::TEMPORAL,
                None,
                ScreenReflections::NONE,
                None,
                grass,
                &[],
                None,
            );
        }
    }
}

/// What lighting the air froxel by froxel costs against the march, with
/// more lights and volumes. Run by hand, in release.
#[test]
#[ignore]
fn what_froxels_cost() {
    let on = Shadows::default();
    let smoke = [
        FogVolume::smoke(vec3(-6.0, 3.0, 0.0), vec3(5.0, 3.0, 5.0)),
        FogVolume::mist(vec3(6.0, 1.0, 4.0), vec3(8.0, 1.0, 8.0)),
    ];
    for _ in 0..6 {
        for (name, lights, froxels, volumes) in [
            ("march, 8 lights", 8, false, &[][..]),
            ("froxels, 8 lights", 8, true, &[][..]),
            ("march, 8 lights + smoke", 8, false, &smoke[..]),
            ("froxels, 8 lights + smoke", 8, true, &smoke[..]),
            ("march, 32 lights + smoke", 32, false, &smoke[..]),
            ("froxels, 32 lights + smoke", 32, true, &smoke[..]),
        ] {
            let post = Post {
                shafts: LightShafts {
                    froxels,
                    ..LightShafts::HAZE
                },
                ..Post::TEMPORAL
            };
            run_through_with(
                name,
                lights,
                0,
                false,
                on,
                post,
                None,
                ScreenReflections::NONE,
                None,
                None,
                volumes,
                None,
            );
        }
    }
}

#[test]
#[ignore]
fn what_smoke_costs() {
    let on = Shadows::default();
    let post = Post {
        shafts: LightShafts::HAZE,
        ..Post::TEMPORAL
    };
    let smoke = [
        FogVolume::smoke(vec3(-6.0, 3.0, 0.0), vec3(5.0, 3.0, 5.0)),
        FogVolume::mist(vec3(6.0, 1.0, 4.0), vec3(8.0, 1.0, 8.0)),
    ];
    for _ in 0..6 {
        for (name, volumes) in [("shafts", &[][..]), ("shafts + smoke + mist", &smoke[..])] {
            run_through_with(
                name,
                8,
                0,
                false,
                on,
                post,
                None,
                ScreenReflections::NONE,
                None,
                None,
                volumes,
                None,
            );
        }
    }
}

#[test]
#[ignore]
fn what_car_paint_costs() {
    let on = Shadows::default();
    let flaked = Material {
        flakes: 0.5,
        flake_density: 4096.0,
        ..Material::car_paint([0.5, 0.05, 0.03])
    };
    for _ in 0..6 {
        for (name, floor) in [
            ("plain floor", Material::default()),
            ("clear coat floor", Material::car_paint([0.5, 0.05, 0.03])),
            ("flaked floor", flaked),
        ] {
            run_through_with(
                name,
                8,
                0,
                false,
                on,
                Post::TEMPORAL,
                None,
                ScreenReflections::NONE,
                None,
                None,
                &[],
                Some(Floor::Of(floor)),
            );
        }
    }
}

/// Bricks 256 texels across: their color, and a normal map whose alpha
/// sinks the mortar.
fn bricks() -> MaterialMaps {
    let n = 256u32;
    let (mut color, mut normal) = (Vec::new(), Vec::new());
    for y in 0..n {
        for x in 0..n {
            let row = y / 32;
            let bx = (x + (row % 2) * 32) % 64;
            let mortar = y % 32 < 3 || bx < 3;
            color.extend(if mortar {
                [150, 150, 140, 255]
            } else {
                [140, 60, 45, 255]
            });
            normal.extend([128, 128, 255, if mortar { 0 } else { 255 }]);
        }
    }
    MaterialMaps {
        color: Some(ModelImage::mipped(n, n, color, ImageKind::Color)),
        normal: Some(ModelImage::mipped(n, n, normal, ImageKind::Normal)),
        ..MaterialMaps::default()
    }
}

#[test]
#[ignore]
fn what_sheen_and_parallax_cost() {
    let on = Shadows::default();
    let velvet = Material {
        base_color: LinearStraight::new(0.2, 0.02, 0.05, 1.0),
        sheen: [0.8, 0.3, 0.4],
        sheen_roughness: 0.4,
        ..Material::default()
    };
    let deep = Material {
        parallax: 0.05,
        ..Material::default()
    };
    for _ in 0..6 {
        for (name, floor) in [
            ("plain floor", Floor::Of(Material::default())),
            ("velvet floor", Floor::Of(velvet)),
            (
                "brick floor",
                Floor::Mapped(Material::default(), Box::new(bricks())),
            ),
            (
                "parallax brick floor",
                Floor::Mapped(deep, Box::new(bricks())),
            ),
        ] {
            run_through_with(
                name,
                8,
                0,
                false,
                on,
                Post::TEMPORAL,
                None,
                ScreenReflections::NONE,
                None,
                None,
                &[],
                Some(floor),
            );
        }
    }
}

#[test]
#[ignore]
fn what_terrain_and_interiors_cost() {
    let on = Shadows::default();
    for _ in 0..6 {
        for (name, floor) in [
            ("plain floor", Floor::Of(Material::default())),
            ("terrain floor", Floor::Terrain(0.0, false)),
            ("raised terrain floor", Floor::Terrain(0.1, false)),
            ("raised terrain with cliffs", Floor::Terrain(0.1, true)),
            ("interior floor", Floor::Interior(false)),
            ("furnished interior floor", Floor::Interior(true)),
        ] {
            run_through_with(
                name,
                8,
                0,
                false,
                on,
                Post::TEMPORAL,
                None,
                ScreenReflections::NONE,
                None,
                None,
                &[],
                Some(floor),
            );
        }
    }
}

#[test]
#[ignore]
fn what_skies_cost() {
    let on = Shadows::default();
    let night = Sky {
        sun: vec3(0.3, -0.3, -1.0),
        ..Sky::default()
    };
    for _ in 0..6 {
        for (name, floor) in [
            ("day sky", Floor::Sky(Sky::default())),
            ("night sky", Floor::Sky(night)),
            (
                "starry night",
                Floor::Sky(Sky {
                    stars: 1.0,
                    ..night
                }),
            ),
            ("photographed dome", Floor::Dome(Dome::default())),
            (
                "blurred dome",
                Floor::Dome(Dome {
                    blur: 0.4,
                    ..Dome::default()
                }),
            ),
        ] {
            run_through_with(
                name,
                8,
                0,
                false,
                on,
                Post::TEMPORAL,
                None,
                ScreenReflections::NONE,
                None,
                None,
                &[],
                Some(floor),
            );
        }
    }
}

#[test]
#[ignore]
fn what_glass_costs() {
    let on = Shadows::default();
    for _ in 0..6 {
        for (name, floor) in [
            ("plain floor", Floor::Of(Material::default())),
            ("glass floor", Floor::Of(Material::glass([0.8, 0.9, 1.0]))),
            ("river floor", Floor::River),
            (
                "thick rough glass floor",
                Floor::Of(Material {
                    thickness: 0.5,
                    roughness: 0.4,
                    ..Material::glass([0.8, 0.9, 1.0])
                }),
            ),
            (
                "frosted glass floor",
                Floor::Of(Material {
                    roughness: 1.0,
                    ..Material::glass([0.8, 0.9, 1.0])
                }),
            ),
        ] {
            run_through_with(
                name,
                8,
                0,
                false,
                on,
                Post::TEMPORAL,
                None,
                ScreenReflections::NONE,
                None,
                None,
                &[],
                Some(floor),
            );
        }
        // With the screen's reflections, glass marching its own.
        for (name, floor) in [
            ("plain floor, reflections", Material::default()),
            ("glass floor, reflections", Material::glass([0.8, 0.9, 1.0])),
        ] {
            run_through_with(
                name,
                8,
                0,
                false,
                on,
                Post::TEMPORAL,
                None,
                ScreenReflections::ON,
                None,
                None,
                &[],
                Some(Floor::Of(floor)),
            );
        }
        // Under casting lights, each one texel of its view on the glass.
        for (name, floor) in [
            ("plain floor, 3 casting", Material::default()),
            ("glass floor, 3 casting", Material::glass([0.8, 0.9, 1.0])),
        ] {
            run_through_with(
                name,
                8,
                3,
                false,
                on,
                Post::TEMPORAL,
                None,
                ScreenReflections::NONE,
                None,
                None,
                &[],
                Some(Floor::Of(floor)),
            );
        }
    }
}

#[test]
#[ignore]
fn what_swaying_costs() {
    let on = Shadows::default();
    for _ in 0..6 {
        for (name, swaying) in [("still forest", false), ("swaying forest", true)] {
            run_through_with(
                name,
                8,
                0,
                false,
                on,
                Post::TEMPORAL,
                None,
                ScreenReflections::NONE,
                None,
                None,
                &[],
                Some(Floor::Forest(swaying)),
            );
        }
    }
}

#[test]
#[ignore]
fn what_decals_cost() {
    let on = Shadows::default();
    for _ in 0..6 {
        for (name, floor) in [
            ("no decals", None),
            ("64 decals", Some(Floor::Decals(64))),
            ("256 decals", Some(Floor::Decals(256))),
        ] {
            run_through_with(
                name,
                8,
                0,
                false,
                on,
                Post::TEMPORAL,
                None,
                ScreenReflections::NONE,
                None,
                None,
                &[],
                floor,
            );
        }
    }
}

#[test]
#[ignore]
fn what_lines_cost() {
    let on = Shadows::default();
    for _ in 0..6 {
        for (name, floor) in [
            ("no lines", None),
            ("200 lines and gizmos", Some(Floor::Lines(200))),
            ("2000 lines and gizmos", Some(Floor::Lines(2000))),
        ] {
            run_through_with(
                name,
                8,
                0,
                false,
                on,
                Post::TEMPORAL,
                None,
                ScreenReflections::NONE,
                None,
                None,
                &[],
                floor,
            );
        }
    }
}

#[test]
#[ignore]
fn what_material_hooks_cost() {
    let on = Shadows::default();
    for _ in 0..6 {
        for (name, floor) in [
            ("plain floor", Floor::Hooked(false)),
            ("hooked floor", Floor::Hooked(true)),
        ] {
            run_through_with(
                name,
                8,
                0,
                false,
                on,
                Post::TEMPORAL,
                None,
                ScreenReflections::NONE,
                None,
                None,
                &[],
                Some(floor),
            );
        }
    }
}

#[test]
#[ignore]
fn what_particles_cost() {
    let on = Shadows::default();
    for _ in 0..6 {
        for (name, floor) in [
            ("no particles", None),
            ("48 emitters", Some(Floor::Particles(0))),
            ("48 emitters, 20k dust", Some(Floor::Particles(20_000))),
        ] {
            run_through_with(
                name,
                8,
                0,
                false,
                on,
                Post::TEMPORAL,
                None,
                ScreenReflections::NONE,
                None,
                None,
                &[],
                floor,
            );
        }
    }
}

/// A grid of `n` × `n` cells a side, with `targets` morph targets each
/// raising it in a ripple of its own, the node's weights at rest zero.
fn morphing_grid(n: u32, targets: usize) -> ModelAsset {
    let mut p = ModelPrimitive::default();
    for y in 0..=n {
        for x in 0..=n {
            let (u, v) = (x as f32 / n as f32, y as f32 / n as f32);
            p.positions.push([u * 2.0 - 1.0, 0.0, v * 2.0 - 1.0]);
            p.normals.push([0.0, 1.0, 0.0]);
            p.uvs.push([u, v]);
        }
    }
    for y in 0..n {
        for x in 0..n {
            let i = y * (n + 1) + x;
            p.indices
                .extend([i, i + n + 1, i + 1, i + 1, i + n + 1, i + n + 2]);
        }
    }
    p.bounds = ([-1.0, 0.0, -1.0], [1.0, 0.0, 1.0]);
    for t in 0..targets {
        let k = 3.0 + t as f32 * 2.0;
        p.targets.push(MorphTarget {
            positions: p
                .positions
                .iter()
                .map(|q| [0.0, 0.2 * (q[0] * k).sin() * (q[2] * k).cos(), 0.0])
                .collect(),
            normals: p
                .positions
                .iter()
                .map(|q| [-0.2 * (q[0] * k).cos(), 0.0, 0.2 * (q[2] * k).sin()])
                .collect(),
        });
    }
    ModelAsset {
        rig: Arc::new(ModelRig {
            nodes: vec![ModelNode {
                name: "grid".into(),
                parent: None,
                children: Vec::new(),
                rest: Trs::default(),
                mesh: Some(0),
                skin: None,
            }],
            roots: vec![0],
            order: vec![0],
            mesh_bounds: vec![p.bounds],
            morphs: vec![NodeMorph {
                node: 0,
                weights: vec![0.0; targets],
            }],
            ..ModelRig::default()
        }),
        meshes: vec![ModelMesh {
            name: "grid".into(),
            primitives: vec![p],
        }],
        materials: Vec::new(),
        textures: Vec::new(),
        images: Vec::new(),
        lights: Vec::new(),
        far: None,
    }
}

/// What morphing costs: `count` grids of 64 × 64 cells, each mixing four
/// targets by weights that change every frame, over the usual scene.
#[test]
#[ignore]
fn what_morphs_cost() {
    let Some(mut gpu) = MetalBackend::try_new() else {
        return;
    };
    let asset = morphing_grid(64, 4);
    for _ in 0..6 {
        for count in [0u32, 16, 64] {
            viso_render::scene3d::link_for(&gpu);
            let mut r = Renderer::new(&mut gpu, TextureFormat::Bgra8Unorm);
            r.set_surface_size([W as f32, H as f32], 1.0);
            let target = gpu.create_texture(&TextureDesc {
                width: W,
                height: H,
                format: TextureFormat::Bgra8Unorm,
                render_target: true,
                label: "cost",
            });
            let model = r.create_scene_model(&mut gpu, &asset);
            let rig = asset.rig.clone();
            let mut pose = rig.rest_pose();
            let slot = SceneSlot(0);
            let rect = Rect {
                x: 0.0,
                y: 0.0,
                w: W as f32,
                h: H as f32,
            };
            let mut fill = 0.0;
            let mut start = Instant::now();
            for f in 0..FRAMES + 10 {
                if f == 10 {
                    let _ = gpu.read_texture(target);
                    fill = 0.0;
                    start = Instant::now();
                }
                let mut next = frame(f as f32, 8, 0, false, Shadows::default(), Post::TEMPORAL);
                let t = f as f32 / 60.0;
                for k in 0..count {
                    for (i, w) in pose.weights[0].iter_mut().enumerate() {
                        *w = (t * (1.0 + i as f32 * 0.3) + k as f32).sin() * 0.5 + 0.5;
                    }
                    let (x, z) = ((k % 8) as f32 * 4.0 - 14.0, (k / 8) as f32 * 4.0 - 14.0);
                    let at = Mat4::from_translation(vec3(x, 1.5, z));
                    next.push_model(&model, &pose, &at, LinearStraight::new(1.0, 1.0, 1.0, 1.0));
                }
                r.swap_scene(slot, &mut next);
                let t = Instant::now();
                r.upload(
                    &mut gpu,
                    &[Primitive::Scene(SceneDraw {
                        rect,
                        slot,
                        revision: u64::from(f) + 1,
                        mask: None,
                    })],
                );
                fill += t.elapsed().as_secs_f64();
                r.render_to_texture(&mut gpu, target, [0.0, 0.0, 0.0, 1.0], [W as f32, H as f32]);
            }
            let _ = gpu.read_texture(target);
            let total = start.elapsed().as_secs_f64();
            let name = format!("{count} morphing grids");
            println!(
                "{name:>30}: fill {:6.3} ms, frame {:6.3} ms",
                fill * 1e3 / f64::from(FRAMES),
                total * 1e3 / f64::from(FRAMES),
            );
            r.release_scene_model(&mut gpu, &model);
        }
    }
}

/// A city at street level: a grid of tall blocks along streets, a crowd of
/// spheres in every block's yard, the camera walking down a street and
/// turning; culled behind the blocks or not.
fn run_city(name: &str, culling: bool, render_scale: f32) {
    let Some(mut gpu) = MetalBackend::try_new() else {
        return;
    };
    viso_render::scene3d::link_for(&gpu);
    let mut r = Renderer::new(&mut gpu, TextureFormat::Bgra8Unorm);
    r.set_surface_size([W as f32, H as f32], 1.0);
    let target = gpu.create_texture(&TextureDesc {
        width: W,
        height: H,
        format: TextureFormat::Bgra8Unorm,
        render_target: true,
        label: "city",
    });
    let slot = SceneSlot(0);
    let rect = Rect {
        x: 0.0,
        y: 0.0,
        w: W as f32,
        h: H as f32,
    };
    let stone = r.create_scene_material(
        &mut gpu,
        &Material {
            roughness: 0.7,
            ..Material::default()
        },
    );
    let (mut fill, mut start) = (0.0, Instant::now());
    for f in 0..FRAMES + 10 {
        if f == 10 {
            let _ = gpu.read_texture(target);
            (fill, start) = (0.0, Instant::now());
        }
        let mut next = SceneFrame::new();
        let t = f as f32 / FRAMES as f32;
        let eye = vec3(0.0, 1.7, 60.0 - 50.0 * t);
        let turn = (t * 6.0).sin() * 0.6;
        next.camera = Camera {
            eye,
            target: eye + vec3(turn.sin(), 0.0, -turn.cos()),
            ..Camera::default()
        };
        next.post = Post::TEMPORAL;
        next.occlusion_culling = culling;
        next.render_scale = render_scale;
        let white = LinearStraight::new(1.0, 1.0, 1.0, 1.0);
        next.push_with(
            Shape::Plane,
            stone,
            instance(Vec3::ZERO, Quat::IDENTITY, vec3(80.0, 1.0, 80.0), white),
        );
        for bx in 0..16 {
            for bz in 0..16 {
                let (x, z) = (bx as f32 * 8.0 - 60.0, bz as f32 * 8.0 - 60.0);
                let h = 4.0 + ((bx * 7 + bz * 13) % 5) as f32 * 1.5;
                next.push_with(
                    Shape::Cube,
                    stone,
                    instance(
                        vec3(x, h, z),
                        Quat::IDENTITY,
                        vec3(2.5, h, 2.5),
                        LinearStraight::new(0.7, 0.65, 0.6, 1.0),
                    ),
                );
                // A crowd in the block's yard behind it.
                for k in 0..40 {
                    let (dx, dz) = ((k % 8) as f32 * 0.6 - 2.1, (k / 8) as f32 * 0.6 - 1.2);
                    next.push_with(
                        Shape::Sphere,
                        stone,
                        instance(
                            vec3(x + dx, 0.3, z + dz - 0.5),
                            Quat::IDENTITY,
                            vec3(0.25, 0.25, 0.25),
                            LinearStraight::new(0.8, 0.3, 0.2, 1.0),
                        ),
                    );
                }
            }
        }
        r.swap_scene(slot, &mut next);
        let t = Instant::now();
        r.upload(
            &mut gpu,
            &[Primitive::Scene(SceneDraw {
                rect,
                slot,
                revision: u64::from(f) + 1,
                mask: None,
            })],
        );
        fill += t.elapsed().as_secs_f64();
        r.render_to_texture(&mut gpu, target, [0.0, 0.0, 0.0, 1.0], [W as f32, H as f32]);
    }
    let _ = gpu.read_texture(target);
    let total = start.elapsed().as_secs_f64();
    let stats = r.take_scene_stats();
    let per = |n: u32| n / (FRAMES + 10);
    println!(
        "{name:>30}: fill {:6.3} ms, frame {:6.3} ms ({} instances, {} culled, {} occluded by {})",
        fill * 1e3 / f64::from(FRAMES),
        total * 1e3 / f64::from(FRAMES),
        per(stats.instances),
        per(stats.culled),
        per(stats.occluded),
        per(stats.occluders),
    );
}

#[test]
#[ignore]
fn what_occlusion_culling_saves() {
    for _ in 0..4 {
        run_city("city", false, 1.0);
        run_city("city, occlusion culled", true, 1.0);
    }
}

/// A field of fine spheres (8k triangles each) out to the horizon, the
/// camera walking through it; drawn whole or by levels within a pixel,
/// pushed each frame (`held` 0), a retained group (1) or a body set (2),
/// or each its impostor (3).
fn run_levels(name: &str, lod_pixels: f32, made: &[viso_render::scene3d::Simplified], held: u8) {
    let Some(mut gpu) = MetalBackend::try_new() else {
        return;
    };
    viso_render::scene3d::link_for(&gpu);
    let mut r = Renderer::new(&mut gpu, TextureFormat::Bgra8Unorm);
    r.set_surface_size([W as f32, H as f32], 1.0);
    let target = gpu.create_texture(&TextureDesc {
        width: W,
        height: H,
        format: TextureFormat::Bgra8Unorm,
        render_target: true,
        label: "levels",
    });
    let slot = SceneSlot(0);
    let rect = Rect {
        x: 0.0,
        y: 0.0,
        w: W as f32,
        h: H as f32,
    };
    let (vertices, indices) = fine_sphere(64);
    let ball = r.create_scene_mesh(&mut gpu, &vertices, &indices);
    assert!(r.set_scene_mesh_lods(&mut gpu, ball, made));
    let surface = Material {
        roughness: 0.6,
        ..Material::default()
    };
    let clay = r.create_scene_material(&mut gpu, &surface);
    // Held 3: every sphere its impostor; 4 to 6: pushed, a group, bodies
    // with the impostor past the levels.
    let (ball, clay) = if held >= 3 {
        let t = Instant::now();
        let baked = viso_render::scene3d::bake_impostor(
            &vertices,
            &indices,
            &viso_render::scene3d::ImpostorLook::default(),
            12,
            64,
        )
        .unwrap();
        println!(
            "impostor baked in {:.1} ms",
            t.elapsed().as_secs_f64() * 1e3
        );
        let (quad, paint) = r.create_scene_impostor(&mut gpu, &baked, &surface).unwrap();
        if held == 3 {
            (quad, paint)
        } else {
            assert!(r.set_scene_mesh_impostor(ball, Some(quad)));
            (ball, clay)
        }
    } else {
        (ball, clay)
    };
    let held = if held > 3 { held - 4 } else { held };
    let placed: Vec<_> = (0..40)
        .flat_map(|x| (0..50).map(move |z| (x, z)))
        .map(|(x, z)| {
            instance(
                vec3(x as f32 * 4.0 - 78.0, 1.0, 40.0 - z as f32 * 4.0),
                Quat::IDENTITY,
                Vec3::ONE,
                LinearStraight::new(0.8, 0.5, 0.3, 1.0),
            )
        })
        .collect();
    let mut group = viso_render::scene3d::SceneGroup::new();
    let mut bodies = viso_render::scene3d::SceneBodies::new();
    for (key, &i) in placed.iter().enumerate() {
        group.push_with(ball, clay, i);
        // Clustered by cells of 8 by 8 metres, as a world's cells.
        let cell = (i.rows[0][3] / 8.0 + 20.0) as u32 * 64 + (i.rows[2][3] / 8.0 + 20.0) as u32;
        bodies.put(key as u32, ball, clay, cell, i);
    }
    let group = Arc::new(group);
    let (mut fill, mut start) = (0.0, Instant::now());
    for f in 0..FRAMES + 10 {
        if f == 10 {
            let _ = gpu.read_texture(target);
            (fill, start) = (0.0, Instant::now());
        }
        let mut next = SceneFrame::new();
        let t = f as f32 / FRAMES as f32;
        let eye = vec3(0.0, 2.0, 40.0 - 30.0 * t);
        next.camera = Camera {
            eye,
            target: eye + vec3((t * 4.0).sin() * 0.4, -0.1, -1.0),
            ..Camera::default()
        };
        next.post = Post::TEMPORAL;
        next.lod_pixels = lod_pixels;
        let white = LinearStraight::new(1.0, 1.0, 1.0, 1.0);
        next.push_with(
            Shape::Plane,
            clay,
            instance(Vec3::ZERO, Quat::IDENTITY, vec3(200.0, 1.0, 200.0), white),
        );
        match held {
            0 | 3 => {
                for &i in &placed {
                    next.push_with(ball, clay, i);
                }
            }
            1 => next.push_group(&group),
            _ => next.push_bodies(&mut bodies),
        }
        r.swap_scene(slot, &mut next);
        let t = Instant::now();
        r.upload(
            &mut gpu,
            &[Primitive::Scene(SceneDraw {
                rect,
                slot,
                revision: u64::from(f) + 1,
                mask: None,
            })],
        );
        fill += t.elapsed().as_secs_f64();
        r.render_to_texture(&mut gpu, target, [0.0, 0.0, 0.0, 1.0], [W as f32, H as f32]);
    }
    let _ = gpu.read_texture(target);
    let total = start.elapsed().as_secs_f64();
    let stats = r.take_scene_stats();
    let per = |n: u32| n / (FRAMES + 10);
    println!(
        "{name:>30}: fill {:6.3} ms, frame {:6.3} ms ({} instances, {} simpler, {} crossfading)",
        fill * 1e3 / f64::from(FRAMES),
        total * 1e3 / f64::from(FRAMES),
        per(stats.instances),
        per(stats.simpler),
        per(stats.crossfading),
    );
}

/// A sphere of `rings` rings and twice as many columns, unit radius.
fn fine_sphere(rings: u32) -> (Vec<viso_render::scene3d::SceneVertex>, Vec<u32>) {
    let cols = rings * 2;
    let mut vertices = Vec::new();
    for i in 0..=rings {
        let phi = core::f32::consts::PI * i as f32 / rings as f32;
        for j in 0..=cols {
            let theta = core::f32::consts::TAU * j as f32 / cols as f32;
            let n = [phi.sin() * theta.cos(), phi.cos(), phi.sin() * theta.sin()];
            vertices.push(viso_render::scene3d::SceneVertex {
                position: n,
                normal: n,
                uv: [j as f32 / cols as f32, i as f32 / rings as f32],
                ..Default::default()
            });
        }
    }
    let mut indices = Vec::new();
    for i in 0..rings {
        for j in 0..cols {
            let a = i * (cols + 1) + j;
            let b = a + cols + 1;
            indices.extend([a, a + 1, b, a + 1, b + 1, b]);
        }
    }
    (vertices, indices)
}

#[test]
#[ignore]
fn what_mesh_levels_save() {
    let (vertices, indices) = fine_sphere(64);
    let positions: Vec<[f32; 3]> = vertices.iter().map(|v| v.position).collect();
    let t = Instant::now();
    let made = viso_render::scene3d::lods(&positions, &indices, 6);
    println!(
        "{} levels of {} triangles in {:.1} ms: {:?}",
        made.len(),
        indices.len() / 3,
        t.elapsed().as_secs_f64() * 1e3,
        made.iter()
            .map(|l| (l.indices.len() / 3, l.error))
            .collect::<Vec<_>>()
    );
    for _ in 0..4 {
        run_levels("2000 fine spheres, impostors", 0.0, &made, 3);
        for (held, how) in [(0, "pushed"), (1, "a group"), (2, "bodies")] {
            run_levels(&format!("2000 fine spheres {how}, whole"), 0.0, &made, held);
            run_levels(
                &format!("2000 fine spheres {how}, levels"),
                1.0,
                &made,
                held,
            );
            let name = format!("2000 fine spheres {how}, + impostor");
            run_levels(&name, 1.0, &made, held + 4);
        }
    }
}

#[test]
#[ignore]
fn what_rendering_scale_saves() {
    for _ in 0..4 {
        run_city("city", false, 1.0);
        run_city("city at 0.85", false, 0.85);
        run_city("city at 0.7", false, 0.7);
    }
}

/// `n` splats in a ball, as a capture's, orbited when `turning` (each
/// frame's view turned, its order sorted again), else seen from one place;
/// colored by the eye through harmonics of the third degree where `shaded`;
/// in the sun over a ground they cast onto where `cast`.
fn run_splats(name: &str, n: u32, turning: bool, shaded: bool, cast: bool) {
    let Some(mut gpu) = MetalBackend::try_new() else {
        return;
    };
    viso_render::scene3d::link_for(&gpu);
    let mut r = Renderer::new(&mut gpu, TextureFormat::Bgra8Unorm);
    r.set_surface_size([W as f32, H as f32], 1.0);
    let target = gpu.create_texture(&TextureDesc {
        width: W,
        height: H,
        format: TextureFormat::Bgra8Unorm,
        render_target: true,
        label: "splats",
    });
    let slot = SceneSlot(0);
    let rect = Rect {
        x: 0.0,
        y: 0.0,
        w: W as f32,
        h: H as f32,
    };
    let mut h = 0x9e37_79b9u32;
    let mut next = move || {
        h ^= h << 13;
        h ^= h >> 17;
        h ^= h << 5;
        h as f32 / u32::MAX as f32
    };
    let splats: Vec<viso_render::scene3d::Splat> = (0..n)
        .map(|_| {
            let d = vec3(next() * 2.0 - 1.0, next() * 2.0 - 1.0, next() * 2.0 - 1.0);
            let s = 0.01 + 0.03 * next();
            viso_render::scene3d::Splat {
                position: d.normalize() * (4.0 * next().cbrt()),
                scale: vec3(s, s * (0.3 + next()), s * 0.3),
                rotation: Quat::from_axis_angle(d.normalize(), next() * 6.0),
                color: LinearStraight::new(next(), next(), next(), 0.2 + 0.8 * next()),
            }
        })
        .collect();
    let harmonics = shaded
        .then(|| {
            let c: Vec<[f32; 3]> = (0..n as usize * 15)
                .map(|_| [next() - 0.5, next() - 0.5, next() - 0.5].map(|v| v * 0.4))
                .collect();
            viso_render::scene3d::SplatHarmonics::new(3, &c)
        })
        .flatten();
    let t = Instant::now();
    let cloud = r
        .create_scene_splats(
            &mut gpu,
            &viso_render::scene3d::Splats { splats, harmonics },
        )
        .unwrap();
    let made = t.elapsed().as_secs_f64();
    let (mut fill, mut start) = (0.0, Instant::now());
    for f in 0..FRAMES + 10 {
        if f == 10 {
            let _ = gpu.read_texture(target);
            (fill, start) = (0.0, Instant::now());
        }
        let mut frame = SceneFrame::new();
        let a = if turning { f as f32 * 0.02 } else { 0.0 };
        frame.camera = Camera {
            eye: vec3(a.sin() * 10.0, 2.0, a.cos() * 10.0),
            target: Vec3::ZERO,
            ..Camera::default()
        };
        frame.post = Post::TEMPORAL;
        if cast {
            frame.push(
                Shape::Plane,
                instance(
                    vec3(0.0, -4.0, 0.0),
                    Quat::IDENTITY,
                    vec3(20.0, 1.0, 20.0),
                    LinearStraight::new(0.8, 0.8, 0.8, 1.0),
                ),
            );
        } else {
            frame.lighting.shadows = Shadows::NONE;
        }
        let white = LinearStraight::new(1.0, 1.0, 1.0, 1.0);
        let place = instance(Vec3::ZERO, Quat::IDENTITY, Vec3::ONE, white);
        if cast {
            frame.push_splats_casting(cloud, place);
        } else {
            frame.push_splats(cloud, place);
        }
        r.swap_scene(slot, &mut frame);
        let t = Instant::now();
        r.upload(
            &mut gpu,
            &[Primitive::Scene(SceneDraw {
                rect,
                slot,
                revision: u64::from(f) + 1,
                mask: None,
            })],
        );
        fill += t.elapsed().as_secs_f64();
        r.render_to_texture(&mut gpu, target, [0.0, 0.0, 0.0, 1.0], [W as f32, H as f32]);
    }
    let _ = gpu.read_texture(target);
    let total = start.elapsed().as_secs_f64();
    let stats = r.take_scene_stats();
    let per = |n: u64| n / u64::from(FRAMES + 10);
    println!(
        "{name:>30}: made {:6.1} ms, fill {:6.3} ms, frame {:6.3} ms ({} splats, {} KB uploaded)",
        made * 1e3,
        fill * 1e3 / f64::from(FRAMES),
        total * 1e3 / f64::from(FRAMES),
        per(u64::from(stats.splats)),
        per(stats.uploaded) / 1024,
    );
}

#[test]
#[ignore]
fn what_splats_cost() {
    for _ in 0..3 {
        for n in [100_000, 1_000_000] {
            run_splats(
                &format!("{}k splats, still", n / 1000),
                n,
                false,
                false,
                false,
            );
            run_splats(
                &format!("{}k splats, orbited", n / 1000),
                n,
                true,
                false,
                false,
            );
            run_splats(
                &format!("{}k shaded, orbited", n / 1000),
                n,
                true,
                true,
                false,
            );
            run_splats(
                &format!("{}k casting, orbited", n / 1000),
                n,
                true,
                false,
                true,
            );
        }
    }
}

/// A retained group of 100k cubes over a wide field, the camera turning
/// above it: what its runs cost to cull and draw.
#[test]
#[ignore]
fn what_a_large_group_costs() {
    let Some(mut gpu) = MetalBackend::try_new() else {
        return;
    };
    viso_render::scene3d::link_for(&gpu);
    let mut r = Renderer::new(&mut gpu, TextureFormat::Bgra8Unorm);
    r.set_surface_size([W as f32, H as f32], 1.0);
    let target = gpu.create_texture(&TextureDesc {
        width: W,
        height: H,
        format: TextureFormat::Bgra8Unorm,
        render_target: true,
        label: "group",
    });
    let slot = SceneSlot(0);
    let rect = Rect {
        x: 0.0,
        y: 0.0,
        w: W as f32,
        h: H as f32,
    };
    let clay = r.create_scene_material(&mut gpu, &Material::default());
    let mut group = viso_render::scene3d::SceneGroup::new();
    for x in 0..250 {
        for z in 0..400 {
            group.push_with(
                Shape::Cube,
                clay,
                instance(
                    vec3(x as f32 * 2.0 - 250.0, 0.5, z as f32 * -2.0 + 20.0),
                    Quat::IDENTITY,
                    Vec3::splat(0.8),
                    LinearStraight::new(0.8, 0.5, 0.3, 1.0),
                ),
            );
        }
    }
    let group = Arc::new(group);
    // Its stand-in: a box a block of 10 × 10 cubes.
    let mut stand_in = viso_render::scene3d::SceneGroup::new();
    for x in 0..25 {
        for z in 0..40 {
            stand_in.push_with(
                Shape::Cube,
                clay,
                instance(
                    vec3(x as f32 * 20.0 - 241.0, 0.4, z as f32 * -20.0 + 11.0),
                    Quat::IDENTITY,
                    vec3(19.0, 0.8, 19.0),
                    LinearStraight::new(0.8, 0.5, 0.3, 1.0),
                ),
            );
        }
    }
    let stand_in = Arc::new(stand_in);
    for run in 0..4 {
        // Every other run crossfades half way into the stand-in.
        let crossfading = run % 2 == 1;
        let (mut fill, mut start) = (0.0, Instant::now());
        for f in 0..FRAMES + 10 {
            if f == 10 {
                let _ = gpu.read_texture(target);
                (fill, start) = (0.0, Instant::now());
            }
            let mut next = SceneFrame::new();
            let t = f as f32 / FRAMES as f32 * core::f32::consts::TAU;
            next.camera = Camera {
                eye: vec3(0.0, 12.0, 30.0),
                target: vec3(t.sin() * 40.0, 0.0, 30.0 - t.cos() * 40.0),
                ..Camera::default()
            };
            next.post = Post::TEMPORAL;
            if crossfading {
                let (near, far) = viso_render::scene3d::Dither::crossfade(0.5);
                next.push_group_dithered(&group, near);
                next.push_group_dithered(&stand_in, far);
            } else {
                next.push_group(&group);
            }
            r.swap_scene(slot, &mut next);
            let t = Instant::now();
            r.upload(
                &mut gpu,
                &[Primitive::Scene(SceneDraw {
                    rect,
                    slot,
                    revision: u64::from(f) + 1,
                    mask: None,
                })],
            );
            fill += t.elapsed().as_secs_f64();
            r.render_to_texture(&mut gpu, target, [0.0, 0.0, 0.0, 1.0], [W as f32, H as f32]);
        }
        let _ = gpu.read_texture(target);
        let total = start.elapsed().as_secs_f64();
        let stats = r.take_scene_stats();
        println!(
            "100k cubes in a group{}: fill {:6.3} ms, frame {:6.3} ms ({} draws, {} shadow draws)",
            if crossfading {
                ", crossfading into its stand-in"
            } else {
                ""
            },
            fill * 1e3 / f64::from(FRAMES),
            total * 1e3 / f64::from(FRAMES),
            stats.draws / (FRAMES + 10),
            stats.shadow_draws / (FRAMES + 10),
        );
    }
}

/// A city's street lights (`n` over 2 km square), pushed with each frame
/// or held as a static set, a ground and 400 shapes under them: the mean
/// fill and frame as the camera walks.
#[test]
#[ignore]
fn what_static_lights_save() {
    let Some(mut gpu) = MetalBackend::try_new() else {
        return;
    };
    let rect = Rect {
        x: 0.0,
        y: 0.0,
        w: W as f32,
        h: H as f32,
    };
    for n in [5_000usize, 20_000, 80_000] {
        let side = (n as f32).sqrt().ceil() as usize;
        let spacing = 2000.0 / side as f32;
        let lights: Vec<Light> = (0..n)
            .map(|k| {
                let (x, z) = ((k % side) as f32, (k / side) as f32);
                Light::point(
                    vec3(x * spacing - 1000.0, 4.0, z * spacing - 1000.0),
                    [1.0, 0.8, 0.5],
                    2.0 + (k % 5) as f32,
                    spacing * 1.5,
                )
            })
            .collect();
        let set = Arc::new(viso_render::scene3d::StaticLights::new(lights.clone()));
        for held in [false, true] {
            viso_render::scene3d::link_for(&gpu);
            let mut r = Renderer::new(&mut gpu, TextureFormat::Bgra8Unorm);
            r.set_surface_size([W as f32, H as f32], 1.0);
            let target = gpu.create_texture(&TextureDesc {
                width: W,
                height: H,
                format: TextureFormat::Bgra8Unorm,
                render_target: true,
                label: "lights",
            });
            let slot = SceneSlot(0);
            let (mut fill, mut start) = (0.0, Instant::now());
            for f in 0..FRAMES + 10 {
                if f == 10 {
                    let _ = gpu.read_texture(target);
                    (fill, start) = (0.0, Instant::now());
                }
                let mut next = frame(f as f32, 0, 0, false, Shadows::NONE, Post::NONE);
                let walk = f as f32 * 0.5;
                next.camera = Camera {
                    eye: vec3(walk, 2.0, 0.0),
                    target: vec3(walk + 30.0, 1.0, 8.0),
                    far: 2000.0,
                    ..Camera::default()
                };
                if held {
                    next.push_static_lights(&set);
                } else {
                    for l in &lights {
                        next.push_light(*l);
                    }
                }
                r.swap_scene(slot, &mut next);
                let t = Instant::now();
                r.upload(
                    &mut gpu,
                    &[Primitive::Scene(SceneDraw {
                        rect,
                        slot,
                        revision: u64::from(f) + 1,
                        mask: None,
                    })],
                );
                fill += t.elapsed().as_secs_f64();
                r.render_to_texture(&mut gpu, target, [0.0, 0.0, 0.0, 1.0], [W as f32, H as f32]);
            }
            let _ = gpu.read_texture(target);
            let total = start.elapsed().as_secs_f64();
            let stats = r.take_scene_stats();
            println!(
                "{n:>6} street lights {}: fill {:6.3} ms, frame {:6.3} ms ({} lit)",
                if held { "held static" } else { "pushed     " },
                fill * 1e3 / f64::from(FRAMES),
                total * 1e3 / f64::from(FRAMES),
                stats.lights / (FRAMES + 10),
            );
        }
    }
}

/// The 400 shapes under the sun with no shadow, its shadow maps, or each
/// shape's projected shadow: the mean fill and frame.
#[test]
#[ignore]
fn what_projected_shadows_cost() {
    let Some(mut gpu) = MetalBackend::try_new() else {
        return;
    };
    let rect = Rect {
        x: 0.0,
        y: 0.0,
        w: W as f32,
        h: H as f32,
    };
    for run in 0..8 {
        let tier = run % 4;
        viso_render::scene3d::link_for(&gpu);
        let mut r = Renderer::new(&mut gpu, TextureFormat::Bgra8Unorm);
        r.set_surface_size([W as f32, H as f32], 1.0);
        let target = gpu.create_texture(&TextureDesc {
            width: W,
            height: H,
            format: TextureFormat::Bgra8Unorm,
            render_target: true,
            label: "projected",
        });
        // Each caster's silhouette, baked on the first frame as it stands.
        let mut silhouettes: Vec<(MaterialId, SilhouettePlace)> = Vec::new();
        let mut baking = 0.0;
        let slot = SceneSlot(0);
        let (mut fill, mut start) = (0.0, Instant::now());
        for f in 0..FRAMES + 10 {
            if f == 10 {
                let _ = gpu.read_texture(target);
                (fill, start) = (0.0, Instant::now());
            }
            let shadows = if tier == 1 {
                Shadows::default()
            } else {
                Shadows::NONE
            };
            let mut next = frame(f as f32, 0, 0, false, shadows, Post::NONE);
            if tier >= 2 {
                let casters: Vec<(
                    viso_render::scene3d::MeshId,
                    viso_render::scene3d::SceneInstance,
                )> = next
                    .batches()
                    .filter(|(_, mesh, _)| *mesh != Shape::Plane.into())
                    .flat_map(|(_, mesh, all)| all.iter().map(move |i| (mesh, *i)))
                    .collect();
                for (k, (mesh, i)) in casters.into_iter().enumerate() {
                    if tier == 2 {
                        next.push_projected_shadow(mesh, &i, 0.0, 0.6);
                        continue;
                    }
                    if silhouettes.len() <= k {
                        let shape = Shape::ALL
                            .into_iter()
                            .find(|s| viso_render::scene3d::MeshId::from(*s) == mesh)
                            .expect("a built-in shape");
                        let t = Instant::now();
                        let toward = next.silhouette_toward(&i).expect("a sun from above");
                        let s = Silhouette::of_shape(shape, toward, 64, 0.3).expect("a silhouette");
                        baking += t.elapsed().as_secs_f64();
                        let m = r.create_scene_silhouette(&mut gpu, &s).expect("a material");
                        silhouettes.push((m, s.place));
                    }
                    let (m, place) = silhouettes[k];
                    next.push_silhouette_shadow(m, &place, &i, 0.0, 0.6);
                }
            }
            r.swap_scene(slot, &mut next);
            let t = Instant::now();
            r.upload(
                &mut gpu,
                &[Primitive::Scene(SceneDraw {
                    rect,
                    slot,
                    revision: u64::from(f) + 1,
                    mask: None,
                })],
            );
            fill += t.elapsed().as_secs_f64();
            r.render_to_texture(&mut gpu, target, [0.0, 0.0, 0.0, 1.0], [W as f32, H as f32]);
        }
        let _ = gpu.read_texture(target);
        let total = start.elapsed().as_secs_f64();
        println!(
            "400 shapes, {}: fill {:6.3} ms, frame {:6.3} ms{}",
            [
                "no shadows        ",
                "shadow maps       ",
                "projected shadows ",
                "silhouette shadows"
            ][tier],
            fill * 1e3 / f64::from(FRAMES),
            total * 1e3 / f64::from(FRAMES),
            if tier == 3 {
                format!(", {} baked in {:.1} ms", silhouettes.len(), baking * 1e3)
            } else {
                String::new()
            },
        );
    }
}

/// The scene seen from close by, its occlusion `ao`: prints the mean frame.
fn run_occlusion(name: &str, ao: AmbientOcclusion) {
    const W: u32 = 2560;
    const H: u32 = 1440;
    let Some(mut gpu) = MetalBackend::try_new() else {
        return;
    };
    viso_render::scene3d::link_for(&gpu);
    let mut r = Renderer::new(&mut gpu, TextureFormat::Bgra8Unorm);
    r.set_surface_size([W as f32, H as f32], 1.0);
    let target = gpu.create_texture(&TextureDesc {
        width: W,
        height: H,
        format: TextureFormat::Bgra8Unorm,
        render_target: true,
        label: "cost",
    });
    let slot = SceneSlot(0);
    let rect = Rect {
        x: 0.0,
        y: 0.0,
        w: W as f32,
        h: H as f32,
    };
    let mut start = Instant::now();
    for f in 0..FRAMES + 10 {
        if f == 10 {
            let _ = gpu.read_texture(target);
            start = Instant::now();
        }
        let mut next = frame(f as f32, 0, 0, false, Shadows::default(), Post::NONE);
        let a = 0.6 + f as f32 * 0.01;
        next.camera.eye = vec3(6.0 * a.cos(), 3.0, 6.0 * a.sin());
        next.lighting.occlusion = ao;
        r.swap_scene(slot, &mut next);
        r.upload(
            &mut gpu,
            &[Primitive::Scene(SceneDraw {
                rect,
                slot,
                revision: u64::from(f) + 1,
                mask: None,
            })],
        );
        r.render_to_texture(&mut gpu, target, [0.0, 0.0, 0.0, 1.0], [W as f32, H as f32]);
    }
    let _ = gpu.read_texture(target);
    let total = start.elapsed().as_secs_f64();
    println!(
        "{name:>30}: frame {:6.3} ms",
        total * 1e3 / f64::from(FRAMES)
    );
}

#[test]
#[ignore]
fn what_occlusion_costs() {
    for _ in 0..3 {
        run_occlusion("no occlusion", AmbientOcclusion::NONE);
        run_occlusion("occlusion, radius 0.5", AmbientOcclusion::default());
        for radius in [2.0, 8.0] {
            for quality in [AoQuality::Medium, AoQuality::High] {
                run_occlusion(
                    &format!("occlusion, radius {radius} {quality:?}"),
                    AmbientOcclusion {
                        radius,
                        quality,
                        ..AmbientOcclusion::default()
                    },
                );
            }
        }
    }
}

/// A headset's eyes about the frame's camera, 64 mm apart, each frustum
/// wider outward.
fn eyes(centre: Camera) -> [Camera; 2] {
    let forward = (centre.target - centre.eye).normalize();
    let across = forward.cross(centre.up).normalize() * 0.032;
    let (outer, inner, half) = (0.9, 0.75, 0.8);
    [(-1.0, -outer, inner), (1.0, -inner, outer)].map(|(side, left, right)| Camera {
        eye: centre.eye + across * side,
        target: centre.target + across * side,
        projection: viso_render::scene3d::Projection::Fov {
            left,
            right,
            down: -half,
            up: half,
        },
        ..centre
    })
}

/// Both eyes of `lights` lights, `casting` of them casting, drawn into the
/// layers of an array: an eye at a time, then both in one pass. Prints the
/// mean fill and the mean frame of the two eyes.
fn run_eyes(name: &str, lights: usize, casting: usize) {
    let Some(mut gpu) = MetalBackend::try_new() else {
        return;
    };
    let format = TextureFormat::Bgra8UnormSrgb;
    let array = gpu.create_texture_array(
        &TextureDesc {
            width: W,
            height: H,
            format,
            render_target: true,
            label: "eyes",
        },
        2,
    );
    let layers = [0, 1].map(|k| gpu.texture_layer(array, k));
    let slot = SceneSlot(0);
    let rect = Rect {
        x: 0.0,
        y: 0.0,
        w: W as f32,
        h: H as f32,
    };
    for at_once in [false, true] {
        viso_render::scene3d::link_for(&gpu);
        let mut r = Renderer::new(&mut gpu, format);
        r.set_surface_size([W as f32, H as f32], 1.0);
        let mut revision = 0;
        let mut fill = 0.0;
        let mut start = Instant::now();
        for f in 0..FRAMES + 10 {
            if f == 10 {
                let _ = gpu.read_texture(layers[0]);
                fill = 0.0;
                start = Instant::now();
            }
            let mut next = frame(
                f as f32,
                lights,
                casting,
                false,
                Shadows::default(),
                Post::NONE,
            );
            // Opaque, without the occlusion: drawn straight into the eyes.
            next.lighting.occlusion.strength = 0.0;
            next.background = LinearStraight::new(0.1, 0.2, 0.4, 1.0);
            let [left, right] = eyes(next.camera);
            let mut draw = |r: &mut Renderer, gpu: &mut MetalBackend, mut next: SceneFrame| {
                r.swap_scene(slot, &mut next);
                revision += 1;
                let t = Instant::now();
                r.upload(
                    gpu,
                    &[Primitive::Scene(SceneDraw {
                        rect,
                        slot,
                        revision,
                        mask: None,
                    })],
                );
                fill += t.elapsed().as_secs_f64();
            };
            if at_once {
                next.camera = left;
                next.stereo = Some(right);
                draw(&mut r, &mut gpu, next);
                assert!(r.render_views_to_texture(
                    &mut gpu,
                    array,
                    [0.0, 0.0, 0.0, 1.0],
                    [W as f32, H as f32]
                ));
            } else {
                for (eye, layer) in [left, right].into_iter().zip(layers) {
                    let mut one = next.clone();
                    one.camera = eye;
                    draw(&mut r, &mut gpu, one);
                    r.render_to_texture(
                        &mut gpu,
                        layer,
                        [0.0, 0.0, 0.0, 1.0],
                        [W as f32, H as f32],
                    );
                }
            }
        }
        let _ = gpu.read_texture(layers[0]);
        let total = start.elapsed().as_secs_f64();
        println!(
            "{name:>24} {}: fill {:6.3} ms, frame {:6.3} ms",
            if at_once {
                "at once     "
            } else {
                "eye at a time"
            },
            fill * 1e3 / f64::from(FRAMES),
            total * 1e3 / f64::from(FRAMES),
        );
    }
}

#[test]
#[ignore]
fn what_two_eyes_cost() {
    run_eyes("sun shadows", 0, 0);
    run_eyes("sun + 64 lights, 3 cast", 64, 3);
    run_eyes("sun + 256 lights, 16 cast", 256, 16);
}
