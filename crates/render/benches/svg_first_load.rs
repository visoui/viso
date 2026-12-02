//! What an SVG costs the first time it shows: the document parsed, lowered
//! to primitives, and its paths tessellated by their first upload into a
//! renderer that has none of them yet.
//!
//! The corpus is the resvg cases under `tests/resvg`, or every `.svg` under
//! the directory `VISO_SVG_CORPUS` names. The upload runs on `CpuRaster`
//! with its coverage masks off, so paths tessellate as a GPU backend's do;
//! the timing is the CPU's work. Run release
//! (`cargo bench -p viso-render --bench svg_first_load`).

use std::hint::black_box;
use std::path::{Path, PathBuf};

use criterion::{Criterion, criterion_group, criterion_main};
use viso_gpu::{CpuRaster, GpuBackend, TextureDesc, TextureFormat, TextureId};
use viso_render::svg::parse_svg;
use viso_render::{Primitive, Rect, Renderer};

fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<PathBuf> = entries.filter_map(|e| Some(e.ok()?.path())).collect();
    entries.sort();
    for p in entries {
        if p.is_dir() {
            walk(&p, out);
        } else if p.extension().is_some_and(|e| e == "svg") {
            out.push(p);
        }
    }
}

/// The corpus's documents, those that parse.
fn corpus() -> Vec<Vec<u8>> {
    let root = std::env::var_os("VISO_SVG_CORPUS").map_or_else(
        || Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/resvg"),
        PathBuf::from,
    );
    let mut files = Vec::new();
    walk(&root, &mut files);
    files
        .iter()
        .filter_map(|f| std::fs::read(f).ok())
        .filter(|bytes| parse_svg(bytes).is_ok())
        .collect()
}

/// Each document lowered and placed at its own size, its images given
/// textures on `gpu`.
fn placed(gpu: &mut CpuRaster, docs: &[Vec<u8>]) -> Vec<Vec<Primitive>> {
    docs.iter()
        .map(|bytes| {
            let scene = parse_svg(bytes).expect("parsed before").into_vector();
            let textures: Vec<TextureId> = scene
                .rasters
                .iter()
                .map(|image| {
                    let t = gpu.create_texture(&TextureDesc {
                        width: image.width,
                        height: image.height,
                        format: image.format.srgb().unwrap_or(image.format),
                        render_target: false,
                        label: "svg image",
                    });
                    gpu.write_texture(t, 0, 0, image.width, image.height, &image.texels);
                    t
                })
                .collect();
            let [w, h] = scene.size;
            let mut prims = Vec::new();
            scene.place_with(Rect::new(0.0, 0.0, w, h), None, &textures, &mut prims);
            prims
        })
        .collect()
}

fn first_load(c: &mut Criterion) {
    let docs = corpus();
    let mut group = c.benchmark_group("svg_first_load");
    group.sample_size(20);
    group.bench_function("parse", |b| {
        b.iter(|| {
            for bytes in &docs {
                black_box(viso_svg::parse(black_box(bytes)).ok());
            }
        });
    });
    group.bench_function("parse_and_lower", |b| {
        b.iter(|| {
            for bytes in &docs {
                black_box(parse_svg(black_box(bytes)).ok());
            }
        });
    });
    let mut gpu = CpuRaster::new();
    gpu.set_coverage_paths(false);
    let scenes = placed(&mut gpu, &docs);
    group.bench_function("first_upload", |b| {
        b.iter(|| {
            let mut r = Renderer::new(&mut gpu, TextureFormat::Bgra8UnormSrgb);
            r.set_surface_size([400.0, 400.0], 1.0);
            for prims in &scenes {
                r.upload(&mut gpu, black_box(prims));
            }
            black_box(&r);
        });
    });
    group.finish();
}

criterion_group!(benches, first_load);
criterion_main!(benches);
