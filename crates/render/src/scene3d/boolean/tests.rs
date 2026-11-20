use std::collections::HashMap;

use viso_gpu::scene::SceneVertex;
use viso_math::{Mat4, Quat, Vec3};

use super::super::Shape;
use super::super::group::SceneMesh;
use super::Boolean;

fn cube(color: [f32; 4]) -> SceneMesh {
    let (vertices, indices) = Shape::Cube.geometry();
    let indices: Vec<u32> = indices.into_iter().map(u32::from).collect();
    let colors = vec![color; vertices.len()];
    SceneMesh::new(vertices, &colors, &indices)
}

/// A unit sphere of an icosahedron's faces halved along each edge
/// `levels` times, its vertices shared.
fn ball(levels: u32, color: [f32; 4]) -> SceneMesh {
    let t = (1.0 + 5f32.sqrt()) / 2.0;
    let mut p: Vec<[f32; 3]> = vec![
        [-1.0, t, 0.0],
        [1.0, t, 0.0],
        [-1.0, -t, 0.0],
        [1.0, -t, 0.0],
        [0.0, -1.0, t],
        [0.0, 1.0, t],
        [0.0, -1.0, -t],
        [0.0, 1.0, -t],
        [t, 0.0, -1.0],
        [t, 0.0, 1.0],
        [-t, 0.0, -1.0],
        [-t, 0.0, 1.0],
    ];
    let mut f: Vec<[u32; 3]> = vec![
        [0, 11, 5],
        [0, 5, 1],
        [0, 1, 7],
        [0, 7, 10],
        [0, 10, 11],
        [1, 5, 9],
        [5, 11, 4],
        [11, 10, 2],
        [10, 7, 6],
        [7, 1, 8],
        [3, 9, 4],
        [3, 4, 2],
        [3, 2, 6],
        [3, 6, 8],
        [3, 8, 9],
        [4, 9, 5],
        [2, 4, 11],
        [6, 2, 10],
        [8, 6, 7],
        [9, 8, 1],
    ];
    let norm = |v: [f32; 3]| {
        let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
        v.map(|c| c / l)
    };
    for v in &mut p {
        *v = norm(*v);
    }
    for _ in 0..levels {
        let mut mid: HashMap<(u32, u32), u32> = HashMap::new();
        let mut next = Vec::new();
        for t in &f {
            let mut m = |a: u32, b: u32| {
                *mid.entry((a.min(b), a.max(b))).or_insert_with(|| {
                    let (x, y) = (p[a as usize], p[b as usize]);
                    p.push(norm(core::array::from_fn(|k| (x[k] + y[k]) * 0.5)));
                    p.len() as u32 - 1
                })
            };
            let (ab, bc, ca) = (m(t[0], t[1]), m(t[1], t[2]), m(t[2], t[0]));
            next.extend([[t[0], ab, ca], [t[1], bc, ab], [t[2], ca, bc], [ab, bc, ca]]);
        }
        f = next;
    }
    let vertices: Vec<SceneVertex> = p
        .iter()
        .map(|&q| SceneVertex {
            position: q,
            normal: q,
            uv: [q[0], q[1]],
            tangent: [1.0, 0.0, 0.0, 1.0],
        })
        .collect();
    let colors = vec![color; vertices.len()];
    let indices: Vec<u32> = f.into_iter().flatten().collect();
    SceneMesh::new(vertices, &colors, &indices)
}

fn placed(at: [f32; 3], scale: f32) -> Mat4 {
    Mat4::from_translation(Vec3::new(at[0], at[1], at[2]))
        .mul(&Mat4::from_scale(Vec3::splat(scale)))
}

fn positions(m: &SceneMesh) -> Vec<[[f32; 3]; 3]> {
    m.indices()
        .as_chunks::<3>()
        .0
        .iter()
        .map(|t| t.map(|i| m.vertices()[i as usize].position))
        .collect()
}

/// Whether every edge borders two triangles, once each way, its ends
/// matched by position.
fn closed(m: &SceneMesh) -> bool {
    let mut edges: HashMap<([u32; 3], [u32; 3]), i32> = HashMap::new();
    for t in positions(m) {
        for k in 0..3 {
            let (a, b) = (t[k].map(f32::to_bits), t[(k + 1) % 3].map(f32::to_bits));
            if a < b {
                *edges.entry((a, b)).or_default() += 1;
            } else {
                *edges.entry((b, a)).or_default() -= 1;
            }
        }
    }
    edges.values().all(|&v| v == 0)
}

/// The volume it bounds.
fn volume(m: &SceneMesh) -> f64 {
    positions(m)
        .iter()
        .map(|[a, b, c]| {
            let [a, b, c] = [a, b, c].map(|v| v.map(f64::from));
            (a[0] * (b[1] * c[2] - b[2] * c[1]) - a[1] * (b[0] * c[2] - b[2] * c[0])
                + a[2] * (b[0] * c[1] - b[1] * c[0]))
                / 6.0
        })
        .sum()
}

const RED: [f32; 4] = [1.0, 0.0, 0.0, 1.0];
const BLUE: [f32; 4] = [0.0, 0.0, 1.0, 1.0];

#[test]
fn a_cube_and_a_ball_add_and_part_closed_to_their_volumes() {
    let (a, b) = (cube(RED), ball(3, BLUE));
    let place = placed([0.7, 0.5, 0.3], 1.2);
    let (va, vb) = (volume(&a), volume(&b) * 1.2f64.powi(3));
    let union = a.boolean(Boolean::Union, &b, place);
    let both = a.boolean(Boolean::Intersect, &b, place);
    let less = a.boolean(Boolean::Subtract, &b, place);
    for (name, m) in [
        ("union", &union),
        ("intersection", &both),
        ("difference", &less),
    ] {
        assert!(closed(m), "the {name} is open");
    }
    let (vu, vi, vs) = (volume(&union), volume(&both), volume(&less));
    assert!(vi > 1.0 && vi < vb, "{vi}");
    assert!(
        (vu + vi - va - vb).abs() < 1e-3,
        "{vu} + {vi} against {va} + {vb}"
    );
    assert!((vs - (va - vi)).abs() < 1e-3, "{vs} against {va} - {vi}");
}

#[test]
fn cubes_sharing_faces_join_and_part_along_them() {
    let a = cube(RED);
    // Half over it, three faces in its planes.
    let half = Mat4::from_translation(Vec3::new(1.0, 0.0, 0.0));
    for (op, want) in [
        (Boolean::Union, 12.0),
        (Boolean::Intersect, 4.0),
        (Boolean::Subtract, 4.0),
    ] {
        let m = a.boolean(op, &cube(BLUE), half);
        assert!(closed(&m), "{op:?} is open");
        assert!((volume(&m) - want).abs() < 1e-4, "{op:?}: {}", volume(&m));
    }
    // Face to face: the union one box, nothing between.
    let beside = Mat4::from_translation(Vec3::new(2.0, 0.0, 0.0));
    let m = a.boolean(Boolean::Union, &cube(BLUE), beside);
    assert!(closed(&m));
    assert!((volume(&m) - 16.0).abs() < 1e-4);
    for t in positions(&m) {
        let on_seam = t.iter().all(|p| (p[0] - 1.0).abs() < 1e-6);
        assert!(!on_seam, "a face left between them");
    }
    assert!(volume(&a.boolean(Boolean::Intersect, &cube(BLUE), beside)).abs() < 1e-6);
}

#[test]
fn a_hollow_cut_out_shows_the_cutter_s_colour_turned_inward() {
    let a = cube(RED);
    let m = a.boolean(
        Boolean::Subtract,
        &ball(2, BLUE),
        placed([0.0, 1.0, 0.0], 0.6),
    );
    assert!(closed(&m));
    let colors: Vec<[f32; 4]> = m.extras.iter().map(|e| e.rgba()).collect();
    let mut blue = 0;
    for (v, c) in m.vertices().iter().zip(&colors) {
        if c[2] > 0.5 {
            blue += 1;
            // On the ball, its normal toward the ball's centre.
            let d: [f32; 3] = core::array::from_fn(|k| v.position[k] - [0.0, 1.0, 0.0][k]);
            let r = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
            assert!((r - 0.6).abs() < 0.02, "{r}");
            let along = (d[0] * v.normal[0] + d[1] * v.normal[1] + d[2] * v.normal[2]) / r;
            assert!(along < -0.9, "{along}");
            assert!(v.position[1] <= 1.0 + 1e-5);
        }
    }
    assert!(blue > 20, "{blue} of the ball's vertices");
    // The cube less the half of the ball within it.
    let half = volume(&ball(2, BLUE)) * 0.6f64.powi(3) / 2.0;
    assert!((volume(&m) - (8.0 - half)).abs() < 1e-4, "{}", volume(&m));
}

#[test]
fn turned_and_scattered_they_keep_closed_and_to_their_volumes() {
    let shapes = [cube(RED), ball(2, BLUE)];
    let mut seed = 7u32;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed as f32 / u32::MAX as f32
    };
    for k in 0..24 {
        let (a, b) = (&shapes[k % 2], &shapes[(k / 2) % 2]);
        let axis = Vec3::new(next() - 0.5, next() - 0.5, next() - 0.5);
        let turn = Quat::from_axis_angle(axis.normalize(), next() * 6.0);
        let at = [next() * 2.0 - 1.0, next() * 2.0 - 1.0, next() * 2.0 - 1.0];
        let scale = 0.4 + next();
        let place = placed(at, scale).mul(&turn.to_mat4());
        let (va, vb) = (volume(a), volume(b) * f64::from(scale).powi(3));
        let union = a.boolean(Boolean::Union, b, place);
        let both = a.boolean(Boolean::Intersect, b, place);
        let less = a.boolean(Boolean::Subtract, b, place);
        for (name, m) in [
            ("union", &union),
            ("intersection", &both),
            ("difference", &less),
        ] {
            assert!(closed(m), "{k}: the {name} is open");
        }
        let (vu, vi, vs) = (volume(&union), volume(&both), volume(&less));
        assert!(
            (vu + vi - va - vb).abs() < 1e-3,
            "{k}: {vu} + {vi} against {va} + {vb}"
        );
        assert!(
            (vs - (va - vi)).abs() < 1e-3,
            "{k}: {vs} against {va} - {vi}"
        );
    }
}

#[test]
fn apart_they_add_as_both_and_cut_nothing() {
    let a = cube(RED);
    let far = placed([5.0, 0.0, 0.0], 1.0);
    let b = ball(1, BLUE);
    let union = a.boolean(Boolean::Union, &b, far);
    assert_eq!(union.indices().len(), a.indices().len() + b.indices().len());
    assert!(a.boolean(Boolean::Intersect, &b, far).indices().is_empty());
    let less = a.boolean(Boolean::Subtract, &b, far);
    assert_eq!(less.indices().len(), a.indices().len());
    assert!((volume(&less) - 8.0).abs() < 1e-5);
}

#[test]
#[ignore]
fn how_long_two_balls_take() {
    for (a, b, place) in [
        (ball(4, RED), ball(4, BLUE), placed([0.6, 0.3, 0.1], 0.9)),
        (ball(4, RED), ball(2, BLUE), placed([0.0, 1.0, 0.0], 0.2)),
        (ball(5, RED), ball(3, BLUE), placed([0.0, 1.0, 0.0], 0.1)),
    ] {
        // The fastest of thirty: the least the machine's other work added.
        let mut m = a.clone();
        let mut best = std::time::Duration::MAX;
        for _ in 0..30 {
            let t = std::time::Instant::now();
            m = a.boolean(Boolean::Subtract, &b, place);
            best = best.min(t.elapsed());
        }
        eprintln!(
            "{} less {} triangles to {} in {:?}",
            a.indices().len() / 3,
            b.indices().len() / 3,
            m.indices().len() / 3,
            best
        );
        assert!(closed(&m));
    }
}

#[test]
fn a_solid_with_itself_or_turned_onto_itself_is_itself() {
    let quarter = |axis: Vec3| Quat::from_axis_angle(axis, core::f32::consts::FRAC_PI_2).to_mat4();
    for a in [cube(RED), ball(2, RED)] {
        let v = volume(&a);
        // As it is, and turned a quarter: the cube onto itself to its
        // corners' precision, the ball's corners off its own.
        for place in [Mat4::IDENTITY, quarter(Vec3::new(0.0, 1.0, 0.0))] {
            for (op, want) in [
                (Boolean::Union, v),
                (Boolean::Intersect, v),
                (Boolean::Subtract, 0.0),
            ] {
                let m = a.boolean(op, &a, place);
                assert!(closed(&m), "{op:?} is open");
                if place == Mat4::IDENTITY || a.indices().len() == 36 {
                    assert!((volume(&m) - want).abs() < 1e-4, "{op:?}: {}", volume(&m));
                }
            }
        }
    }
}

#[test]
fn cuts_one_after_another_keep_closed() {
    let mut m = cube(RED);
    let mut v = volume(&m);
    for (k, at) in [
        [0.9, 0.9, 0.9],
        [-0.9, 0.2, 0.0],
        [0.0, -1.0, 0.4],
        [0.3, 0.3, 1.0],
    ]
    .into_iter()
    .enumerate()
    {
        let place = placed(at, 0.5 + 0.1 * k as f32);
        let b = ball(2, BLUE);
        let both = m.boolean(Boolean::Intersect, &b, place);
        m = m.boolean(Boolean::Subtract, &b, place);
        assert!(closed(&m), "cut {k} leaves it open");
        let vi = volume(&both);
        assert!((volume(&m) - (v - vi)).abs() < 1e-4, "cut {k}");
        v = volume(&m);
    }
}
