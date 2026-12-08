//! A voxel field drawn through the software raster: ground with a pit dug
//! into it, a ball of rock raised beside it, and a patch of it painted,
//! each chunk's mesh one group, held to a golden image; and hills drawn
//! at every level of detail out to the coarsest, closed where the levels
//! meet.

use std::sync::Arc;

use viso_game::voxel::{Brush, BrushOp, BrushShape, VoxelField};
use viso_game_view::voxel_mesh;
use viso_gpu::{CpuRaster, GpuBackend, TextureDesc, TextureFormat};
use viso_image::snapshot::{Image, compare};
use viso_render::scene3d::{
    Camera, LinearStraight, Post, Quat, SceneFrame, SceneGroup, Vec3, instance, vec3,
};
use viso_render::{Primitive, Rect, Renderer, SceneDraw, SceneSlot};

const W: u32 = 160;
const H: u32 = 100;

#[test]
fn a_dug_and_raised_field_draws_as_its_golden() {
    let mut field = VoxelField::new(0.25, Some(0.0));
    let brush = |shape, op, material| Brush {
        shape,
        op,
        material,
    };
    field.apply(&brush(
        BrushShape::Sphere {
            centre: [3.0, 0.2, 4.0],
            radius: 1.6,
        },
        BrushOp::Carve,
        0,
    ));
    field.apply(&brush(
        BrushShape::Sphere {
            centre: [6.0, 0.6, 3.5],
            radius: 1.1,
        },
        BrushOp::Add,
        1,
    ));
    field.apply(&brush(
        BrushShape::Box {
            centre: [5.0, 0.0, 6.0],
            half: [1.5, 0.5, 0.8],
        },
        BrushOp::Paint,
        2,
    ));
    let palette = [
        [0.35, 0.55, 0.25, 1.0],
        [0.45, 0.42, 0.40, 1.0],
        [0.75, 0.62, 0.35, 1.0],
    ];
    let mut group = SceneGroup::new();
    let white = instance(
        Vec3::ZERO,
        Quat::IDENTITY,
        Vec3::ONE,
        LinearStraight::new(1.0, 1.0, 1.0, 1.0),
    );
    let mut triangles = 0;
    for key in field.chunks_near([4.0, 0.0, 4.0], 6.0) {
        if let Some(mesh) = voxel_mesh(&field.mesh(key), &palette) {
            triangles += mesh.indices().len() / 3;
            group.push_mesh(
                &Arc::new(mesh),
                viso_render::scene3d::MaterialId::LIT,
                white,
            );
        }
    }
    assert!(triangles > 1000, "{triangles} triangles");

    let image = draw(
        group,
        Camera {
            eye: vec3(4.5, 6.0, 11.0),
            target: vec3(4.5, 0.0, 4.0),
            ..Camera::default()
        },
        W,
        H,
        [0.0, 0.0, 0.0, 1.0],
    );
    held_to(&image, "game_voxel.png");
}

/// `image` held to the golden `name`.
fn held_to(image: &Image, name: &str) {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/golden")
        .join(name);
    if std::env::var("BLESS").is_ok() {
        std::fs::write(&path, image.to_png()).unwrap();
        return;
    }
    let golden = Image::from_png(&std::fs::read(&path).expect("the golden exists; BLESS=1"))
        .expect("the golden decodes");
    let comparison = compare(&golden, image, 0.05);
    assert!(
        comparison.same_size && comparison.differing == 0,
        "the field departs from its golden: {comparison:?}"
    );
}

/// `group` drawn from `camera`, `w` by `h`, on `clear`.
fn draw(group: SceneGroup, camera: Camera, w: u32, h: u32, clear: [f32; 4]) -> Image {
    let mut gpu = CpuRaster::new();
    viso_render::scene3d::link_for(&gpu);
    let mut r = Renderer::new(&mut gpu, TextureFormat::Bgra8Unorm);
    r.set_surface_size([w as f32, h as f32], 1.0);
    let target = gpu.create_texture(&TextureDesc {
        width: w,
        height: h,
        format: TextureFormat::Bgra8Unorm,
        render_target: true,
        label: "voxel",
    });
    let mut f = SceneFrame::new();
    f.camera = camera;
    f.post = Post::NONE;
    f.lighting.direction = vec3(-0.6, 1.0, 0.4);
    f.lighting.ambient = 0.25;
    f.push_group(&Arc::new(group));
    let slot = SceneSlot(0);
    r.swap_scene(slot, &mut f);
    r.upload(
        &mut gpu,
        &[Primitive::Scene(SceneDraw {
            rect: Rect {
                x: 0.0,
                y: 0.0,
                w: w as f32,
                h: h as f32,
            },
            slot,
            revision: 1,
            mask: None,
        })],
    );
    r.render_to_texture(&mut gpu, target, clear, [w as f32, h as f32]);
    Image::from_bgra8(w, h, &gpu.read_texture(target))
}

#[test]
fn hills_drawn_at_every_level_of_detail_meet_without_cracks() {
    // Ground of half-metre cells, hills raised along the view across where
    // level 0 gives way to 1 (some 64 to 90 m off), 1 to 2 and 2 to 3.
    let mut field = VoxelField::new(0.5, Some(0.3));
    for (i, z) in [-30.0f32, -70.0, -95.0, -135.0, -180.0, -260.0, -330.0]
        .into_iter()
        .enumerate()
    {
        let x = if i % 2 == 0 { -14.0 } else { 16.0 };
        field.apply(&Brush {
            shape: BrushShape::Sphere {
                centre: [x, -4.0, z],
                radius: 12.0 + 2.0 * i as f32,
            },
            op: BrushOp::Add,
            material: (i % 3) as u8,
        });
    }
    let eye = [0.0, 24.0, 0.0];
    let chunks = field.lod_chunks(eye, 64.0);
    let levels: std::collections::BTreeSet<u8> = chunks.iter().map(|c| c.level).collect();
    assert_eq!(levels.len(), 4, "{levels:?}");
    let palette = [
        [0.35, 0.55, 0.25, 1.0],
        [0.45, 0.42, 0.40, 1.0],
        [0.75, 0.62, 0.35, 1.0],
    ];
    let white = instance(
        Vec3::ZERO,
        Quat::IDENTITY,
        Vec3::ONE,
        LinearStraight::new(1.0, 1.0, 1.0, 1.0),
    );
    let mut group = SceneGroup::new();
    for chunk in chunks {
        if let Some(mesh) = voxel_mesh(&field.lod_samples(chunk).mesh(), &palette) {
            group.push_mesh(
                &Arc::new(mesh),
                viso_render::scene3d::MaterialId::LIT,
                white,
            );
        }
    }
    let (w, h) = (320, 200);
    let image = draw(
        group,
        Camera {
            eye: vec3(eye[0], eye[1], eye[2]),
            target: vec3(0.0, 0.0, -110.0),
            ..Camera::default()
        },
        w,
        h,
        [1.0, 0.0, 1.0, 1.0],
    );
    // Where the levels meet, nothing of the magenta behind shows through
    // the ground: down each column, once ground is met, none below it.
    let behind = |x: u32, y: u32| {
        let i = ((y * w + x) * 4) as usize;
        let p = &image.rgba[i..i + 3];
        p[0] > 200 && p[1] < 40 && p[2] > 200
    };
    let mut cracks = 0;
    for x in 0..w {
        if let Some(top) = (0..h).find(|&y| !behind(x, y)) {
            cracks += (top..h).filter(|&y| behind(x, y)).count();
        }
    }
    assert_eq!(
        cracks, 0,
        "pixels of what lies behind show through the ground"
    );
    held_to(&image, "game_voxel_levels.png");
}
