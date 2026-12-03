//! What one local change costs the renderer in a large frame: a list of
//! 2000 rows (a card, an icon mesh, a label) over a map's line and fill
//! meshes, with a few rows of bars in a folded fade and a few in an
//! offscreen one.
//!
//! Each scenario starts from the frame uploaded whole, changes one thing as
//! the UI reports it — rewritten primitives for a patch, rewritten runs for a
//! splice — and times the path the driver takes: the patch or splice, or the
//! whole upload when the renderer refuses it. Which path each took is
//! printed once.
//!
//! `CpuRaster` timing: the CPU work of bringing the frame up to date, not
//! device time. Run release (`cargo bench -p viso-render --bench
//! renderer_local_change`).

use std::hint::black_box;
use std::sync::Arc;
use std::time::{Duration, Instant};

use criterion::{Criterion, criterion_group, criterion_main};
use viso_gpu::{CpuRaster, GpuBackend, RawWindowHandle, TextureDesc, TextureFormat, TextureId};
use viso_render::{
    Border, GlyphInstanceData, GlyphLane, GlyphRunDraw, LayerClip, LineDash, LineMesh, LineVertex,
    Mesh, MeshPlace, MeshVertex, Point, Primitive, Quad, Rect, Renderer, Rgba, Splice,
};

const W: u32 = 800;
const H: u32 = 600;
const ROWS: usize = 2000;
const ROW: f32 = 22.0;
/// The map's line tiles, each this many stations of a two-vertex strip.
const TILES: usize = 16;
const STATIONS: usize = 2048;
/// Rows in a folded fade: a chip and a bar each, apart.
const FOLDED: std::ops::Range<usize> = 100..110;
/// Rows in an offscreen fade (card, icon and label overlapping).
const OFFSCREEN: std::ops::Range<usize> = 200..210;
/// The row each scenario changes, outside both fades.
const PLAIN: usize = 1000;

fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
    Rect { x, y, w, h }
}

/// The variations a scenario moves between.
#[derive(Debug, Clone, Copy, Default)]
struct State {
    /// The row whose icon is recolored.
    recolor: Option<usize>,
    /// The row whose icon is moved.
    moved: Option<usize>,
    /// The row whose label is a glyph longer.
    longer: Option<usize>,
    /// The row faded alone, and how far.
    faded: Option<(usize, f32)>,
    /// The line tile swapped for another of as many vertices.
    swapped: Option<usize>,
    /// The line tile swapped for one of fewer vertices.
    regrown: Option<usize>,
    /// The row whose icon has other counts.
    reshaped: Option<usize>,
    /// The row whose card is recolored.
    card: Option<usize>,
    /// The folded row whose bar is wider.
    wider: Option<usize>,
}

/// The shared buffers the scene is built from.
struct Parts {
    atlas: TextureId,
    icon: (Arc<[MeshVertex]>, Arc<[u32]>),
    icon_red: (Arc<[MeshVertex]>, Arc<[u32]>),
    icon_small: (Arc<[MeshVertex]>, Arc<[u32]>),
    tiles: Vec<LineMesh>,
    swaps: Vec<LineMesh>,
    regrowths: Vec<LineMesh>,
    fills: Mesh,
}

/// A disc of `n` triangles about the origin, radius 7.
fn disc(n: usize, color: [f32; 4]) -> (Arc<[MeshVertex]>, Arc<[u32]>) {
    let mut v = vec![MeshVertex::new([0.0, 0.0], color, 1.0)];
    for i in 0..n {
        let a = i as f32 / n as f32 * std::f32::consts::TAU;
        v.push(MeshVertex::new([7.0 * a.cos(), 7.0 * a.sin()], color, 1.0));
    }
    let mut ix = Vec::new();
    for i in 0..n as u32 {
        ix.extend([0, 1 + i, 1 + (i + 1) % n as u32]);
    }
    (v.into(), ix.into())
}

/// Line tile `t` of the map, `seed` varying its path.
fn tile(t: usize, seed: f32, stations: usize) -> LineMesh {
    let frame = MeshPlace {
        scale: [W as f32 / 65535.0, H as f32 / 65535.0],
        offset: [0.0, 0.0],
    };
    let mut v = Vec::with_capacity(stations * 2);
    let mut ix = Vec::with_capacity(stations * 6);
    for s in 0..stations {
        let f = s as f32 / stations as f32;
        let x = ((t as f32 / TILES as f32 + f * 0.06) * 65535.0) as u16;
        let y = (((f * 9.0 + seed).sin() * 0.4 + 0.5) * 65535.0) as u16;
        for across in [-1.0f32, 1.0] {
            v.push(LineVertex::new(
                [x, y],
                [0.0, across * 2.0],
                [0.9, 0.8, 0.5, 1.0],
                f * 100.0,
                2.0,
                across * 2.0,
                LineDash::SOLID,
                false,
            ));
        }
        if s + 1 < stations {
            let b = (s * 2) as u32;
            ix.extend([b, b + 1, b + 2, b + 1, b + 3, b + 2]);
        }
    }
    LineMesh::new(v, ix, frame)
}

/// The map's area fills: a grid of triangles.
fn fills() -> Mesh {
    let (cols, rows) = (120usize, 90usize);
    let mut v = Vec::with_capacity((cols + 1) * (rows + 1));
    for y in 0..=rows {
        for x in 0..=cols {
            let shade = ((x * 7 + y * 13) % 17) as f32 / 17.0;
            v.push(MeshVertex::new(
                [x as f32 * 7.0, y as f32 * 7.0],
                [0.8, 0.85 + shade * 0.1, 0.8, 1.0],
                1.0,
            ));
        }
    }
    let mut ix = Vec::with_capacity(cols * rows * 6);
    for y in 0..rows as u32 {
        for x in 0..cols as u32 {
            let a = y * (cols as u32 + 1) + x;
            let b = a + cols as u32 + 1;
            ix.extend([a, a + 1, b, a + 1, b + 1, b]);
        }
    }
    Mesh::new(v, ix)
}

fn label(atlas: TextureId, x: f32, y: f32, n: usize) -> Primitive {
    Primitive::GlyphRun(GlyphRunDraw {
        glyphs: (0..n)
            .map(|i| GlyphInstanceData {
                rect: rect(x + i as f32 * 7.0, y, 6.0, 10.0),
                uv: rect(0.0, 0.0, 0.25, 0.25),
                turn: 0.0,
                grow: 0.0,
            })
            .collect(),
        origin: Point::ZERO,
        atlas,
        color: Rgba::new(0.1, 0.1, 0.1, 1.0),
        lane: GlyphLane::CoverageA8,
    })
}

fn layer(clip: Rect, opacity: f32) -> Primitive {
    Primitive::Layer(LayerClip {
        clip,
        opacity,
        blur_sigma: 0.0,
        backdrop_sigma: 0.0,
    })
}

/// Row `i`'s primitives under `state`.
fn row(p: &Parts, state: &State, i: usize, out: &mut Vec<Primitive>) {
    let y = 4.0 + i as f32 * ROW;
    let faded = state.faded.filter(|&(r, _)| r == i);
    if let Some((_, opacity)) = faded {
        out.push(layer(rect(0.0, y - 1.0, 400.0, ROW), opacity));
    }
    if FOLDED.contains(&i) {
        // A chip and a bar, apart: the fade folds into them.
        let bar = if state.wider == Some(i) { 140.0 } else { 120.0 };
        for (x, w) in [(8.0, 14.0), (30.0, bar)] {
            out.push(Primitive::Quad(Quad {
                rect: rect(x, y, w, ROW - 6.0),
                color: Rgba::new(0.3, 0.6, 0.4, 1.0),
                radius: 3.0,
                border: Border::NONE,
            }));
        }
        return;
    }
    {
        let red = state.card == Some(i);
        out.push(Primitive::Quad(Quad {
            rect: rect(4.0, y, 380.0, ROW - 4.0),
            color: Rgba::new(if red { 1.0 } else { 0.95 }, 0.95, 0.97, 1.0),
            radius: 4.0,
            border: Border::NONE,
        }));
    }
    let (v, ix) = if state.recolor == Some(i) {
        &p.icon_red
    } else if state.reshaped == Some(i) {
        &p.icon_small
    } else {
        &p.icon
    };
    let dx = if state.moved == Some(i) { 3.0 } else { 0.0 };
    out.push(Primitive::Mesh(Mesh::new(v.clone(), ix.clone()).placed(
        MeshPlace {
            scale: [1.0, 1.0],
            offset: [16.0 + dx, y + 9.0],
        },
    )));
    let glyphs = 12 + usize::from(state.longer == Some(i));
    out.push(label(p.atlas, 30.0, y + 3.0, glyphs));
    if faded.is_some() {
        out.push(Primitive::LayerEnd);
    }
}

/// The whole frame under `state`, and where each row starts in it.
fn scene(p: &Parts, state: &State) -> (Vec<Primitive>, Vec<u32>) {
    let mut out = vec![Primitive::Mesh(p.fills.clone())];
    for t in 0..TILES {
        out.push(Primitive::Lines(if state.swapped == Some(t) {
            p.swaps[t].clone()
        } else if state.regrown == Some(t) {
            p.regrowths[t].clone()
        } else {
            p.tiles[t].clone()
        }));
    }
    let mut starts = Vec::with_capacity(ROWS + 1);
    for i in 0..ROWS {
        if i == FOLDED.start {
            out.push(layer(
                rect(0.0, 4.0 + i as f32 * ROW, 400.0, FOLDED.len() as f32 * ROW),
                0.6,
            ));
        }
        if i == OFFSCREEN.start {
            out.push(layer(
                rect(
                    0.0,
                    4.0 + i as f32 * ROW,
                    400.0,
                    OFFSCREEN.len() as f32 * ROW,
                ),
                0.6,
            ));
        }
        starts.push(out.len() as u32);
        row(p, state, i, &mut out);
        if i + 1 == FOLDED.end || i + 1 == OFFSCREEN.end {
            out.push(Primitive::LayerEnd);
        }
    }
    starts.push(out.len() as u32);
    (out, starts)
}

/// How the UI reports a scenario's change.
enum Change {
    /// The primitives at these indices of the new stream were rewritten.
    Patch(Vec<u32>),
    /// Row `row`'s span was rewritten.
    Splice(usize),
}

struct Scenario {
    name: &'static str,
    from: State,
    to: State,
    change: Change,
}

/// The indices at which `a` and `b`, the same length, differ.
fn differing(a: &[Primitive], b: &[Primitive]) -> Vec<u32> {
    assert_eq!(a.len(), b.len());
    (0..a.len() as u32)
        .filter(|&i| a[i as usize] != b[i as usize])
        .collect()
}

/// The row span `row` of the `from` stream replaced by its span in `to`.
fn span(from: &[u32], to: &[u32], row: usize) -> Splice {
    Splice {
        at: to[row],
        removed: from[row + 1] - from[row],
        inserted: to[row + 1] - to[row],
    }
}

fn bench(c: &mut Criterion) {
    let mut gpu = CpuRaster::new();
    let surface = gpu.create_surface(RawWindowHandle::Headless, W, H);
    let format = gpu.surface_format(surface);
    let mut renderer = Renderer::new(&mut gpu, format);
    let atlas = gpu.create_texture(&TextureDesc {
        width: 64,
        height: 64,
        format: TextureFormat::R8Unorm,
        render_target: false,
        label: "bench-atlas",
    });
    gpu.write_texture(atlas, 0, 0, 64, 64, &[200u8; 64 * 64]);
    let parts = Parts {
        atlas,
        icon: disc(24, [0.2, 0.4, 0.9, 1.0]),
        icon_red: disc(24, [0.9, 0.2, 0.2, 1.0]),
        icon_small: disc(16, [0.2, 0.4, 0.9, 1.0]),
        tiles: (0..TILES).map(|t| tile(t, 0.0, STATIONS)).collect(),
        swaps: (0..TILES).map(|t| tile(t, 1.5, STATIONS)).collect(),
        regrowths: (0..TILES).map(|t| tile(t, 1.5, STATIONS - 300)).collect(),
        fills: fills(),
    };
    let base = State::default();
    let scenarios = [
        Scenario {
            name: "card_recolor",
            from: base,
            to: State {
                card: Some(PLAIN),
                ..base
            },
            change: Change::Patch(Vec::new()),
        },
        Scenario {
            name: "label_grows",
            from: base,
            to: State {
                longer: Some(PLAIN),
                ..base
            },
            change: Change::Patch(Vec::new()),
        },
        Scenario {
            name: "icon_recolor",
            from: base,
            to: State {
                recolor: Some(PLAIN),
                ..base
            },
            change: Change::Patch(Vec::new()),
        },
        Scenario {
            name: "icon_move",
            from: base,
            to: State {
                moved: Some(PLAIN),
                ..base
            },
            change: Change::Patch(Vec::new()),
        },
        Scenario {
            name: "tile_swap",
            from: base,
            to: State {
                swapped: Some(5),
                ..base
            },
            change: Change::Patch(Vec::new()),
        },
        Scenario {
            name: "icon_reshape",
            from: base,
            to: State {
                reshaped: Some(PLAIN),
                ..base
            },
            change: Change::Patch(Vec::new()),
        },
        Scenario {
            name: "tile_reshape",
            from: base,
            to: State {
                regrown: Some(5),
                ..base
            },
            change: Change::Patch(Vec::new()),
        },
        Scenario {
            name: "bar_grows_folded",
            from: base,
            to: State {
                wider: Some(FOLDED.start + 3),
                ..base
            },
            change: Change::Patch(Vec::new()),
        },
        Scenario {
            name: "label_grows_offscreen",
            from: base,
            to: State {
                longer: Some(OFFSCREEN.start + 3),
                ..base
            },
            change: Change::Patch(Vec::new()),
        },
        Scenario {
            name: "fade_start",
            from: base,
            to: State {
                faded: Some((PLAIN, 0.9)),
                ..base
            },
            change: Change::Splice(PLAIN),
        },
        Scenario {
            name: "fade_end",
            from: State {
                faded: Some((PLAIN, 0.1)),
                ..base
            },
            to: base,
            change: Change::Splice(PLAIN),
        },
        Scenario {
            name: "fade_step",
            from: State {
                faded: Some((PLAIN, 0.5)),
                ..base
            },
            to: State {
                faded: Some((PLAIN, 0.6)),
                ..base
            },
            change: Change::Patch(Vec::new()),
        },
    ];

    let (whole, _) = scene(&parts, &base);
    renderer.upload(&mut gpu, &whole);
    let stats = renderer.frame_stats();
    println!(
        "scene: {} primitives, {} draw calls, {} offscreen passes, {} folds",
        whole.len(),
        stats.draw_calls,
        stats.layers_planned - stats.layers_eliminated,
        stats.opacity_folds
    );
    c.bench_function("local_whole_upload", |b| {
        b.iter(|| renderer.upload(black_box(&mut gpu), black_box(&whole)))
    });

    for s in &scenarios {
        let (from, from_starts) = scene(&parts, &s.from);
        let (to, to_starts) = scene(&parts, &s.to);
        let change = match &s.change {
            Change::Patch(_) => Change::Patch(differing(&from, &to)),
            Change::Splice(row) => Change::Splice(*row),
        };
        let splice = match change {
            Change::Splice(row) => vec![span(&from_starts, &to_starts, row)],
            Change::Patch(_) => Vec::new(),
        };
        // The driver's path: the patch or splice, else the whole upload.
        let apply = |renderer: &mut Renderer, gpu: &mut CpuRaster| -> &'static str {
            let local = match &change {
                Change::Patch(changed) => renderer.patch(gpu, &to, changed),
                Change::Splice(_) => renderer.splice(gpu, &to, &splice),
            };
            if local {
                match change {
                    Change::Patch(_) => "patch",
                    Change::Splice(_) => "splice",
                }
            } else {
                renderer.upload(gpu, &to);
                "whole"
            }
        };
        renderer.upload(&mut gpu, &from);
        println!("{}: {}", s.name, apply(&mut renderer, &mut gpu));
        c.bench_function(&format!("local_{}", s.name), |b| {
            b.iter_custom(|iters| {
                let mut spent = Duration::ZERO;
                for _ in 0..iters {
                    renderer.upload(&mut gpu, &from);
                    let start = Instant::now();
                    black_box(apply(&mut renderer, &mut gpu));
                    spent += start.elapsed();
                }
                spent
            })
        });
    }
}

criterion_group!(benches, bench);
criterion_main!(benches);
