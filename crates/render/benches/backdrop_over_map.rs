//! What a frame costs that pans a large drawing under a frosted bar: a map
//! of tile meshes and dots in one transform root, a 32-point bar along the
//! top blurring what is behind it. Each frame moves the root as a drag
//! does, uploading again only when the renderer asks for it, and draws.
//!
//! `pan/place` is the renderer's own work for the move (placing the roots,
//! and the upload it asks for); `pan/frame` adds drawing the frame on
//! `CpuRaster`, the capture's draws and its blur rasterized with the rest.
//! `recolor/place` changes the color of a marker on the map under the bar
//! each frame, as a hover does, by a patch. `badge/place` grows and shrinks
//! a count badge over the bar each frame, as a label does, by a splice.
//! Run release (`cargo bench -p viso-render --bench backdrop_over_map`).

use std::hint::black_box;

use criterion::{Criterion, criterion_group, criterion_main};
use viso_gpu::{CpuRaster, GpuBackend, RawWindowHandle, SurfaceId};
use viso_math::Affine2;
use viso_render::{
    Border, LayerClip, Mesh, MeshVertex, Primitive, Quad, QuadBatch, Rect, Renderer, Rgba, Splice,
    TransformSlot, TransformUpdate,
};

const W: u32 = 640;
const H: u32 = 400;
/// The map's tiles a side, and each tile's side in points.
const TILES: u32 = 4;
const TILE: f32 = 192.0;
/// Each tile's mesh: a grid of cells a side, two triangles each.
const CELLS: u32 = 48;

fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
    Rect { x, y, w, h }
}

/// Tile `(tx, ty)`'s mesh: a grid of colored cells.
fn tile(tx: u32, ty: u32) -> Primitive {
    let (x0, y0) = (tx as f32 * TILE, ty as f32 * TILE);
    let step = TILE / CELLS as f32;
    let mut vertices = Vec::new();
    let mut indices = Vec::new();
    for cy in 0..CELLS {
        for cx in 0..CELLS {
            let (x, y) = (x0 + cx as f32 * step, y0 + cy as f32 * step);
            let t = ((cx * 7 + cy * 3 + tx * 5 + ty) % 11) as f32 / 11.0;
            let color = [0.3 + 0.5 * t, 0.6 - 0.3 * t, 0.4, 1.0];
            let first = vertices.len() as u32;
            for (dx, dy) in [(0.0, 0.0), (step, 0.0), (step, step), (0.0, step)] {
                vertices.push(MeshVertex {
                    pos: [x + dx, y + dy],
                    color,
                    edge: 1.0,
                    extrude: [0.0, 0.0],
                });
            }
            indices.extend([first, first + 1, first + 2, first, first + 2, first + 3]);
        }
    }
    Primitive::Mesh(Mesh::new(vertices, indices))
}

/// The map's dots: a few thousand small quads over its tiles.
fn dots() -> Primitive {
    let side = TILES as f32 * TILE;
    let quads = (0..4000)
        .map(|i| {
            let (x, y) = (
                (i * 37 % 997) as f32 / 997.0 * side,
                (i * 91 % 991) as f32 / 991.0 * side,
            );
            Quad {
                rect: rect(x, y, 4.0, 4.0),
                color: Rgba::new(0.9, 0.3, 0.2, 1.0),
                radius: 0.0,
                border: Border::NONE,
            }
        })
        .collect::<Vec<_>>();
    Primitive::Quads(QuadBatch::new(quads))
}

/// The map in root 0, the frosted bar over it.
/// The marker on the map, under the bar: its color is all that changes.
fn marker(on: bool) -> Primitive {
    Primitive::Quad(Quad {
        rect: rect(300.0, 12.0, 24.0, 24.0),
        color: match on {
            true => Rgba::new(0.2, 0.4, 0.95, 1.0),
            false => Rgba::new(0.95, 0.8, 0.1, 1.0),
        },
        radius: 0.0,
        border: Border::NONE,
    })
}

/// The marker's index in the stream.
const MARKER: usize = 1 + (TILES * TILES) as usize + 1;

fn scene() -> Vec<Primitive> {
    let mut out = vec![Primitive::Transform(TransformSlot(0))];
    for ty in 0..TILES {
        for tx in 0..TILES {
            out.push(tile(tx, ty));
        }
    }
    out.push(dots());
    out.push(marker(false));
    out.push(Primitive::TransformEnd);
    out.push(Primitive::Layer(LayerClip {
        clip: rect(0.0, 0.0, W as f32, 32.0),
        opacity: 1.0,
        blur_sigma: 0.0,
        backdrop_sigma: 10.0,
    }));
    out.push(Primitive::Quad(Quad {
        rect: rect(0.0, 0.0, W as f32, 32.0),
        color: Rgba::new(0.97, 0.97, 0.98, 0.7),
        radius: 0.0,
        border: Border::NONE,
    }));
    out.push(Primitive::LayerEnd);
    out
}

/// A badge's `n` pips over the bar, at its right end.
fn badge(n: usize) -> Vec<Primitive> {
    (0..n)
        .map(|i| {
            Primitive::Quad(Quad {
                rect: rect(W as f32 - 12.0 - i as f32 * 10.0, 12.0, 8.0, 8.0),
                color: Rgba::new(0.9, 0.2, 0.2, 1.0),
                radius: 4.0,
                border: Border::NONE,
            })
        })
        .collect()
}

struct Map {
    gpu: CpuRaster,
    surface: SurfaceId,
    renderer: Renderer,
    scene: Vec<Primitive>,
    /// Where the badge starts: the scene's end without it.
    base: usize,
    frame: u32,
    uploads: u32,
}

impl Map {
    fn new() -> Map {
        let mut gpu = CpuRaster::new();
        let surface = gpu.create_surface(RawWindowHandle::Headless, W, H);
        let format = gpu.surface_format(surface);
        let mut renderer = Renderer::new(&mut gpu, format);
        renderer.set_surface_size([W as f32, H as f32], 1.0);
        let scene = scene();
        renderer.upload_with_transforms(&mut gpu, &scene, &[Affine2::IDENTITY]);
        renderer.submit(&mut gpu, surface, [0.0; 4], [W as f32, H as f32]);
        Map {
            gpu,
            surface,
            renderer,
            base: scene.len(),
            scene,
            frame: 0,
            uploads: 0,
        }
    }

    /// The root a point further along a drag, uploaded again where the
    /// renderer asks.
    fn place(&mut self) {
        self.frame += 1;
        let dx = -((self.frame % 64) as f32);
        let places = [Affine2::translate(dx, dx * 0.5)];
        if self.renderer.set_transforms(&places) == TransformUpdate::NeedsUpload {
            self.uploads += 1;
            self.renderer
                .upload_with_transforms(&mut self.gpu, &self.scene, &places);
        }
    }

    /// One frame of a drag: placed, drawn.
    fn recolor(&mut self) {
        self.frame += 1;
        self.scene[MARKER] = marker(self.frame % 2 == 1);
        if self.renderer.upload_pins_layers()
            || !self
                .renderer
                .patch(&mut self.gpu, &self.scene, &[MARKER as u32])
        {
            self.uploads += 1;
            self.renderer
                .upload_with_transforms(&mut self.gpu, &self.scene, &[Affine2::IDENTITY]);
        }
    }

    /// One frame of a badge over the bar gaining or losing a pip.
    fn badge(&mut self) {
        self.frame += 1;
        let at = self.base;
        let (was, now) = (self.scene.len() - at, 1 + self.frame as usize % 2);
        self.scene.truncate(at);
        self.scene.extend(badge(now));
        let splice = Splice {
            at: at as u32,
            removed: was as u32,
            inserted: now as u32,
        };
        if self.renderer.upload_pins_layers()
            || !self.renderer.splice(&mut self.gpu, &self.scene, &[splice])
        {
            self.uploads += 1;
            self.renderer
                .upload_with_transforms(&mut self.gpu, &self.scene, &[Affine2::IDENTITY]);
        }
    }

    fn pan(&mut self) {
        self.place();
        self.renderer
            .submit(&mut self.gpu, self.surface, [0.0; 4], [W as f32, H as f32]);
    }
}

fn bench(c: &mut Criterion) {
    let mut map = Map::new();
    for _ in 0..8 {
        map.pan();
    }
    let stats = map.renderer.frame_stats();
    eprintln!(
        "backdrop_over_map: {} of 8 frames uploaded; last upload: {} draws, {} instances, \
         {} bytes",
        map.uploads, stats.draw_calls, stats.instances, stats.gpu_upload_bytes
    );
    let mut marked = Map::new();
    for _ in 0..8 {
        marked.recolor();
    }
    eprintln!(
        "backdrop_over_map: recolor uploaded {} of 8 frames",
        marked.uploads
    );
    c.bench_function("backdrop_over_map/recolor/place", |b| {
        b.iter(|| {
            marked.recolor();
            black_box(marked.frame);
        })
    });
    let mut badged = Map::new();
    for _ in 0..8 {
        badged.badge();
    }
    eprintln!(
        "backdrop_over_map: badge uploaded {} of 8 frames",
        badged.uploads
    );
    c.bench_function("backdrop_over_map/badge/place", |b| {
        b.iter(|| {
            badged.badge();
            black_box(badged.frame);
        })
    });
    c.bench_function("backdrop_over_map/pan/place", |b| {
        b.iter(|| {
            map.place();
            black_box(map.frame);
        })
    });
    c.bench_function("backdrop_over_map/pan/frame", |b| {
        b.iter(|| {
            map.pan();
            black_box(map.frame);
        })
    });
}

criterion_group!(benches, bench);
criterion_main!(benches);
