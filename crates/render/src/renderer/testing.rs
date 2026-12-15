//! What the patch and splice tests share: a headless renderer, a few
//! primitives, and the comparison of a renderer brought to a stream in place
//! with one that uploaded it whole.

use viso_gpu::{CpuRaster, GpuBackend, RawWindowHandle, SurfaceId, TextureDesc, TextureFormat};

use super::patch::NOT_LOWERED;
use super::{PassTarget, Renderer, Segment, SegmentKind};
use crate::batch::joins;
use crate::pool::Owner;
use crate::primitive::{
    AnalyticCapsule, AnalyticEllipse, AnalyticLine, AnalyticRRect, AnalyticShadow, Border, Corners,
    GlyphInstanceData, GlyphLane, GlyphRunDraw, ImageDraw, LayerClip, LineCap, LineDash, LineJoin,
    LineMesh, LineVertex, Mesh, MeshPlace, MeshVertex, Path, PathCmd, Point, Primitive, Quad, Rect,
    Rgba, ShadowShape, Stroke,
};
use crate::scene::key::pod_bytes;
use crate::scene::store::StoreRef;
use crate::transform::Space;

pub(super) const SIZE: f32 = 128.0;

pub(super) struct Gpu {
    pub(super) gpu: CpuRaster,
    pub(super) surface: SurfaceId,
    pub(super) r: Renderer,
}

impl Gpu {
    pub(super) fn new() -> Gpu {
        Gpu::with(false)
    }

    /// A renderer whose leaf families lower straight into the buffers the
    /// device reads, as on a backend that maps them.
    pub(super) fn mapped() -> Gpu {
        Gpu::with(true)
    }

    /// A renderer that tessellates every path, as a device filling by
    /// triangle does, its buffers mapped when `mapped`.
    pub(super) fn tessellating(mapped: bool) -> Gpu {
        Gpu::made(mapped, false)
    }

    fn with(mapped: bool) -> Gpu {
        Gpu::made(mapped, true)
    }

    fn made(mapped: bool, coverage_paths: bool) -> Gpu {
        let mut gpu = CpuRaster::new();
        gpu.map_buffers(mapped);
        gpu.set_coverage_paths(coverage_paths);
        let surface = gpu.create_surface(RawWindowHandle::Headless, SIZE as u32, SIZE as u32);
        let format = gpu.surface_format(surface);
        let mut r = Renderer::new(&mut gpu, format);
        r.set_surface_size([SIZE, SIZE], 1.0);
        Gpu { gpu, surface, r }
    }

    pub(super) fn texture(&mut self) -> viso_gpu::TextureId {
        self.gpu.create_texture(&TextureDesc {
            width: 4,
            height: 4,
            format: TextureFormat::Bgra8Unorm,
            render_target: false,
            label: "t",
        })
    }

    pub(super) fn upload(&mut self, scene: &[Primitive]) {
        self.r.upload(&mut self.gpu, scene);
    }

    pub(super) fn patch(&mut self, scene: &[Primitive], changed: &[u32]) -> bool {
        self.r.patch(&mut self.gpu, scene, changed)
    }

    pub(super) fn splice(&mut self, scene: &[Primitive], splices: &[super::Splice]) -> bool {
        self.r.splice(&mut self.gpu, scene, splices)
    }

    pub(super) fn present(&mut self) -> Vec<u8> {
        self.r.submit(
            &mut self.gpu,
            self.surface,
            [0.0, 0.0, 0.0, 1.0],
            [SIZE, SIZE],
        );
        self.gpu.read_pixels_bgra8(self.surface)
    }
}

pub(super) fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
    Rect { x, y, w, h }
}

pub(super) fn rgba(r: f32, a: f32) -> Rgba {
    Rgba::new(r, 0.5, 0.25, a)
}

pub(super) fn quad(r: Rect, color: Rgba) -> Primitive {
    Primitive::Quad(Quad {
        rect: r,
        color,
        radius: 2.0,
        border: Border::NONE,
    })
}

pub(super) fn layer(clip: Rect, opacity: f32) -> Primitive {
    Primitive::Layer(LayerClip {
        clip,
        opacity,
        blur_sigma: 0.0,
        backdrop_sigma: 0.0,
    })
}

/// One primitive of every kind a patch rewrites, tinted `t`, over a
/// background quad.
pub(super) fn kinds(texture: viso_gpu::TextureId, t: f32) -> Vec<Primitive> {
    let color = rgba(t, 0.8);
    vec![
        quad(rect(0.0, 0.0, SIZE, SIZE), rgba(0.1, 1.0)),
        Primitive::AnalyticRRect(AnalyticRRect {
            rect: rect(4.0, 4.0, 20.0, 12.0),
            color,
            radius: Corners::SHARP,
            border: Border::NONE,
        }),
        Primitive::AnalyticEllipse(AnalyticEllipse {
            rect: rect(28.0, 4.0, 12.0, 12.0),
            color,
            border: Border::NONE,
        }),
        Primitive::AnalyticCapsule(AnalyticCapsule {
            rect: rect(44.0, 4.0, 24.0, 8.0),
            color,
            border: Border::NONE,
        }),
        Primitive::AnalyticLine(AnalyticLine {
            p0: Point { x: 4.0, y: 30.0 },
            p1: Point { x: 60.0, y: 40.0 },
            width: 3.0,
            color,
            cap: LineCap::Round,
            join: LineJoin::Miter,
            miter_limit: 4.0,
            border: Border::NONE,
        }),
        Primitive::AnalyticShadow(AnalyticShadow {
            rect: rect(70.0, 10.0, 20.0, 20.0),
            color,
            radius: Corners::SHARP,
            offset: [2.0, 2.0],
            sigma: 3.0,
            spread: 0.0,
            shape: ShadowShape::RoundedBox,
            inner: false,
        }),
        Primitive::Image(ImageDraw {
            tint: color,
            ..ImageDraw::new(rect(4.0, 50.0, 16.0, 16.0), texture)
        }),
        Primitive::GlyphRun(GlyphRunDraw {
            glyphs: (0..4)
                .map(|i| GlyphInstanceData {
                    rect: rect(30.0 + i as f32 * 6.0, 50.0, 5.0, 8.0),
                    uv: rect(0.0, 0.0, 0.5, 0.5),
                    turn: 0.0,
                    grow: 0.0,
                })
                .collect(),
            origin: crate::Point::ZERO,
            atlas: texture,
            color,
            lane: GlyphLane::CoverageA8,
        }),
    ]
}

/// A disc of `sides` triangles of radius 6 at `(x, y)`, its vertices in
/// its own space and placed there, of `color`.
pub(super) fn disc(x: f32, y: f32, sides: u32, color: Rgba) -> Primitive {
    let c = [color.r, color.g, color.b, color.a];
    let mut vertices = vec![MeshVertex::new([0.0, 0.0], c, 1.0)];
    for i in 0..sides {
        let a = i as f32 / sides as f32 * std::f32::consts::TAU;
        vertices.push(MeshVertex::new([6.0 * a.cos(), 6.0 * a.sin()], c, 1.0));
    }
    let indices: Vec<u32> = (0..sides)
        .flat_map(|i| [0, 1 + i, 1 + (i + 1) % sides])
        .collect();
    Primitive::Mesh(Mesh::new(vertices, indices).placed(MeshPlace {
        scale: [1.0, 1.0],
        offset: [x, y],
    }))
}

/// A polygon through `points`, filled with `fill`, stroked a point wide in
/// `stroke` when it is given.
pub(super) fn polygon(points: &[(f32, f32)], fill: Rgba, stroke: Option<Rgba>) -> Primitive {
    let at = |&(x, y): &(f32, f32)| Point { x, y };
    let mut cmds = vec![PathCmd::MoveTo(at(&points[0]))];
    cmds.extend(points[1..].iter().map(|p| PathCmd::LineTo(at(p))));
    cmds.push(PathCmd::Close);
    Primitive::Path(Box::new(Path {
        cmds,
        fill: Some(fill),
        stroke: stroke.map(|color| Stroke::new(1.0, color)),
        shadow: None,
        paint: Default::default(),
    }))
}

/// A line of `stations` stations across the surface at height `y`, `color`.
pub(super) fn line(y: f32, stations: u32, color: Rgba) -> Primitive {
    let frame = MeshPlace {
        scale: [SIZE / 65535.0, SIZE / 65535.0],
        offset: [0.0, 0.0],
    };
    let c = [color.r, color.g, color.b, color.a];
    let at = |v: f32| (v / SIZE * 65535.0) as u16;
    let mut vertices = Vec::new();
    let mut indices = Vec::new();
    for s in 0..stations {
        let x = 4.0 + s as f32 * (SIZE - 8.0) / (stations - 1) as f32;
        for across in [-1.0f32, 1.0] {
            vertices.push(LineVertex::new(
                [at(x), at(y + (s % 2) as f32 * 3.0)],
                [0.0, across * 1.5],
                c,
                s as f32,
                1.5,
                across * 1.5,
                LineDash::SOLID,
                false,
            ));
        }
        if s + 1 < stations {
            let b = s * 2;
            indices.extend([b, b + 1, b + 2, b + 1, b + 3, b + 2]);
        }
    }
    Primitive::Lines(LineMesh::new(vertices, indices, frame))
}

/// Requires `patched` to hold exactly what `whole` holds after uploading
/// the same stream whole.
#[track_caller]
pub(super) fn same_state(patched: &Renderer, whole: &Renderer) {
    same_frame(patched, whole, true);
}

/// Requires `spliced` to hold what `whole` holds after uploading the same
/// stream whole — the same scene, store by store — but for the content stamps
/// of the entries it did not rewrite.
#[track_caller]
pub(super) fn same_scene(spliced: &Renderer, whole: &Renderer) {
    same_frame(spliced, whole, false);
    let (a, b) = (&spliced.scene, &whole.scene);
    assert_eq!(a.paint_order, b.paint_order);
    macro_rules! same_store {
        ($store:ident, $id:path) => {{
            assert_eq!(a.$store.len(), b.$store.len(), stringify!($store));
            for i in 0..a.$store.len() as u32 {
                assert_eq!(
                    a.$store.get($id(i)),
                    b.$store.get($id(i)),
                    stringify!($store)
                );
            }
        }};
    }
    use crate::scene::ids::{GeometryId, ImageId};
    same_store!(quads, GeometryId::new);
    same_store!(analytic_rrects, GeometryId::new);
    same_store!(analytic_ellipses, GeometryId::new);
    same_store!(analytic_capsules, GeometryId::new);
    same_store!(analytic_lines, GeometryId::new);
    same_store!(analytic_shadows, GeometryId::new);
    same_store!(images, ImageId::new);
    assert_eq!(a.glyph_runs.len(), b.glyph_runs.len());
    for run in 0..a.glyph_runs.len() as u32 {
        let (x, y) = (a.glyph_runs.run(run), b.glyph_runs.run(run));
        let drawn =
            |r: Option<&crate::scene::store::GlyphRunEntry>| r.map(|r| (r.count, r.atlas, r.lane));
        assert_eq!(drawn(x), drawn(y), "glyph run {run}");
        let glyphs = |r: Option<&crate::scene::store::GlyphRunEntry>| {
            r.map(|r| r.instances().collect::<Vec<_>>())
        };
        assert_eq!(glyphs(x), glyphs(y), "glyph run {run}'s glyphs");
    }
    let mesh = |e: Option<&crate::scene::store::MeshEntry>| {
        e.map(|e| (e.vertices.clone(), e.indices.clone(), e.place, e.dither))
    };
    assert_eq!(a.meshes.len(), b.meshes.len());
    for i in 0..a.meshes.len() as u32 {
        let id = crate::scene::ids::MeshId::new(i);
        assert_eq!(mesh(a.meshes.get(id)), mesh(b.meshes.get(id)), "mesh {i}");
    }
    let lines = |e: Option<&crate::scene::store::LineEntry>| {
        e.map(|e| (e.vertices.clone(), e.indices.clone(), e.frame, e.place))
    };
    assert_eq!(a.lines.len(), b.lines.len());
    for i in 0..a.lines.len() as u32 {
        let id = crate::scene::ids::MeshId::new(i);
        assert_eq!(lines(a.lines.get(id)), lines(b.lines.get(id)), "lines {i}");
    }
    assert_eq!(spliced.marks, whole.marks);
    assert_eq!(spliced.root_context, whole.root_context);
    assert_eq!(spliced.stream_len, whole.stream_len);
}

/// One draw a renderer encodes, with the segments next to it it would join
/// joined: its kind, clip, pass and space, and the bytes of its instances.
type Drawn = (SegmentKind, Option<Rect>, PassTarget, Space, Vec<u8>);

/// Whether the instance bytes `a` and `b` of a draw of `kind` are alike: a
/// path's vertices to within rounding, as a path moved whole is laid from
/// its tessellation moved, where one tessellated anew lies where it is made;
/// any other's exactly.
fn close(kind: SegmentKind, a: &[u8], b: &[u8]) -> bool {
    let mesh = matches!(kind, SegmentKind::Mesh | SegmentKind::PaintMesh { .. });
    if !mesh || a.len() != b.len() {
        return a == b;
    }
    let floats = |c: &[u8]| {
        c.as_chunks::<4>()
            .0
            .iter()
            .map(|&w| f32::from_le_bytes(w))
            .collect::<Vec<_>>()
    };
    floats(a)
        .iter()
        .zip(floats(b))
        .all(|(x, y)| (x - y).abs() <= 1e-3 * x.abs().max(1.0))
}

/// What `r` draws, draw by draw.
fn drawn(r: &Renderer) -> Vec<Drawn> {
    let mut out: Vec<Drawn> = Vec::new();
    let mut prev: Option<Segment> = None;
    for seg in &r.segments {
        let bytes = instances(
            r,
            seg.kind,
            seg.start as usize..(seg.start + seg.count) as usize,
        );
        match out.last_mut() {
            Some(last) if prev.is_some_and(|p| joins(&p.batch_item(), &seg.batch_item())) => {
                last.4.extend(bytes);
            }
            _ => out.push((seg.kind, seg.clip, seg.target, seg.space, bytes)),
        }
        prev = Some(*seg);
    }
    out
}

/// The bytes of the instances `slots` of the scratch a segment of `kind`
/// draws from.
fn instances(r: &Renderer, kind: SegmentKind, slots: std::ops::Range<usize>) -> Vec<u8> {
    match kind {
        SegmentKind::Quad => pod_bytes(&r.quad_scratch[slots]).to_vec(),
        SegmentKind::AnalyticRRect => pod_bytes(&r.analytic_rrect_scratch[slots]).to_vec(),
        SegmentKind::AnalyticEllipse => pod_bytes(&r.analytic_ellipse_scratch[slots]).to_vec(),
        SegmentKind::AnalyticCapsule => pod_bytes(&r.analytic_capsule_scratch[slots]).to_vec(),
        SegmentKind::AnalyticLine => pod_bytes(&r.analytic_line_scratch[slots]).to_vec(),
        SegmentKind::AnalyticShadow => pod_bytes(&r.analytic_shadow_scratch[slots]).to_vec(),
        SegmentKind::Image { .. } => pod_bytes(&r.image_scratch[slots]).to_vec(),
        SegmentKind::GlyphRun { .. }
        | SegmentKind::MtsdfRun { .. }
        | SegmentKind::CurveRun { .. } => pod_bytes(&r.glyph_scratch[slots]).to_vec(),
        // What its indices draw, wherever they and their vertices lie.
        SegmentKind::Mesh => pod_bytes(&r.meshes.drawn(slots)).to_vec(),
        SegmentKind::Lines { .. } => pod_bytes(&r.line_meshes.drawn(slots)).to_vec(),
        SegmentKind::PaintMesh { .. } => pod_bytes(&r.paint_meshes.drawn(slots)).to_vec(),
        _ => [slots.start as u32, slots.end as u32]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect(),
    }
}

/// The bytes of the instances paint-order entry `i` of `r` was lowered to,
/// or `None` for one not lowered.
fn lowered(r: &Renderer, i: usize) -> Option<Vec<u8>> {
    let at = r.lowered[i];
    if at == NOT_LOWERED {
        return None;
    }
    let at = at as usize;
    // The pool a mesh lies in: 0 the meshes', 1 the lines', 2 the painted
    // paths'.
    let meshes = |owner, pool: u8| {
        let (start, count) = match pool {
            0 => r.meshes.indices_of(owner),
            1 => r.line_meshes.indices_of(owner),
            _ => r.paint_meshes.indices_of(owner),
        }
        .expect("a lowered mesh lies resident");
        assert_eq!(start as usize, at, "lowered where it lies");
        let slots = start as usize..(start + count) as usize;
        match pool {
            0 => pod_bytes(&r.meshes.drawn(slots)).to_vec(),
            1 => pod_bytes(&r.line_meshes.drawn(slots)).to_vec(),
            _ => pod_bytes(&r.paint_meshes.drawn(slots)).to_vec(),
        }
    };
    let store = r.scene.paint_order[i].store;
    let kind = match store {
        StoreRef::Path(id) => {
            let pool = if r.is_painted_path(store) { 2 } else { 0 };
            return Some(meshes(Owner::Path(id.index()), pool));
        }
        StoreRef::Mesh(id) => return Some(meshes(Owner::Mesh(id.index()), 0)),
        StoreRef::Lines(id) => return Some(meshes(Owner::Mesh(id.index()), 1)),
        StoreRef::Quad(_) => SegmentKind::Quad,
        StoreRef::AnalyticRRect(_) => SegmentKind::AnalyticRRect,
        StoreRef::AnalyticEllipse(_) => SegmentKind::AnalyticEllipse,
        StoreRef::AnalyticCapsule(_) => SegmentKind::AnalyticCapsule,
        StoreRef::AnalyticLine(_) => SegmentKind::AnalyticLine,
        StoreRef::AnalyticShadow(_) => SegmentKind::AnalyticShadow,
        StoreRef::GlyphRun(run) => {
            let count = r.scene.glyph_runs.run(run).map_or(0, |e| e.count) as usize;
            return Some(pod_bytes(&r.glyph_scratch[at..at + count]).to_vec());
        }
        _ => return Some(pod_bytes(&r.image_scratch[at..at + 1]).to_vec()),
    };
    Some(instances(r, kind, at..at + 1))
}

/// Whether `r`'s leaf families lower in place, the quads telling.
pub(super) fn maps(r: &Renderer) -> bool {
    r.quad_pool.maps()
}

/// Requires each leaf family's device buffer to hold what its scratch does.
#[track_caller]
fn synced(r: &Renderer) {
    assert_eq!(r.quad_pool.shadow(), &r.quad_scratch[..]);
    assert_eq!(
        r.analytic_rrect_pool.shadow(),
        &r.analytic_rrect_scratch[..]
    );
    assert_eq!(
        r.analytic_ellipse_pool.shadow(),
        &r.analytic_ellipse_scratch[..]
    );
    assert_eq!(
        r.analytic_capsule_pool.shadow(),
        &r.analytic_capsule_scratch[..]
    );
    assert_eq!(r.analytic_line_pool.shadow(), &r.analytic_line_scratch[..]);
    assert_eq!(
        r.analytic_shadow_pool.shadow(),
        &r.analytic_shadow_scratch[..]
    );
    assert_eq!(r.image_pool.shadow(), &r.image_scratch[..]);
    assert_eq!(r.glyph_pool.shadow(), &r.glyph_scratch[..]);
}

/// Whether the damage key of an entry over `store` is its own and not its
/// content's: a mesh's and a line mesh's name their buffers by revisions of
/// their stores' own, and a path's its tessellation and how far it moved
/// from where that was made.
fn keyed_apart(store: StoreRef) -> bool {
    matches!(
        store,
        StoreRef::Mesh(_) | StoreRef::Lines(_) | StoreRef::Path(_)
    )
}

/// What `r` keys for damage, but for the keys [`keyed_apart`], and the
/// paint rects of draws keyed so, which follow rounding.
fn keyed(r: &Renderer) -> super::present::Snapshot {
    let (mut keys, draw_of, mut draws, mut passes) = r.present.snapshot();
    let order = &r.scene.paint_order;
    for (i, e) in order.iter().enumerate() {
        if !keyed_apart(e.store) || i >= keys.len() {
            continue;
        }
        // Its key, and every key it reaches through the passes around it.
        let mut at = i;
        loop {
            keys[at] = 0;
            match order[at].context.offscreen {
                Some(pass) => {
                    let pass = pass as usize;
                    if let Some(sum) = passes[0].get_mut(pass) {
                        *sum = 0;
                    }
                    match passes[2].get(pass).map(|&c| c as usize) {
                        Some(c) if c < keys.len() => at = c,
                        _ => break,
                    }
                }
                None => {
                    if let Some(d) = draw_of.get(at).and_then(|&d| draws.get_mut(d as usize)) {
                        d.0 = 0;
                        if at == i {
                            d.1 = Rect::new(
                                d.1.x.round(),
                                d.1.y.round(),
                                d.1.w.round(),
                                d.1.h.round(),
                            );
                        }
                    }
                    break;
                }
            }
        }
    }
    (keys, draw_of, draws, passes)
}

/// [`same_state`], but for the content stamps.
#[track_caller]
pub(super) fn same_state_but_stamps(patched: &Renderer, whole: &Renderer) {
    same_frame(patched, whole, false);
}

/// [`same_state`], comparing content stamps only when `stamps`.
#[track_caller]
fn same_frame(patched: &Renderer, whole: &Renderer, stamps: bool) {
    let (a, b) = (drawn(patched), drawn(whole));
    let same = |x: Option<&Drawn>, y: Option<&Drawn>| match (x, y) {
        (Some(x), Some(y)) => {
            (x.0, x.1, x.2, x.3) == (y.0, y.1, y.2, y.3) && close(x.0, &x.4, &y.4)
        }
        _ => false,
    };
    if let Some(i) = (0..a.len().max(b.len())).find(|&i| !same(a.get(i), b.get(i))) {
        let head = |d: Option<&Drawn>| d.map(|d| (d.0, d.1, d.2, d.3, d.4.len()));
        panic!(
            "the same draws: draw {i} of {} and {} differs: {:?} against {:?}",
            a.len(),
            b.len(),
            head(a.get(i)),
            head(b.get(i)),
        );
    }
    synced(patched);
    synced(whole);
    let order = patched.scene.paint_order.len();
    assert_eq!(order, whole.scene.paint_order.len());
    assert_eq!(patched.lowered.len(), order);
    for i in 0..order {
        let (x, y) = (lowered(patched, i), lowered(whole, i));
        let kind = match whole.scene.paint_order[i].store {
            StoreRef::Path(_) | StoreRef::Mesh(_) => SegmentKind::Mesh,
            _ => SegmentKind::Quad,
        };
        let lowered_alike = match (&x, &y) {
            (Some(x), Some(y)) => close(kind, x, y),
            _ => x == y,
        };
        assert!(lowered_alike, "entry {i} lowered: {x:?} against {y:?}");
        let (key, extent) = patched.scene.key(i);
        let (whole_key, whole_extent) = whole.scene.key(i);
        if keyed_apart(whole.scene.paint_order[i].store) {
            let near = |a: Rect, b: Rect| {
                [a.x - b.x, a.y - b.y, a.w - b.w, a.h - b.h]
                    .iter()
                    .all(|d| d.abs() <= 1e-3)
            };
            let alike = match (extent, whole_extent) {
                (Some(a), Some(b)) => near(a, b),
                (a, b) => a == b,
            };
            assert!(
                alike,
                "entry {i} extent: {extent:?} against {whole_extent:?}"
            );
        } else {
            assert_eq!(extent, whole_extent, "entry {i} extent");
            assert_eq!(key, whole_key, "entry {i} key");
        }
        // A whole upload stamps every composite as changed; a patch
        // stamps only what it rewrote.
        if !stamps || matches!(whole.scene.paint_order[i].store, StoreRef::Composite { .. }) {
            continue;
        }
        assert_eq!(
            patched.scene.content_stamp(i),
            whole.scene.content_stamp(i),
            "entry {i} stamp"
        );
    }
    assert_eq!(keyed(patched), keyed(whole));
    assert_eq!(patched.layers, whole.layers);
    assert_eq!(patched.layer_plans, whole.layer_plans);
    let passes = |r: &Renderer| -> Vec<(f32, u64)> {
        r.offscreen_passes
            .iter()
            .map(|p| (p.opacity, p.key))
            .collect()
    };
    assert_eq!(passes(patched), passes(whole));
    for (p, w) in patched
        .scene
        .paint_order
        .iter()
        .zip(&whole.scene.paint_order)
    {
        assert_eq!(p.context, w.context);
        assert_eq!(p.store, w.store);
    }
}
