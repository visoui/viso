use viso_gpu::scene::SceneVertex;

use super::super::Shape;
use super::super::group::SceneMesh;

fn shape(s: Shape) -> SceneMesh {
    let (vertices, indices) = s.geometry();
    let indices: Vec<u32> = indices.into_iter().map(u32::from).collect();
    SceneMesh::new(vertices, &[], &indices)
}

/// A torus about `y`, `rings` around and `sides` about its tube, its
/// vertices shared but along the tube's inner seam where `split`: there
/// each position two vertices, apart in their texture coordinates.
fn torus(rings: u32, sides: u32, split: bool) -> SceneMesh {
    let (big, small) = (1.0f32, 0.35f32);
    let mut vertices = Vec::new();
    let column = sides + u32::from(split);
    for i in 0..rings {
        let a = i as f32 / rings as f32 * core::f32::consts::TAU;
        for j in 0..column {
            let b = (j % sides) as f32 / sides as f32 * core::f32::consts::TAU;
            let n = [a.cos() * b.cos(), b.sin(), a.sin() * b.cos()];
            vertices.push(SceneVertex {
                position: [
                    a.cos() * (big + small * b.cos()),
                    small * b.sin(),
                    a.sin() * (big + small * b.cos()),
                ],
                normal: n,
                uv: [i as f32, j as f32],
                tangent: [1.0, 0.0, 0.0, 1.0],
            });
        }
    }
    let at = |i: u32, j: u32| {
        let j = if split { j } else { j % sides };
        (i % rings) * column + j
    };
    let mut indices = Vec::new();
    for i in 0..rings {
        for j in 0..sides {
            let (a, b, c, d) = (at(i, j), at(i + 1, j), at(i + 1, j + 1), at(i, j + 1));
            indices.extend([a, c, b, a, d, c]);
        }
    }
    SceneMesh::new(vertices, &[], &indices)
}

/// A sphere's shape pushed in and out by ripples.
fn bumpy() -> SceneMesh {
    let mut m = shape(Shape::Sphere);
    for v in &mut m.vertices {
        let p = v.position;
        let k = 1.0 + 0.12 * (p[0] * 7.0).sin() * (p[1] * 5.0).cos() * (p[2] * 6.0).sin();
        v.position = p.map(|c| c * k);
    }
    m
}

/// How far `u`'s layout strays from its surface: its triangles' mean
/// stretch across over along (the ratio of their layout's two singular
/// values, 1 where a triangle keeps its angles), and their texels' mean
/// spread from the whole's density (the mean of `|ln d / D|`), each
/// weighed by their area.
fn stretch(u: &super::Unwrapped) -> (f32, f32) {
    let m = &u.mesh;
    let size = [u.size[0] as f32, u.size[1] as f32];
    let mut sum = 0.0f64;
    let (mut area3, mut area2) = (0.0f64, 0.0f64);
    let mut density = Vec::new();
    for t in m.indices.as_chunks::<3>().0 {
        let p = t.map(|i| m.vertices[i as usize].position);
        let q = t.map(|i| {
            let e = m.extras[i as usize].uv1;
            [e[0] * size[0], e[1] * size[1]]
        });
        let (s1, s2) = (
            [q[1][0] - q[0][0], q[1][1] - q[0][1]],
            [q[2][0] - q[0][0], q[2][1] - q[0][1]],
        );
        let a2: f32 = 0.5 * (s1[0] * s2[1] - s1[1] * s2[0]);
        if a2.abs() < 1e-12 {
            continue;
        }
        // The surface's derivatives along u and v.
        let d = |k: usize| {
            let (e1, e2) = (p[1][k] - p[0][k], p[2][k] - p[0][k]);
            (
                (e1 * s2[1] - e2 * s1[1]) / (2.0 * a2),
                (e2 * s1[0] - e1 * s2[0]) / (2.0 * a2),
            )
        };
        let (dx, dy, dz) = (d(0), d(1), d(2));
        let su = dx.0 * dx.0 + dy.0 * dy.0 + dz.0 * dz.0;
        let sv = dx.1 * dx.1 + dy.1 * dy.1 + dz.1 * dz.1;
        let cr = {
            let e1 = [p[1][0] - p[0][0], p[1][1] - p[0][1], p[1][2] - p[0][2]];
            let e2 = [p[2][0] - p[0][0], p[2][1] - p[0][1], p[2][2] - p[0][2]];
            let c = [
                e1[1] * e2[2] - e1[2] * e2[1],
                e1[2] * e2[0] - e1[0] * e2[2],
                e1[0] * e2[1] - e1[1] * e2[0],
            ];
            0.5 * (c[0] * c[0] + c[1] * c[1] + c[2] * c[2]).sqrt()
        };
        let suv = dx.0 * dx.1 + dy.0 * dy.1 + dz.0 * dz.1;
        let (mid, rad) = (
            (su + sv) * 0.5,
            (((su - sv) * 0.5).powi(2) + suv * suv).sqrt(),
        );
        let (l1, l2) = (mid + rad, (mid - rad).max(1e-20));
        sum += f64::from(cr) * f64::from((l1 / l2).sqrt());
        area3 += f64::from(cr);
        area2 += f64::from(a2.abs());
        density.push((cr, (a2.abs() / cr).ln()));
    }
    let mean = (area2 / area3).ln() as f32;
    let spread: f64 = density
        .iter()
        .map(|&(a, d)| f64::from(a) * f64::from((d - mean).abs()))
        .sum::<f64>()
        / area3;
    ((sum / area3) as f32, spread as f32)
}

/// How many texel centres two of `u`'s triangles both cover.
fn overlaps(u: &super::Unwrapped) -> usize {
    let (w, h) = (u.size[0] as usize, u.size[1] as usize);
    let mut cover = vec![0u8; w * h];
    let m = &u.mesh;
    for t in m.indices.as_chunks::<3>().0 {
        let q = t.map(|i| {
            let e = m.extras[i as usize].uv1;
            [e[0] * w as f32, e[1] * h as f32]
        });
        let area =
            (q[1][0] - q[0][0]) * (q[2][1] - q[0][1]) - (q[1][1] - q[0][1]) * (q[2][0] - q[0][0]);
        if area.abs() < 1e-9 {
            continue;
        }
        let x0 = q
            .iter()
            .map(|c| c[0])
            .fold(f32::MAX, f32::min)
            .floor()
            .max(0.0) as usize;
        let x1 = (q.iter().map(|c| c[0]).fold(f32::MIN, f32::max).ceil() as usize).min(w);
        let y0 = q
            .iter()
            .map(|c| c[1])
            .fold(f32::MAX, f32::min)
            .floor()
            .max(0.0) as usize;
        let y1 = (q.iter().map(|c| c[1]).fold(f32::MIN, f32::max).ceil() as usize).min(h);
        for y in y0..y1 {
            for x in x0..x1 {
                let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
                let e = |a: [f32; 2], b: [f32; 2]| {
                    ((b[0] - a[0]) * (py - a[1]) - (b[1] - a[1]) * (px - a[0])) / area
                };
                let k = [e(q[0], q[1]), e(q[1], q[2]), e(q[2], q[0])];
                if k.iter().all(|&v| v > 1e-6) {
                    cover[y * w + x] = cover[y * w + x].saturating_add(1);
                }
            }
        }
    }
    cover.iter().filter(|&&c| c > 1).count()
}

/// The share of `u`'s texels its triangles cover.
fn used(u: &super::Unwrapped) -> f32 {
    let m = &u.mesh;
    let mut a = 0.0f32;
    for t in m.indices.as_chunks::<3>().0 {
        let q = t.map(|i| m.extras[i as usize].uv1);
        a += 0.5
            * ((q[1][0] - q[0][0]) * (q[2][1] - q[0][1])
                - (q[1][1] - q[0][1]) * (q[2][0] - q[0][0]))
                .abs();
    }
    a
}

/// A ramp winding twice about `y`: every normal near up, its turns over
/// one another.
fn spiral() -> SceneMesh {
    let (steps, turns) = (96u32, 2.0f32);
    let mut vertices = Vec::new();
    for i in 0..=steps {
        let a = i as f32 / steps as f32 * turns * core::f32::consts::TAU;
        let y = i as f32 / steps as f32 * 2.0;
        for r in [0.5f32, 1.5] {
            vertices.push(SceneVertex {
                position: [a.cos() * r, y, a.sin() * r],
                normal: [0.0, 1.0, 0.0],
                uv: [0.0; 2],
                tangent: [1.0, 0.0, 0.0, 1.0],
            });
        }
    }
    let mut indices = Vec::new();
    for i in 0..steps {
        let (a, b, c, d) = (2 * i, 2 * i + 1, 2 * i + 3, 2 * i + 2);
        indices.extend([a, c, b, a, d, c]);
    }
    SceneMesh::new(vertices, &[], &indices)
}

#[test]
fn curved_meshes_lay_out_keeping_their_angles_in_few_charts() {
    for (name, mesh, charts) in [
        ("sphere", shape(Shape::Sphere), 8),
        ("capsule", shape(Shape::Capsule), 8),
        ("cylinder", shape(Shape::Cylinder), 6),
        ("cone", shape(Shape::Cone), 6),
        ("torus", torus(48, 24, false), 12),
        ("bumpy", bumpy(), 16),
    ] {
        let u = mesh.unwrap(0.01, 4096);
        let (across, spread) = stretch(&u);
        assert!(u.charts <= charts, "{name}: {} charts", u.charts);
        assert!(across < 1.05, "{name}: stretched {across} across");
        assert!(spread < 0.11, "{name}: texels spread {spread}");
        assert_eq!(overlaps(&u), 0, "{name}");
        assert!(used(&u) > 0.35, "{name}: {} of the map used", used(&u));
        assert_eq!(u.mesh.indices().len(), mesh.indices().len());
    }
}

#[test]
fn a_chart_over_itself_is_parted_until_none_overlaps() {
    let mesh = spiral();
    let u = mesh.unwrap(0.02, 4096);
    assert!(u.charts >= 2, "{} charts", u.charts);
    assert_eq!(overlaps(&u), 0);
    assert!(stretch(&u).0 < 1.01);
}

#[test]
fn a_seam_of_split_vertices_charts_across() {
    // The torus's vertices split along its tube's seam for its texture:
    // a chart takes both sides of it.
    let mesh = torus(48, 24, true);
    let u = mesh.unwrap(0.01, 4096);
    let seam: Vec<[f32; 3]> = mesh
        .vertices()
        .iter()
        .enumerate()
        .filter(|(i, v)| {
            mesh.vertices()[..*i]
                .iter()
                .any(|w| w.position == v.position && w.uv != v.uv)
        })
        .map(|(_, v)| v.position)
        .collect();
    assert_eq!(seam.len(), 48, "the torus splits along a seam");
    // Where it splits, its layout's points of one position coincide.
    let points = |p: [f32; 3]| -> Vec<[f32; 2]> {
        u.mesh
            .vertices()
            .iter()
            .zip(&u.mesh.extras)
            .filter(|(v, _)| v.position == p)
            .map(|(_, e)| e.uv1)
            .collect()
    };
    let joined = seam
        .iter()
        .filter(|&&p| {
            let q = points(p);
            q.iter()
                .all(|a| (a[0] - q[0][0]).abs() < 1e-6 && (a[1] - q[0][1]).abs() < 1e-6)
        })
        .count();
    assert!(joined * 2 > seam.len(), "{joined} of {} joined", seam.len());
}

#[test]
fn broken_triangles_lay_out_without_harm() {
    let v = |x: f32, y: f32, z: f32| SceneVertex {
        position: [x, y, z],
        normal: [0.0, 1.0, 0.0],
        uv: [0.0; 2],
        tangent: [1.0, 0.0, 0.0, 1.0],
    };
    // A sliver of no area, a triangle on one point, and a sound one.
    let mesh = SceneMesh::new(
        vec![
            v(0.0, 0.0, 0.0),
            v(1.0, 0.0, 0.0),
            v(2.0, 0.0, 0.0),
            v(0.0, 0.0, 1.0),
        ],
        &[],
        &[0, 1, 2, 0, 0, 0, 0, 3, 1],
    );
    let u = mesh.unwrap(0.1, 256);
    assert_eq!(u.mesh.indices().len(), 9);
    for e in &u.mesh.extras {
        assert!(
            e.uv1
                .iter()
                .all(|c| c.is_finite() && (0.0..=1.0).contains(c)),
            "{e:?}"
        );
    }
}
