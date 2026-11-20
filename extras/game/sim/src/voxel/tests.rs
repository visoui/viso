use alloc::collections::{BTreeMap, BTreeSet};
use alloc::vec::Vec;

use super::*;

fn ball(centre: [f32; 3], radius: f32, op: BrushOp, material: u8) -> Brush {
    Brush {
        shape: BrushShape::Sphere { centre, radius },
        op,
        material,
    }
}

/// Every chunk's mesh, its vertices welded by position: positions and
/// triangles.
fn whole(field: &VoxelField, keys: &[ChunkKey]) -> (Vec<[f32; 3]>, Vec<[u32; 3]>) {
    let mut ids: BTreeMap<[u32; 3], u32> = BTreeMap::new();
    let mut points = Vec::new();
    let mut tris = Vec::new();
    for &k in keys {
        let m = field.mesh(k);
        let id: Vec<u32> = m
            .positions
            .iter()
            .map(|p| {
                let next = ids.len() as u32;
                *ids.entry(p.map(f32::to_bits)).or_insert_with(|| {
                    points.push(*p);
                    next
                })
            })
            .collect();
        for t in m.indices.chunks(3) {
            tris.push([id[t[0] as usize], id[t[1] as usize], id[t[2] as usize]]);
        }
    }
    (points, tris)
}

/// Whether each edge of `tris` borders two of them, once each way.
fn closed(tris: &[[u32; 3]]) -> bool {
    let mut edges: BTreeMap<(u32, u32), i32> = BTreeMap::new();
    for t in tris {
        for k in 0..3 {
            let (a, b) = (t[k], t[(k + 1) % 3]);
            if a == b {
                continue;
            }
            *edges.entry((a.min(b), a.max(b))).or_default() += if a < b { 1 } else { -1 };
        }
    }
    edges.values().all(|&v| v == 0)
}

fn face_normal(p: &[[f32; 3]], t: [u32; 3]) -> [f32; 3] {
    let (a, b, c) = (p[t[0] as usize], p[t[1] as usize], p[t[2] as usize]);
    let (e1, e2) = (sub(b, a), sub(c, a));
    [
        e1[1] * e2[2] - e1[2] * e2[1],
        e1[2] * e2[0] - e1[0] * e2[2],
        e1[0] * e2[1] - e1[1] * e2[0],
    ]
}

#[test]
fn a_ball_meshes_to_its_sphere_closed_and_facing_out() {
    let mut field = VoxelField::new(0.25, None);
    let c = [4.1, 3.9, 4.0];
    field.apply(&ball(c, 2.6, BrushOp::Add, 3));
    let keys = field.take_dirty();
    let (p, tris) = whole(&field, &keys);
    assert!(tris.len() > 500, "{} triangles", tris.len());
    assert!(closed(&tris));
    for q in &p {
        let r = sqrt(dot(sub(*q, c), sub(*q, c)));
        assert!((r - 2.6).abs() < 0.03, "a vertex {r} from the centre");
    }
    for &t in &tris {
        let n = face_normal(&p, t);
        let m: [f32; 3] = core::array::from_fn(|i| {
            (p[t[0] as usize][i] + p[t[1] as usize][i] + p[t[2] as usize][i]) / 3.0
        });
        assert!(dot(n, sub(m, c)) > 0.0, "a triangle faces in");
    }
    let m = field.mesh([0, 0, 0]);
    assert!(m.materials.iter().all(|&k| k == 3));
    for (q, n) in m.positions.iter().zip(&m.normals) {
        let out = sub(*q, c);
        assert!(dot(*n, out) / sqrt(dot(out, out)) > 0.95);
    }
}

#[test]
fn a_box_keeps_its_corners_and_edges() {
    let mut field = VoxelField::new(0.5, None);
    let (centre, half) = ([3.3, 2.2, 3.7], [1.6, 1.1, 0.9]);
    field.apply(&Brush {
        shape: BrushShape::Box { centre, half },
        op: BrushOp::Add,
        material: 1,
    });
    let keys = field.take_dirty();
    let (p, tris) = whole(&field, &keys);
    assert!(closed(&tris));
    for sx in [-1.0, 1.0] {
        for sy in [-1.0, 1.0] {
            for sz in [-1.0, 1.0] {
                let corner = [
                    centre[0] + sx * half[0],
                    centre[1] + sy * half[1],
                    centre[2] + sz * half[2],
                ];
                let nearest = p
                    .iter()
                    .map(|q| sqrt(dot(sub(*q, corner), sub(*q, corner))))
                    .fold(f32::MAX, f32::min);
                // Sampled, a corner's faces blend in the samples about
                // it: to a quarter of a cell.
                assert!(nearest < 0.125, "the corner {corner:?} {nearest} off");
            }
        }
    }
    // Every vertex on the box's surface, to a tenth of a cell.
    for q in &p {
        let d = BrushShape::Box { centre, half }.distance(*q);
        assert!(d.abs() < 0.05, "{q:?} {d} off");
    }
}

#[test]
fn chunks_meet_across_their_faces_vertex_for_vertex() {
    let mut field = VoxelField::new(0.2, None);
    // A ball over the corner of eight chunks, a hollow in it.
    let side = 0.2 * CHUNK as f32;
    let c = [side + 0.03, side - 0.05, side + 0.07];
    field.apply(&ball(c, 3.0, BrushOp::Add, 2));
    field.apply(&ball(c, 1.2, BrushOp::Carve, 0));
    let keys = field.take_dirty();
    assert!(keys.len() >= 8);
    let (p, tris) = whole(&field, &keys);
    assert!(closed(&tris), "the chunks' meshes leave a seam");
    let inner = p
        .iter()
        .filter(|q| (sqrt(dot(sub(**q, c), sub(**q, c))) - 1.2).abs() < 0.03)
        .count();
    assert!(inner > 100, "the hollow's {inner} vertices");
}

/// Every chunk's mesh of `chunks`, welded as [`whole`] does.
fn whole_lod(field: &VoxelField, chunks: &[LodChunk]) -> (Vec<[f32; 3]>, Vec<[u32; 3]>) {
    let mut ids: BTreeMap<[u32; 3], u32> = BTreeMap::new();
    let mut points = Vec::new();
    let mut tris = Vec::new();
    for &c in chunks {
        let m = field.lod_samples(c).mesh();
        let id: Vec<u32> = m
            .positions
            .iter()
            .map(|p| {
                let next = ids.len() as u32;
                *ids.entry(p.map(f32::to_bits)).or_insert_with(|| {
                    points.push(*p);
                    next
                })
            })
            .collect();
        for t in m.indices.chunks(3) {
            tris.push([id[t[0] as usize], id[t[1] as usize], id[t[2] as usize]]);
        }
    }
    (points, tris)
}

#[test]
fn chunks_of_two_levels_meet_closed_where_they_touch() {
    // From the eye in the middle of chunk 0, level 0 reaches x = 38.4 and
    // level 1 x = 76.8 (chunks 6.4 m a side, a level split within four of
    // its own below it).
    let eye = [3.2, 3.2, 3.2];
    for x in [38.4f32, 76.8] {
        let mut field = VoxelField::new(0.2, None);
        let c = [x + 0.03, 3.15, 3.27];
        field.apply(&ball(c, 3.0, BrushOp::Add, 2));
        field.apply(&ball(c, 1.4, BrushOp::Carve, 0));
        let chunks = field.lod_chunks(eye, 0.0);
        let levels: BTreeSet<u8> = chunks.iter().map(|c| c.level).collect();
        assert_eq!(levels.len(), 2, "{levels:?} about {x}");
        assert!(chunks.iter().any(|c| c.around.iter().any(|&r| r != 0)));
        let (p, tris) = whole_lod(&field, &chunks);
        assert!(tris.len() > 200, "{} triangles", tris.len());
        assert!(closed(&tris), "the levels' meshes leave a seam about {x}");
        // Facing out, as one level's do.
        let out = tris
            .iter()
            .filter(|t| {
                let m = sub(p[t[0] as usize], c);
                let f = face_normal(&p, **t);
                let r = sqrt(dot(m, m));
                dot(f, m) * if r > 2.2 { 1.0 } else { -1.0 } > 0.0
            })
            .count();
        assert!(
            out * 10 > tris.len() * 9,
            "{out} of {} face out",
            tris.len()
        );
    }
}

#[test]
fn at_level_0_alone_a_chunk_meshes_as_it_did() {
    let mut field = VoxelField::new(0.2, None);
    let side = 0.2 * CHUNK as f32;
    let c = [side + 0.03, side - 0.05, side + 0.07];
    field.apply(&ball(c, 3.0, BrushOp::Add, 2));
    let chunks = field.lod_chunks(c, 0.0);
    assert!(chunks.iter().all(|c| c.level == 0 && c.around == [0; 27]));
    for chunk in chunks {
        assert_eq!(field.lod_samples(chunk).mesh(), field.mesh(chunk.key));
    }
}

#[test]
fn the_ground_reads_where_no_chunk_holds_it_and_a_carve_digs_it() {
    let mut field = VoxelField::new(0.5, Some(1.3));
    assert_eq!(field.chunks().count(), 0);
    let keys = field.chunks_near([0.0, 1.3, 0.0], 10.0);
    assert!(keys.contains(&[0, 0, 0]) && keys.contains(&[-1, 0, -1]));
    let m = field.mesh([0, 0, 0]);
    assert!(!m.indices.is_empty());
    for (q, n) in m.positions.iter().zip(&m.normals) {
        // To the byte's step, a 64th of a cell.
        assert!((q[1] - 1.3).abs() < 0.5 / 128.0, "{q:?}");
        assert!(n[1] > 0.999);
    }
    // Straight down, the ground; then into a pit dug out of it.
    let down = [0.0, -1.0, 0.0];
    let hit = field.raycast([5.0, 6.0, 5.0], down, 20.0).unwrap();
    assert!((hit - 4.7).abs() < 0.02, "{hit}");
    field.apply(&ball([5.0, 1.3, 5.0], 1.0, BrushOp::Carve, 0));
    let hit = field.raycast([5.0, 6.0, 5.0], down, 20.0).unwrap();
    assert!((hit - 5.7).abs() < 0.05, "{hit}");
    // The pit's chunk, and the one below: its solid's distances, held to
    // two cells, the pit's floor nears.
    assert_eq!(field.take_dirty(), alloc::vec![[0, -1, 0], [0, 0, 0]]);
    assert_eq!(field.chunks().count(), 2);
    // Air carved from air holds nothing.
    field.apply(&ball([5.0, 30.0, 5.0], 1.0, BrushOp::Carve, 0));
    assert_eq!(field.chunks().count(), 2);
    assert!(field.take_dirty().is_empty());
}

#[test]
fn paint_turns_the_solid_it_reaches() {
    let mut field = VoxelField::new(0.5, Some(0.0));
    field.apply(&Brush {
        shape: BrushShape::Sphere {
            centre: [4.0, 0.0, 4.0],
            radius: 2.0,
        },
        op: BrushOp::Paint,
        material: 7,
    });
    let m = field.mesh([0, -1, 0]);
    let m2 = field.mesh([0, 0, 0]);
    let painted: Vec<[f32; 3]> = m
        .positions
        .iter()
        .chain(&m2.positions)
        .zip(m.materials.iter().chain(&m2.materials))
        .filter(|(_, k)| **k == 7)
        .map(|(p, _)| *p)
        .collect();
    assert!(!painted.is_empty());
    for p in &painted {
        let r = sqrt((p[0] - 4.0).powi(2) + (p[2] - 4.0).powi(2));
        assert!(r < 2.3, "{p:?}");
    }
    // Its surface unmoved.
    assert!(
        m.positions
            .iter()
            .chain(&m2.positions)
            .all(|p| p[1].abs() < 1e-4)
    );
}

#[test]
#[ignore]
fn how_long_a_chunk_takes_to_mesh() {
    let mut field = VoxelField::new(0.25, None);
    let side = 0.25 * CHUNK as f32;
    field.fill([0.0; 3], [side; 3], |p| {
        let h = 4.0 + 0.8 * libm::sinf(p[0] * 0.9) * libm::cosf(p[2] * 0.7);
        (p[1] - h, 1)
    });
    field.take_dirty();
    let t = std::time::Instant::now();
    let mut tris = 0;
    for _ in 0..50 {
        tris = field.mesh([0, 0, 0]).indices.len() / 3;
    }
    std::eprintln!("a chunk of {tris} triangles: {:?}", t.elapsed() / 50);
    let t = std::time::Instant::now();
    for k in 0..50 {
        field.apply(&ball(
            [4.0, 4.0, 4.0 + k as f32 * 0.01],
            1.0,
            BrushOp::Carve,
            0,
        ));
    }
    std::eprintln!("a carve: {:?}", t.elapsed() / 50);
}
