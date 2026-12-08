//! A lightmap baked on the device ([`TracedWorld::lightmap`]): a ground
//! under a box, its sun's shadow and its sky's occlusion, draws as the same
//! lightmap baked on the CPU does, on the CPU raster and each GPU device
//! here; and its still lamps baked there as the CPU bakes them.

mod devices;

use std::sync::Arc;

use devices::{Device, Draw, differing, on_devices};
use viso_gpu::{CpuRaster, TextureDesc, TextureFormat};
use viso_math::{LinearStraight, Mat4, Quat, Vec3, vec3};
use viso_render::scene3d::{
    BakeScene, Camera, LampBake, Light, Lightmap, MaterialId, OcclusionBake, SceneFrame,
    SceneGroup, SceneMesh, SceneVertex, Shadows, Shape, SunBake, TracedWorld, Unwrapped, instance,
};
use viso_render::{Primitive, Rect, Renderer, SceneDraw, SceneSlot};

const W: u32 = 128;
const H: u32 = 96;
const SLOT: SceneSlot = SceneSlot(0);

struct Scene {
    world: BakeScene,
    traced: Arc<TracedWorld>,
    ground: Unwrapped,
    block: SceneMesh,
    sun: SunBake,
    sky: OcclusionBake,
}

fn scene() -> Scene {
    let corner = |x: f32, z: f32| SceneVertex {
        position: [x, 0.0, z],
        normal: [0.0, 1.0, 0.0],
        uv: [0.0; 2],
        tangent: [1.0, 0.0, 0.0, 1.0],
    };
    let ground = SceneMesh::new(
        vec![
            corner(-3.0, -3.0),
            corner(3.0, -3.0),
            corner(-3.0, 3.0),
            corner(3.0, 3.0),
        ],
        &[[0.8, 0.8, 0.8, 1.0]; 4],
        &[0, 2, 1, 1, 2, 3],
    );
    let (vertices, indices) = Shape::Cube.geometry();
    let indices: Vec<u32> = indices.into_iter().map(u32::from).collect();
    let block = SceneMesh::new(vertices, &[[0.8, 0.8, 0.8, 1.0]], &indices);
    let block_at =
        Mat4::from_translation(vec3(0.0, 0.5, 0.0)).mul(&Mat4::from_scale(Vec3::splat(0.5)));
    let world = BakeScene::new([(&ground, Mat4::IDENTITY), (&block, block_at)]);
    let traced = Arc::new(TracedWorld::new(&world).expect("a world"));
    let toward = frame().lighting.direction;
    Scene {
        world,
        traced,
        ground: ground.unwrap(0.05, 256),
        block,
        sun: SunBake::new([toward.x, toward.y, toward.z]),
        sky: OcclusionBake {
            rays: 64,
            reach: 1.5,
        },
    }
}

fn frame() -> SceneFrame {
    let mut frame = SceneFrame::new();
    frame.camera = Camera {
        eye: vec3(0.0, 4.0, 6.0),
        target: Vec3::ZERO,
        ..Camera::default()
    };
    frame.background = LinearStraight::new(0.0, 0.0, 1.0, 1.0);
    frame.lighting.direction = vec3(-1.0, 1.2, 0.0);
    frame.lighting.shadows = Shadows::NONE;
    frame
}

/// The ground lit by `map` and the box on it, drawn on `gpu`.
fn drawn<B: Device>(gpu: &mut B, s: &Scene, map: &Lightmap) -> Vec<u8> {
    viso_render::scene3d::link_for(gpu);
    let mut r = Renderer::new(gpu, TextureFormat::Bgra8UnormSrgb);
    r.set_surface_size([W as f32, H as f32], 1.0);
    let target = gpu.create_texture(&TextureDesc {
        width: W,
        height: H,
        format: TextureFormat::Bgra8UnormSrgb,
        render_target: true,
        label: "baked",
    });
    let mut group = SceneGroup::new();
    let white = LinearStraight::new(1.0, 1.0, 1.0, 1.0);
    let ground = Arc::new(s.ground.mesh.clone().with_lightmap(map.clone()));
    group.push_mesh(
        &ground,
        MaterialId::LIT,
        instance(Vec3::ZERO, Quat::IDENTITY, Vec3::ONE, white),
    );
    group.push_mesh(
        &Arc::new(s.block.clone()),
        MaterialId::LIT,
        instance(vec3(0.0, 0.5, 0.0), Quat::IDENTITY, Vec3::splat(0.5), white),
    );
    let group = Arc::new(group);
    let mut f = frame();
    f.push_group(&group);
    r.swap_scene(SLOT, &mut f);
    let rect = Rect {
        x: 0.0,
        y: 0.0,
        w: W as f32,
        h: H as f32,
    };
    // A few frames: the first bakes, the rest draw over what it baked.
    for _ in 0..3 {
        r.upload(
            gpu,
            &[Primitive::Scene(SceneDraw {
                rect,
                slot: SLOT,
                revision: 1,
                mask: None,
            })],
        );
        r.render_to_texture(gpu, target, [0.0, 0.0, 0.0, 1.0], [W as f32, H as f32]);
    }
    gpu.read(target)
}

fn baked_on_cpu(s: &Scene) -> Lightmap {
    let size = s.ground.size;
    s.world
        .lightmap(
            &s.ground.mesh,
            Mat4::IDENTITY,
            size,
            Some(s.sun),
            Some(s.sky),
        )
        .expect("a lightmap")
}

fn baked_on_device(s: &Scene) -> Lightmap {
    s.traced
        .lightmap(
            &s.ground.mesh,
            Mat4::IDENTITY,
            s.ground.size,
            Some(s.sun),
            Some(s.sky),
        )
        .expect("a lightmap")
}

#[test]
fn a_lightmap_baked_on_the_device_draws_as_one_baked_on_the_cpu() {
    let s = scene();
    let cpu = drawn(&mut CpuRaster::new(), &s, &baked_on_cpu(&s));
    let device = drawn(&mut CpuRaster::new(), &s, &baked_on_device(&s));
    // Shadowed and occluded at all: unlike the ground all lit.
    let size = s.ground.size;
    let open = Lightmap::new(size[0], size[1], vec![255; (size[0] * size[1]) as usize]).unwrap();
    let plain = drawn(&mut CpuRaster::new(), &s, &open);
    assert!(differing(&plain, &device, 6) > 200);
    let off = differing(&cpu, &device, 2);
    assert!(off * 200 < (W * H) as usize, "{off} pixels apart");
}

/// A warm point lamp casting the box's shadow, a blue spot and a green
/// rectangle facing down, over the ground.
fn lamps() -> Vec<Light> {
    vec![
        Light::point(vec3(1.6, 0.8, 0.4), [1.0, 0.6, 0.3], 1.5, 4.0),
        Light::point(vec3(-1.5, 2.0, -1.0), [0.3, 0.5, 1.0], 3.0, 5.0).spot(
            vec3(0.2, -1.0, 0.3),
            0.3,
            0.6,
        ),
        Light::point(vec3(-1.0, 1.2, 1.6), [0.3, 1.0, 0.4], 1.0, 4.0)
            .rect(vec3(0.4, 0.0, 0.0), vec3(0.0, 0.0, -0.3)),
    ]
}

#[test]
fn lamps_baked_on_the_device_draw_as_lamps_baked_on_the_cpu() {
    let s = scene();
    let size = s.ground.size;
    let bake = LampBake::DEFAULT;
    let texels = s
        .world
        .lamps(&s.ground.mesh, Mat4::IDENTITY, size, &lamps(), bake)
        .expect("lamps");
    let cpu = drawn(
        &mut CpuRaster::new(),
        &s,
        &baked_on_cpu(&s).with_lamps(texels),
    );
    let on_device = baked_on_device(&s).with_device_lamps(&lamps(), bake);
    let device = drawn(&mut CpuRaster::new(), &s, &on_device);
    // Lit by them at all: unlike the ground without them.
    let unlit = drawn(&mut CpuRaster::new(), &s, &baked_on_device(&s));
    assert!(
        differing(&unlit, &device, 6) > 300,
        "{}",
        differing(&unlit, &device, 6)
    );
    let off = differing(&cpu, &device, 3);
    assert!(off * 100 < (W * H) as usize, "{off} pixels apart");
    for (name, px) in on_devices(&Baked(on_device.clone())) {
        let off = differing(&cpu, &px, 4);
        assert!(
            off * 100 < (W * H) as usize,
            "{off} pixels differ between the CPU's lamps and {name}'s"
        );
    }
}

#[test]
fn a_coarse_maps_sun_field_draws_its_shadow_as_a_fine_maps() {
    // The ground at two texels a unit, and at forty.
    let mut coarse = scene();
    coarse.ground = coarse.ground.mesh.unwrap(0.5, 256);
    let mut fine = scene();
    fine.ground = fine.ground.mesh.unwrap(0.025, 1024);
    let baked = |s: &Scene, field: bool| {
        let sun = SunBake { field, ..s.sun };
        let size = s.ground.size;
        s.world
            .lightmap(&s.ground.mesh, Mat4::IDENTITY, size, Some(sun), None)
            .expect("a lightmap")
    };
    let truth = drawn(&mut CpuRaster::new(), &fine, &baked(&fine, false));
    let plain = drawn(&mut CpuRaster::new(), &coarse, &baked(&coarse, false));
    let sharp = drawn(&mut CpuRaster::new(), &coarse, &baked(&coarse, true));
    let (off_plain, off_sharp) = (differing(&truth, &plain, 8), differing(&truth, &sharp, 8));
    assert!(
        off_sharp * 3 < off_plain,
        "{off_sharp} pixels off with the field, {off_plain} without"
    );
    // Baked on the device alike, there and on every device here.
    let on_device = coarse
        .traced
        .lightmap(
            &coarse.ground.mesh,
            Mat4::IDENTITY,
            coarse.ground.size,
            Some(coarse.sun),
            None,
        )
        .expect("a lightmap");
    let device = drawn(&mut CpuRaster::new(), &coarse, &on_device);
    let off = differing(&sharp, &device, 4);
    assert!(off * 200 < (W * H) as usize, "{off} pixels apart");
    for (name, px) in on_devices(&Coarse(on_device)) {
        let off = differing(&sharp, &px, 4);
        assert!(
            off * 200 < (W * H) as usize,
            "{off} pixels differ between the CPU's field and {name}'s"
        );
    }
}

/// A ground of 41 × 41 vertices six units wide under the box, and the
/// world of both.
fn grid() -> (SceneMesh, BakeScene) {
    let n = 40u32;
    let mut vertices = Vec::new();
    for y in 0..=n {
        for x in 0..=n {
            let at = |k: u32| k as f32 / n as f32 * 6.0 - 3.0;
            vertices.push(SceneVertex {
                position: [at(x), 0.0, at(y)],
                normal: [0.0, 1.0, 0.0],
                uv: [0.0; 2],
                tangent: [1.0, 0.0, 0.0, 1.0],
            });
        }
    }
    let mut indices = Vec::new();
    for y in 0..n {
        for x in 0..n {
            let i = y * (n + 1) + x;
            indices.extend([i, i + n + 1, i + 1, i + 1, i + n + 1, i + n + 2]);
        }
    }
    let ground = SceneMesh::new(vertices, &[[0.8, 0.8, 0.8, 1.0]], &indices);
    let (vertices, indices) = Shape::Cube.geometry();
    let indices: Vec<u32> = indices.into_iter().map(u32::from).collect();
    let block = SceneMesh::new(vertices, &[[0.8, 0.8, 0.8, 1.0]], &indices);
    let block_at =
        Mat4::from_translation(vec3(0.0, 0.5, 0.0)).mul(&Mat4::from_scale(Vec3::splat(0.5)));
    let world = BakeScene::new([(&ground, Mat4::IDENTITY), (&block, block_at)]);
    (ground, world)
}

/// `ground` in the baked material, under the box, drawn on `gpu`.
fn drawn_occluded<B: Device>(gpu: &mut B, ground: &SceneMesh) -> Vec<u8> {
    viso_render::scene3d::link_for(gpu);
    let mut r = Renderer::new(gpu, TextureFormat::Bgra8UnormSrgb);
    r.set_surface_size([W as f32, H as f32], 1.0);
    let target = gpu.create_texture(&TextureDesc {
        width: W,
        height: H,
        format: TextureFormat::Bgra8UnormSrgb,
        render_target: true,
        label: "occluded",
    });
    let mut group = SceneGroup::new();
    let white = LinearStraight::new(1.0, 1.0, 1.0, 1.0);
    group.push_mesh(
        &Arc::new(ground.clone()),
        MaterialId::BAKED,
        instance(Vec3::ZERO, Quat::IDENTITY, Vec3::ONE, white),
    );
    let (vertices, indices) = Shape::Cube.geometry();
    let indices: Vec<u32> = indices.into_iter().map(u32::from).collect();
    group.push_mesh(
        &Arc::new(SceneMesh::new(vertices, &[[0.8, 0.8, 0.8, 1.0]], &indices)),
        MaterialId::LIT,
        instance(vec3(0.0, 0.5, 0.0), Quat::IDENTITY, Vec3::splat(0.5), white),
    );
    let group = Arc::new(group);
    let mut f = frame();
    // Lit by the sky alone, so its occlusion shows.
    f.lighting.intensity = 0.0;
    f.push_group(&group);
    r.swap_scene(SLOT, &mut f);
    let rect = Rect {
        x: 0.0,
        y: 0.0,
        w: W as f32,
        h: H as f32,
    };
    for _ in 0..3 {
        r.upload(
            gpu,
            &[Primitive::Scene(SceneDraw {
                rect,
                slot: SLOT,
                revision: 1,
                mask: None,
            })],
        );
        r.render_to_texture(gpu, target, [0.0, 0.0, 0.0, 1.0], [W as f32, H as f32]);
    }
    gpu.read(target)
}

const NEAR: OcclusionBake = OcclusionBake {
    rays: 64,
    reach: 1.5,
};

#[test]
fn a_meshs_vertex_occlusion_baked_on_the_device_draws_as_the_cpus() {
    let (ground, world) = grid();
    let traced = Arc::new(TracedWorld::new(&world).expect("a world"));
    let sky = world.vertex_occlusion(&ground, Mat4::IDENTITY, NEAR);
    assert!(sky.iter().any(|&s| s < 0.75), "occluded by the box");
    let cpu = drawn_occluded(&mut CpuRaster::new(), &ground.clone().occluded(&sky));
    let on_device = traced.occluded(ground.clone(), Mat4::IDENTITY, NEAR);
    let device = drawn_occluded(&mut CpuRaster::new(), &on_device);
    // Darker about the box than the ground left open.
    let open = drawn_occluded(&mut CpuRaster::new(), &ground);
    assert!(
        differing(&open, &device, 6) > 200,
        "{}",
        differing(&open, &device, 6)
    );
    let off = differing(&cpu, &device, 2);
    assert!(off * 200 < (W * H) as usize, "{off} pixels apart");
    for (name, px) in on_devices(&Occluded(on_device)) {
        let off = differing(&cpu, &px, 3);
        assert!(
            off * 200 < (W * H) as usize,
            "{off} pixels differ between the CPU's occlusion and {name}'s"
        );
    }
}

/// The ground occluded on the device.
struct Occluded(SceneMesh);

impl Draw for Occluded {
    fn draw<B: Device>(&self, gpu: &mut B) -> Vec<u8> {
        drawn_occluded(gpu, &self.0)
    }
}

/// A lightmap of the ground at two texels a unit.
struct Coarse(Lightmap);

impl Draw for Coarse {
    fn draw<B: Device>(&self, gpu: &mut B) -> Vec<u8> {
        let mut s = scene();
        s.ground = s.ground.mesh.unwrap(0.5, 256);
        drawn(gpu, &s, &self.0)
    }
}

struct Baked(Lightmap);

impl Draw for Baked {
    fn draw<B: Device>(&self, gpu: &mut B) -> Vec<u8> {
        drawn(gpu, &scene(), &self.0)
    }
}

#[test]
fn a_lightmap_baked_on_the_device_draws_alike_on_every_device_here() {
    let s = scene();
    let cpu = drawn(&mut CpuRaster::new(), &s, &baked_on_cpu(&s));
    for (device, px) in on_devices(&Baked(baked_on_device(&s))) {
        let off = differing(&cpu, &px, 4);
        assert!(
            off * 100 < (W * H) as usize,
            "{off} pixels differ between the CPU's bake and {device}'s"
        );
    }
}

#[test]
#[ignore]
#[cfg(target_vendor = "apple")]
fn how_long_a_lightmap_takes_on_metal_and_the_cpu() {
    use viso_gpu::GpuBackend;
    let Some(mut gpu) = viso_gpu::MetalBackend::try_new() else {
        return;
    };
    let corner = |x: f32, z: f32| SceneVertex {
        position: [x, 0.0, z],
        normal: [0.0, 1.0, 0.0],
        uv: [0.0; 2],
        tangent: [1.0, 0.0, 0.0, 1.0],
    };
    let ground = SceneMesh::new(
        vec![
            corner(-20.0, -20.0),
            corner(20.0, -20.0),
            corner(-20.0, 20.0),
            corner(20.0, 20.0),
        ],
        &[[0.8, 0.8, 0.8, 1.0]; 4],
        &[0, 2, 1, 1, 2, 3],
    );
    let (vertices, indices) = Shape::Sphere.geometry();
    let indices: Vec<u32> = indices.into_iter().map(u32::from).collect();
    let ball = SceneMesh::new(vertices, &[], &indices);
    let mut meshes = vec![(&ground, Mat4::IDENTITY)];
    for k in 0..200 {
        let (x, z) = ((k % 20) as f32 * 1.8 - 18.0, (k / 20) as f32 * 3.6 - 18.0);
        meshes.push((
            &ball,
            Mat4::from_translation(vec3(x, 0.5, z)).mul(&Mat4::from_scale(Vec3::splat(0.5))),
        ));
    }
    let world = BakeScene::new(meshes);
    let traced = Arc::new(TracedWorld::new(&world).unwrap());
    let unwrapped = ground.unwrap(0.045, 1024);
    let size = unwrapped.size;
    let sun = SunBake::new([-1.0, 1.2, 0.0]);
    let sky = OcclusionBake::DEFAULT;
    let t = std::time::Instant::now();
    let _ = world.lightmap(&unwrapped.mesh, Mat4::IDENTITY, size, Some(sun), Some(sky));
    let cpu = t.elapsed();
    let map = traced
        .lightmap(&unwrapped.mesh, Mat4::IDENTITY, size, Some(sun), Some(sky))
        .unwrap();
    viso_render::scene3d::link_for(&gpu);
    let mut r = Renderer::new(&mut gpu, TextureFormat::Bgra8UnormSrgb);
    r.set_surface_size([64.0, 64.0], 1.0);
    let target = gpu.create_texture(&TextureDesc {
        width: 64,
        height: 64,
        format: TextureFormat::Bgra8UnormSrgb,
        render_target: true,
        label: "timed",
    });
    let rect = Rect {
        x: 0.0,
        y: 0.0,
        w: 64.0,
        h: 64.0,
    };
    let frame_of = |gpu: &mut viso_gpu::MetalBackend, r: &mut Renderer, mesh: &Arc<SceneMesh>| {
        let mut group = SceneGroup::new();
        group.push_mesh(
            mesh,
            MaterialId::LIT,
            instance(
                Vec3::ZERO,
                Quat::IDENTITY,
                Vec3::ONE,
                LinearStraight::new(1.0, 1.0, 1.0, 1.0),
            ),
        );
        let mut f = frame();
        f.push_group(&Arc::new(group));
        r.swap_scene(SLOT, &mut f);
        let t = std::time::Instant::now();
        r.upload(
            gpu,
            &[Primitive::Scene(SceneDraw {
                rect,
                slot: SLOT,
                revision: 1,
                mask: None,
            })],
        );
        r.render_to_texture(gpu, target, [0.0; 4], [64.0, 64.0]);
        let _ = gpu.read(target);
        t.elapsed()
    };
    let lamps: Vec<Light> = (0..8)
        .map(|k| {
            let a = k as f32 * 0.785;
            Light::point(
                vec3(12.0 * a.cos(), 2.0, 12.0 * a.sin()),
                [1.0, 0.8, 0.6],
                4.0,
                10.0,
            )
        })
        .collect();
    let t = std::time::Instant::now();
    let _ = world.lamps(
        &unwrapped.mesh,
        Mat4::IDENTITY,
        size,
        &lamps,
        LampBake::DEFAULT,
    );
    let cpu_lamps = t.elapsed();
    let lamped = Arc::new(
        unwrapped
            .mesh
            .clone()
            .with_lightmap(map.clone().with_device_lamps(&lamps, LampBake::DEFAULT)),
    );
    let lit = Arc::new(unwrapped.mesh.clone().with_lightmap(map));
    let plain = Arc::new(unwrapped.mesh.clone());
    frame_of(&mut gpu, &mut r, &plain);
    let without = frame_of(&mut gpu, &mut r, &plain);
    let with = frame_of(&mut gpu, &mut r, &lit);
    let with_lamps = frame_of(&mut gpu, &mut r, &lamped);
    eprintln!(
        "{}×{} texels, {} triangles, 16 sun + 64 sky rays: CPU {cpu:?}, Metal {:?}; 8 lamps at 16 rays: CPU {cpu_lamps:?}, Metal {:?} more",
        size[0],
        size[1],
        world.triangles(),
        with.saturating_sub(without),
        with_lamps.saturating_sub(with)
    );
}

#[test]
#[ignore]
#[cfg(target_vendor = "apple")]
fn how_long_a_vertex_occlusion_takes_on_metal_and_the_cpu() {
    use viso_gpu::GpuBackend;
    let Some(mut gpu) = viso_gpu::MetalBackend::try_new() else {
        return;
    };
    // A ground of 401 × 401 vertices under 200 balls.
    let n = 400u32;
    let mut vertices = Vec::new();
    for y in 0..=n {
        for x in 0..=n {
            let at = |k: u32| k as f32 * 0.1 - 20.0;
            vertices.push(SceneVertex {
                position: [at(x), 0.0, at(y)],
                normal: [0.0, 1.0, 0.0],
                uv: [0.0; 2],
                tangent: [1.0, 0.0, 0.0, 1.0],
            });
        }
    }
    let mut indices = Vec::new();
    for y in 0..n {
        for x in 0..n {
            let i = y * (n + 1) + x;
            indices.extend([i, i + n + 1, i + 1, i + 1, i + n + 1, i + n + 2]);
        }
    }
    let ground = SceneMesh::new(vertices, &[], &indices);
    let (vertices, indices) = Shape::Sphere.geometry();
    let indices: Vec<u32> = indices.into_iter().map(u32::from).collect();
    let ball = SceneMesh::new(vertices, &[], &indices);
    let mut meshes = vec![(&ground, Mat4::IDENTITY)];
    for k in 0..200 {
        let (x, z) = ((k % 20) as f32 * 1.8 - 18.0, (k / 20) as f32 * 3.6 - 18.0);
        meshes.push((
            &ball,
            Mat4::from_translation(vec3(x, 0.5, z)).mul(&Mat4::from_scale(Vec3::splat(0.5))),
        ));
    }
    let world = BakeScene::new(meshes);
    let traced = Arc::new(TracedWorld::new(&world).unwrap());
    let bake = OcclusionBake::DEFAULT;
    let t = std::time::Instant::now();
    let _ = world.vertex_occlusion(&ground, Mat4::IDENTITY, bake);
    let cpu = t.elapsed();
    viso_render::scene3d::link_for(&gpu);
    let mut r = Renderer::new(&mut gpu, TextureFormat::Bgra8UnormSrgb);
    r.set_surface_size([64.0, 64.0], 1.0);
    let target = gpu.create_texture(&TextureDesc {
        width: 64,
        height: 64,
        format: TextureFormat::Bgra8UnormSrgb,
        render_target: true,
        label: "timed",
    });
    let rect = Rect {
        x: 0.0,
        y: 0.0,
        w: 64.0,
        h: 64.0,
    };
    let mut frame_of = |gpu: &mut viso_gpu::MetalBackend, mesh: &Arc<SceneMesh>| {
        let mut group = SceneGroup::new();
        group.push_mesh(
            mesh,
            MaterialId::BAKED,
            instance(
                Vec3::ZERO,
                Quat::IDENTITY,
                Vec3::ONE,
                LinearStraight::new(1.0, 1.0, 1.0, 1.0),
            ),
        );
        let mut f = frame();
        f.push_group(&Arc::new(group));
        r.swap_scene(SLOT, &mut f);
        let t = std::time::Instant::now();
        r.upload(
            gpu,
            &[Primitive::Scene(SceneDraw {
                rect,
                slot: SLOT,
                revision: 1,
                mask: None,
            })],
        );
        r.render_to_texture(gpu, target, [0.0; 4], [64.0, 64.0]);
        let _ = gpu.read(target);
        t.elapsed()
    };
    let plain = Arc::new(ground.clone());
    frame_of(&mut gpu, &plain);
    let without = frame_of(&mut gpu, &plain);
    // The first bake makes the bake pipelines; the second is timed.
    let warm = Arc::new(traced.occluded(ground.clone(), Mat4::IDENTITY, bake));
    frame_of(&mut gpu, &warm);
    let occluded = Arc::new(traced.occluded(ground.clone(), Mat4::IDENTITY, bake));
    let with = frame_of(&mut gpu, &occluded);
    eprintln!(
        "{} vertices, {} triangles, 64 sky rays: CPU {cpu:?}, Metal {:?} more",
        ground.vertices().len(),
        world.triangles(),
        with.saturating_sub(without)
    );
}
