//! A material's hooks change what they are given and keep the engine's
//! lighting: its base color tinted, its fragments cut away (and the shadow
//! they cast with them), its roughness changed, its parameters set after it
//! is made; and each GPU device here draws a hooked material as the CPU
//! raster does.

#![cfg(not(target_arch = "wasm32"))]

mod devices;

use std::sync::Arc;

use devices::{Device, Draw, differing, on_devices};
use viso_dsl::frontend::{Origin, compile_file};
use viso_gpu::{CpuRaster, TextureDesc, TextureFormat};
use viso_math::{LinearStraight, Quat, Vec3, vec3};
use viso_render::scene3d::{
    Camera, Material, MaterialHooks, Post, Projection, SceneFrame, Shadows, Shape, SurfaceHooks,
    instance,
};
use viso_render::{Primitive, Rect, Renderer, SceneDraw, SceneSlot};

const W: u32 = 96;
const H: u32 = 64;
const SLOT: SceneSlot = SceneSlot(0);

/// Its base tinted, cut away past `cut` along `x`, rougher by `wear`.
const RUSTED: &str = r#"
shader Rusted {
    uniform tint: Vec3F32;
    uniform cut: F32;
    uniform wear: F32;

    fn albedo(world: Vec3F32, normal: Vec3F32, uv: Vec2F32, base: Vec4F32, tint: Vec3F32) -> Vec4F32 {
        return Vec4F32(base.rgb * tint, base.a);
    }

    fn clip(world: Vec3F32, uv: Vec2F32, cut: F32) -> Bool {
        return world.x > cut;
    }

    fn surface(world: Vec3F32, normal: Vec3F32, uv: Vec2F32, rm: Vec2F32, wear: F32) -> Vec2F32 {
        return Vec2F32(clamp(rm.x + wear, 0.0, 1.0), rm.y);
    }

    fragment() -> Vec4F32 {
        return Vec4F32(0.0, 0.0, 0.0, 0.0);
    }
}
"#;

fn rusted() -> Arc<SurfaceHooks> {
    let origin = Origin {
        package: "app".to_owned(),
        module: vec!["main".to_owned()],
        language: None,
        ..Default::default()
    };
    let compiled = compile_file(RUSTED, &origin);
    let errors: Vec<_> = compiled.errors().collect();
    assert!(errors.is_empty(), "{errors:?}");
    let program = compiled
        .shaders
        .into_iter()
        .find_map(|s| s.program)
        .expect("a program");
    Arc::new(SurfaceHooks::new(&program).unwrap_or_else(|e| panic!("{e:?}")))
}

/// What a scene draws.
struct Scene {
    /// The occluder's hooks, if any.
    hooks: Option<MaterialHooks>,
    /// Its parameters set again once drawn, and drawn once more.
    reset: Option<MaterialHooks>,
    /// Its roughness.
    roughness: f32,
}

/// Seen from straight above, orthographic, eight pixels a unit: a gray
/// ground, and over it at height 2 a white square two units across, the
/// sun high toward `+z` so its shadow falls two units toward `-z` (up the
/// view).
fn drawn<B: Device>(gpu: &mut B, scene: &Scene) -> Vec<u8> {
    viso_render::scene3d::link_for(gpu);
    let mut r = Renderer::new(gpu, TextureFormat::Bgra8Unorm);
    r.set_surface_size([W as f32, H as f32], 1.0);
    let target = gpu.create_texture(&TextureDesc {
        width: W,
        height: H,
        format: TextureFormat::Bgra8Unorm,
        render_target: true,
        label: "hooked",
    });
    let ground = r.create_scene_material(
        gpu,
        &Material {
            base_color: LinearStraight::new(0.5, 0.5, 0.5, 1.0),
            metallic: 0.0,
            roughness: 1.0,
            ..Material::default()
        },
    );
    let board = r.create_scene_material(
        gpu,
        &Material {
            base_color: LinearStraight::new(1.0, 1.0, 1.0, 1.0),
            metallic: 0.0,
            roughness: scene.roughness,
            ..Material::default()
        },
    );
    if let Some(h) = &scene.hooks {
        assert!(r.hook_scene_material(gpu, board, h));
    }
    let frame = |r: &mut Renderer, gpu: &mut B, revision| {
        let mut f = SceneFrame::new();
        f.camera = Camera {
            eye: vec3(0.0, 10.0, 0.0),
            target: Vec3::ZERO,
            up: vec3(0.0, 0.0, -1.0),
            projection: Projection::Orthographic { height: 8.0 },
            ..Camera::default()
        };
        f.background = LinearStraight::new(0.0, 0.0, 0.0, 1.0);
        f.lighting.direction = vec3(0.0, 1.0, 1.0).normalize();
        f.lighting.sky = [0.1; 3];
        f.lighting.ground = [0.1; 3];
        f.lighting.shadows = Shadows {
            softness: 0.0,
            ..Shadows::default()
        };
        f.post = Post::NONE;
        f.push_with(
            Shape::Plane,
            ground,
            instance(
                Vec3::ZERO,
                Quat::IDENTITY,
                vec3(6.0, 1.0, 4.0),
                LinearStraight::new(1.0, 1.0, 1.0, 1.0),
            ),
        );
        f.push_with(
            Shape::Plane,
            board,
            instance(
                vec3(0.0, 2.0, 0.0),
                Quat::IDENTITY,
                vec3(1.0, 1.0, 1.0),
                LinearStraight::new(1.0, 1.0, 1.0, 1.0),
            ),
        );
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
                revision,
                mask: None,
            })],
        );
        r.render_to_texture(gpu, target, [0.0, 0.0, 0.0, 1.0], [W as f32, H as f32]);
    };
    frame(&mut r, gpu, 1);
    if let Some(h) = &scene.reset {
        assert!(r.set_scene_material_params(gpu, board, h));
        frame(&mut r, gpu, 2);
    }
    gpu.read(target)
}

/// The BGRA of pixel `(x, y)`.
fn px(p: &[u8], x: u32, y: u32) -> [u8; 3] {
    let i = ((y * W + x) * 4) as usize;
    [p[i + 2], p[i + 1], p[i]]
}

fn sum(c: [u8; 3]) -> u32 {
    c.iter().map(|&v| u32::from(v)).sum()
}

fn hooks(tint: [f32; 3], cut: f32) -> MaterialHooks {
    MaterialHooks::new(rusted())
        .with("tint", &tint)
        .with("cut", &[cut])
        .with("wear", &[0.0])
}

const PLAIN: Scene = Scene {
    hooks: None,
    reset: None,
    roughness: 0.5,
};

#[test]
fn albedo_tints_the_base_and_the_lighting_stays() {
    let plain = drawn(&mut CpuRaster::new(), &PLAIN);
    let red = drawn(
        &mut CpuRaster::new(),
        &Scene {
            hooks: Some(hooks([1.0, 0.0, 0.0], 10.0)),
            ..PLAIN
        },
    );
    // The board's middle: about as bright in red (the tone curve weighs a
    // pure red a little apart), its green and blue gone.
    let (a, b) = (px(&plain, 48, 32), px(&red, 48, 32));
    assert!(a[0] > 100 && a[1] > 100, "{a:?}");
    assert!(
        b[0].abs_diff(a[0]) <= 12 && b[1] < 8 && b[2] < 8,
        "{a:?} {b:?}"
    );
    // The ground and the shadow unchanged.
    assert_eq!(px(&plain, 20, 50), px(&red, 20, 50));
    assert_eq!(px(&plain, 44, 16), px(&red, 44, 16));
}

#[test]
fn clip_cuts_the_surface_and_its_shadow() {
    let plain = drawn(&mut CpuRaster::new(), &PLAIN);
    let cut = drawn(
        &mut CpuRaster::new(),
        &Scene {
            hooks: Some(hooks([1.0; 3], 0.0)),
            ..PLAIN
        },
    );
    let lit_ground = sum(px(&plain, 20, 50));
    // Without the cut both halves shadow the ground toward `-z`; with it
    // only the left, and the right half of the board shows the ground.
    let (left, right) = (sum(px(&plain, 44, 16)), sum(px(&plain, 52, 16)));
    assert!(
        left + 40 < lit_ground && right + 40 < lit_ground,
        "{left} {right} {lit_ground}"
    );
    assert_eq!(sum(px(&cut, 44, 16)), left);
    assert_eq!(sum(px(&cut, 52, 16)), lit_ground);
    assert_eq!(px(&cut, 52, 32), px(&plain, 20, 50));
    assert_eq!(px(&cut, 44, 32), px(&plain, 44, 32));
}

#[test]
fn surface_roughens_and_parameters_set_later_hold() {
    let smooth = drawn(
        &mut CpuRaster::new(),
        &Scene {
            roughness: 0.2,
            ..PLAIN
        },
    );
    let rough = drawn(
        &mut CpuRaster::new(),
        &Scene {
            roughness: 0.9,
            ..PLAIN
        },
    );
    let worn = |wear: f32| hooks([1.0; 3], 10.0).with("wear", &[wear]);
    // Worn by the hook as far as made rough.
    let hooked = drawn(
        &mut CpuRaster::new(),
        &Scene {
            hooks: Some(worn(0.7)),
            roughness: 0.2,
            ..PLAIN
        },
    );
    assert!(differing(&smooth, &rough, 2) > 50);
    assert!(differing(&hooked, &rough, 1) == 0);
    // Set after it is made, the same.
    let later = drawn(
        &mut CpuRaster::new(),
        &Scene {
            hooks: Some(worn(0.0)),
            reset: Some(worn(0.7)),
            roughness: 0.2,
        },
    );
    assert!(differing(&later, &rough, 1) == 0);
}

struct Hooked;

impl Draw for Hooked {
    fn draw<B: Device>(&self, gpu: &mut B) -> Vec<u8> {
        let mut px = drawn(
            gpu,
            &Scene {
                hooks: Some(hooks([1.0, 0.3, 0.1], 0.0).with("wear", &[0.3])),
                ..PLAIN
            },
        );
        px.extend(drawn(gpu, &PLAIN));
        px
    }
}

#[test]
fn hooked_materials_draw_alike_on_every_device_here() {
    let cpu = Hooked.draw(&mut CpuRaster::new());
    for (device, px) in on_devices(&Hooked) {
        let off = differing(&cpu, &px, 6);
        assert!(
            off * 100 < (2 * W * H) as usize,
            "{off} pixels differ between the CPU raster and {device}"
        );
    }
}
