use super::*;
use crate::scene3d::Shape;

/// A flat grid `n` cells a side over `-1..1` in `xz`; where `seamed`, the
/// right half its own vertices along `x = 0`, a seam.
fn grid(n: u32, seamed: bool) -> (Vec<[f32; 3]>, Vec<u32>, Vec<bool>) {
    let mut positions = Vec::new();
    let mut right = Vec::new();
    let mut index = HashMap::new();
    let mut vertex = |x: u32, y: u32, side: bool| {
        let side = seamed && side;
        *index.entry((x, y, side)).or_insert_with(|| {
            positions.push([
                x as f32 / n as f32 * 2.0 - 1.0,
                0.0,
                y as f32 / n as f32 * 2.0 - 1.0,
            ]);
            right.push(side);
            positions.len() as u32 - 1
        })
    };
    let mut indices = Vec::new();
    for y in 0..n {
        for x in 0..n {
            let side = x >= n / 2;
            let [a, b, c, d] = [
                vertex(x, y, side),
                vertex(x + 1, y, side),
                vertex(x + 1, y + 1, side),
                vertex(x, y + 1, side),
            ];
            indices.extend([a, c, b, a, d, c]);
        }
    }
    (positions, indices, right)
}

fn area(positions: &[[f32; 3]], indices: &[u32]) -> f64 {
    indices
        .as_chunks::<3>()
        .0
        .iter()
        .map(|t| {
            let [a, b, c] = t.map(|v| positions[v as usize]);
            length(cross(sub(b, a), sub(c, a))) * 0.5
        })
        .sum()
}

#[test]
fn a_flat_grid_comes_down_to_a_few_triangles_in_place() {
    let (positions, indices, _) = grid(16, false);
    let s = simplify(&positions, &indices, 2, 1e-3);
    assert!(s.indices.len() / 3 <= 8, "{}", s.indices.len() / 3);
    assert!(s.error < 1e-4, "{}", s.error);
    // Its outline kept: the same area, every triangle facing up.
    assert!((area(&positions, &s.indices) - 4.0).abs() < 1e-4);
    for t in s.indices.as_chunks::<3>().0 {
        let [a, b, c] = t.map(|v| positions[v as usize]);
        assert!(cross(sub(b, a), sub(c, a))[1] > 0.0, "{t:?}");
    }
}

#[test]
fn a_seam_keeps_its_line() {
    let (positions, indices, right) = grid(16, true);
    let s = simplify(&positions, &indices, 2, 1e-3);
    assert!(s.indices.len() / 3 < 40, "{}", s.indices.len() / 3);
    assert!((area(&positions, &s.indices) - 4.0).abs() < 1e-4);
    // No triangle reaches across: each side's corners are its own.
    for t in s.indices.as_chunks::<3>().0 {
        let sides = t.map(|v| right[v as usize]);
        assert!(sides[0] == sides[1] && sides[1] == sides[2], "{t:?}");
    }
}

#[test]
fn a_sphere_keeps_its_shape_at_a_quarter() {
    let (vertices, indices) = Shape::Sphere.geometry();
    let positions: Vec<[f32; 3]> = vertices.iter().map(|v| v.position).collect();
    let indices: Vec<u32> = indices.iter().map(|&i| u32::from(i)).collect();
    let full = indices.len() / 3;
    let s = simplify(&positions, &indices, full / 4, 0.1);
    let kept = s.indices.len() / 3;
    assert!(kept <= full / 4 + full / 20, "{kept} of {full}");
    // Its error is how far the sphere's points lie from it, at most.
    let worst = positions
        .iter()
        .map(|&p| {
            s.indices
                .as_chunks::<3>()
                .0
                .iter()
                .map(|t| {
                    let [a, b, c] = t.map(|v| positions[v as usize]);
                    to_triangle(p, a, b, c)
                })
                .fold(f64::MAX, f64::min)
        })
        .fold(0.0, f64::max);
    assert!(
        (worst - f64::from(s.error)).abs() < 1e-5,
        "{worst} {}",
        s.error
    );
    assert!(s.error > 0.0 && s.error < 0.05, "{}", s.error);
    // Every triangle still faces out, and the surface keeps most of its
    // area.
    for t in s.indices.as_chunks::<3>().0 {
        let [a, b, c] = t.map(|v| positions[v as usize]);
        let n = cross(sub(b, a), sub(c, a));
        let m = [a, b, c].iter().fold([0.0; 3], |m, p| {
            [
                m[0] + f64::from(p[0]),
                m[1] + f64::from(p[1]),
                m[2] + f64::from(p[2]),
            ]
        });
        assert!(dot(n, m) > 0.0, "{t:?} faces in");
    }
    let (was, now) = (area(&positions, &indices), area(&positions, &s.indices));
    assert!(now > was * 0.9 && now <= was * 1.001, "{now} of {was}");
}

#[test]
fn no_error_allowed_collapses_nothing_curved() {
    let (vertices, indices) = Shape::Sphere.geometry();
    let positions: Vec<[f32; 3]> = vertices.iter().map(|v| v.position).collect();
    let indices: Vec<u32> = indices.iter().map(|&i| u32::from(i)).collect();
    let s = simplify(&positions, &indices, 0, 0.0);
    // The poles' slivers may go; the curved surface stays.
    assert!(s.indices.len() * 10 > indices.len() * 9);
}

#[test]
fn a_cube_is_as_simple_as_it_gets() {
    let (vertices, indices) = Shape::Cube.geometry();
    let positions: Vec<[f32; 3]> = vertices.iter().map(|v| v.position).collect();
    let indices: Vec<u32> = indices.iter().map(|&i| u32::from(i)).collect();
    let s = simplify(&positions, &indices, 0, 1.0);
    assert_eq!(s.indices.len(), indices.len());
    assert_eq!(s.error, 0.0);
}

#[test]
fn broken_triangles_are_dropped() {
    let positions = [[0.0; 3], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]];
    let s = simplify(&positions, &[0, 1, 2, 0, 1, 7, 0, 0, 1], 10, 0.0);
    assert_eq!(s.indices, [0, 1, 2]);
}

#[test]
fn a_wavy_sheet_comes_down_by_its_curvature() {
    // A sheet rippled along `x` alone: the ripples keep their columns of
    // points, the straight runs along `z` go.
    let n = 48;
    let (mut positions, indices, _) = grid(n, false);
    for p in &mut positions {
        p[1] = (p[0] * 3.0).sin() * 0.2;
    }
    let s = simplify(&positions, &indices, 0, 0.01);
    let kept = s.indices.len() / 3;
    assert!(kept * 8 < indices.len() / 3, "{kept}");
    assert!(s.error <= 0.01 && s.error > 0.0, "{}", s.error);
}

#[test]
#[ignore]
fn how_long_simplifying_takes() {
    for n in [64, 128, 256] {
        let (mut positions, indices, _) = grid(n, true);
        for p in &mut positions {
            p[1] = (p[0] * 3.0).sin() * (p[2] * 2.0).cos() * 0.2;
        }
        let t = std::time::Instant::now();
        let s = simplify(&positions, &indices, indices.len() / 3 / 20, 0.05);
        println!(
            "{} triangles to {} ({:.4}) in {:.1} ms",
            indices.len() / 3,
            s.indices.len() / 3,
            s.error,
            t.elapsed().as_secs_f64() * 1e3
        );
    }
}

#[test]
fn a_lone_triangle_is_kept() {
    let positions = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]];
    let s = simplify(&positions, &[0, 1, 2], 0, 10.0);
    assert_eq!(s.indices, [0, 1, 2]);
    assert_eq!(s.error, 0.0);
}
