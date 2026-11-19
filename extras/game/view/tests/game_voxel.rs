//! A voxel field drawn through the software raster: ground with a pit dug
//! into it, a ball of rock raised beside it, and a patch of it painted,
//! each chunk's mesh one group, held to a golden image.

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

    let mut gpu = CpuRaster::new();
    let mut r = Renderer::new(&mut gpu, TextureFormat::Bgra8Unorm);
    r.set_surface_size([W as f32, H as f32], 1.0);
    let target = gpu.create_texture(&TextureDesc {
        width: W,
        height: H,
        format: TextureFormat::Bgra8Unorm,
        render_target: true,
        label: "voxel",
    });
    let mut f = SceneFrame::new();
    f.camera = Camera {
        eye: vec3(4.5, 6.0, 11.0),
        target: vec3(4.5, 0.0, 4.0),
        ..Camera::default()
    };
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
                w: W as f32,
                h: H as f32,
            },
            slot,
            revision: 1,
            mask: None,
        })],
    );
    r.render_to_texture(&mut gpu, target, [0.0, 0.0, 0.0, 1.0], [W as f32, H as f32]);
    let image = Image::from_bgra8(W, H, &gpu.read_texture(target));
    let path =
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/golden/game_voxel.png");
    if std::env::var("BLESS").is_ok() {
        std::fs::write(&path, image.to_png()).unwrap();
        return;
    }
    let golden = Image::from_png(&std::fs::read(&path).expect("the golden exists; BLESS=1"))
        .expect("the golden decodes");
    let comparison = compare(&golden, &image, 0.05);
    assert!(
        comparison.same_size && comparison.differing == 0,
        "the field departs from its golden: {comparison:?}"
    );
}
