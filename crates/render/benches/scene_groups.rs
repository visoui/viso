//! A 3D scene's static content pushed with each frame against held as
//! retained groups: the cost of a fill (frame built, culled, uploaded) of
//! 10 000 static boxes in 100 cells and one moving body, the camera turning
//! a little each frame.
//!
//! Run release: `cargo bench -p viso-render --bench scene_groups`.

use std::hint::black_box;
use std::sync::Arc;

use criterion::{Criterion, criterion_group, criterion_main};
use viso_gpu::{CpuRaster, GpuBackend, RawWindowHandle};
use viso_math::{LinearStraight, Quat, Vec3, vec3};
use viso_render::scene3d::{Camera, SceneFrame, SceneGroup, SceneInstance, Shape, instance};
use viso_render::{Primitive, Rect, Renderer, SceneDraw, SceneSlot};

const CELLS: usize = 100;
const PER_CELL: usize = 100;

fn cells() -> Vec<Vec<SceneInstance>> {
    let grey = LinearStraight::new(0.6, 0.6, 0.6, 1.0);
    (0..CELLS)
        .map(|c| {
            let (cx, cz) = ((c % 10) as f32 * 16.0 - 80.0, (c / 10) as f32 * 16.0 - 80.0);
            (0..PER_CELL)
                .map(|i| {
                    let at = vec3(cx + (i % 10) as f32 * 1.6, 0.5, cz + (i / 10) as f32 * 1.6);
                    instance(at, Quat::IDENTITY, Vec3::splat(0.4), grey)
                })
                .collect()
        })
        .collect()
}

fn frame(t: u64) -> SceneFrame {
    let mut frame = SceneFrame::new();
    let a = t as f32 * 0.01;
    frame.camera = Camera {
        eye: vec3(a.sin() * 30.0, 20.0, a.cos() * 30.0),
        target: Vec3::ZERO,
        ..Camera::default()
    };
    let red = LinearStraight::new(1.0, 0.0, 0.0, 1.0);
    frame.push(
        Shape::Sphere,
        instance(vec3(a, 1.0, 0.0), Quat::IDENTITY, Vec3::ONE, red),
    );
    frame
}

fn bench(c: &mut Criterion) {
    let mut gpu = CpuRaster::new();
    let surface = gpu.create_surface(RawWindowHandle::Headless, 256, 256);
    let format = gpu.surface_format(surface);
    viso_render::scene3d::link_for(&gpu);
    let mut r = Renderer::new(&mut gpu, format);
    r.set_surface_size([256.0, 256.0], 1.0);
    let slot = SceneSlot(0);
    let draw = |revision| {
        vec![Primitive::Scene(SceneDraw {
            rect: Rect {
                x: 0.0,
                y: 0.0,
                w: 256.0,
                h: 256.0,
            },
            slot,
            revision,
            mask: None,
        })]
    };
    let cells = cells();
    let groups: Vec<Arc<SceneGroup>> = cells
        .iter()
        .map(|c| {
            let mut g = SceneGroup::new();
            g.push_all(Shape::Cube, viso_render::scene3d::MaterialId::LIT, c);
            Arc::new(g)
        })
        .collect();
    let mut t = 0u64;
    let mut g = c.benchmark_group("scene_fill");
    g.bench_function("pushed_10k", |b| {
        b.iter(|| {
            t += 1;
            let mut f = frame(t);
            for c in &cells {
                f.push_all(Shape::Cube, viso_render::scene3d::MaterialId::LIT, c);
            }
            r.swap_scene(slot, &mut f);
            r.upload(&mut gpu, black_box(&draw(t)));
        })
    });
    let pushed = r.take_scene_stats();
    g.bench_function("grouped_10k", |b| {
        b.iter(|| {
            t += 1;
            let mut f = frame(t);
            for group in &groups {
                f.push_group(group);
            }
            r.swap_scene(slot, &mut f);
            r.upload(&mut gpu, black_box(&draw(t)));
        })
    });
    let grouped = r.take_scene_stats();
    g.finish();
    let per = |s: &viso_render::scene3d::SceneStats| s.uploaded as f64 / s.passes.max(1) as f64;
    eprintln!(
        "uploaded per fill: pushed {:.0} B, grouped {:.0} B",
        per(&pushed),
        per(&grouped)
    );
}

criterion_group!(benches, bench);
criterion_main!(benches);
