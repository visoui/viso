use viso_math::{Vec3, vec3};

use super::*;
use crate::scene3d::{Camera, Shape};

/// A cube turned by `turn` about `y`, scaled by `scale`, at `at`.
#[derive(Debug, Clone, Copy)]
struct Cube {
    turn: f32,
    scale: [f32; 3],
    at: [f32; 3],
}

impl Cube {
    fn rows(&self) -> [[f32; 4]; 3] {
        let (s, c) = self.turn.sin_cos();
        let [sx, sy, sz] = self.scale;
        let [x, y, z] = self.at;
        [
            [c * sx, 0.0, s * sz, x],
            [0.0, sy, 0.0, y],
            [-s * sx, 0.0, c * sz, z],
        ]
    }

    /// Whether the segment from `a` to `b`, short of `b`, passes through
    /// it.
    fn blocks(&self, a: [f32; 3], b: [f32; 3]) -> bool {
        let (s, c) = self.turn.sin_cos();
        // Into its own space: turned back, then scaled back.
        let local = |p: [f32; 3]| {
            let d = [p[0] - self.at[0], p[1] - self.at[1], p[2] - self.at[2]];
            [
                (c * d[0] - s * d[2]) / self.scale[0],
                d[1] / self.scale[1],
                (s * d[0] + c * d[2]) / self.scale[2],
            ]
        };
        let (p, q) = (local(a), local(b));
        let (mut t0, mut t1) = (0.0f32, 0.999f32);
        for k in 0..3 {
            let d = q[k] - p[k];
            if d.abs() < 1e-9 {
                if p[k].abs() > 1.0 {
                    return false;
                }
                continue;
            }
            let (mut u, mut v) = ((-1.0 - p[k]) / d, (1.0 - p[k]) / d);
            if u > v {
                core::mem::swap(&mut u, &mut v);
            }
            t0 = t0.max(u);
            t1 = t1.min(v);
        }
        t0 < t1
    }
}

fn cube() -> Occluder {
    let (vertices, indices) = Shape::Cube.geometry();
    let positions: Vec<[f32; 3]> = vertices.iter().map(|v| v.position).collect();
    let indices: Vec<u32> = indices.iter().map(|&i| u32::from(i)).collect();
    Occluder::new(&positions, &indices, false).expect("a cube occludes")
}

fn camera(eye: Vec3) -> Camera {
    Camera {
        eye,
        target: Vec3::ZERO,
        ..Camera::default()
    }
}

/// The map of `cubes` seen by `camera`, 320 by 180.
fn map(camera: &Camera, cubes: &[Cube]) -> OcclusionMap {
    let mut m = OcclusionMap::default();
    m.begin(&camera.view_proj(320.0 / 180.0), [320, 180]);
    let occluder = cube();
    for c in cubes {
        m.draw(&occluder, &c.rows(), Faces::Front);
    }
    m.finish();
    m
}

const WALL: Cube = Cube {
    turn: 0.0,
    scale: [2.0, 2.0, 0.1],
    at: [0.0; 3],
};

#[test]
fn a_cube_welds_into_neighbours_all_round() {
    let c = cube();
    assert_eq!(c.positions.len(), 8);
    assert_eq!(c.triangles(), 12);
    assert!(c.across.iter().flatten().all(|&u| u != NONE));
}

#[test]
fn a_wall_hides_what_is_wholly_behind_it_alone() {
    let m = map(&camera(vec3(0.0, 0.0, 10.0)), &[WALL]);
    assert_eq!(m.occluders(), 1);
    assert!(m.hides([0.0, 0.0, -3.0], [0.5; 3]), "behind");
    assert!(
        m.hides([1.0, -1.0, -1.0], [0.3; 3]),
        "behind, off its middle"
    );
    assert!(!m.hides([0.0, 0.0, 3.0], [0.5; 3]), "in front");
    assert!(!m.hides([0.0, 0.0, 0.0], [0.5; 3]), "through it");
    assert!(!m.hides([6.0, 0.0, -3.0], [0.5; 3]), "beside it");
    // Behind, past its edge by a little.
    assert!(!m.hides([2.4, 0.0, -1.0], [0.5; 3]), "past its edge");
    // The wall's own box is not hidden by it.
    assert!(!m.hides([0.0; 3], [2.0, 2.0, 0.1]));
}

#[test]
fn a_slit_narrower_than_a_pixel_still_shows_what_is_behind() {
    // Two walls a hundredth of a unit apart at `x = 0`: far narrower than
    // a pixel of the map.
    let left = Cube {
        scale: [2.0, 2.0, 0.1],
        at: [-2.005, 0.0, 0.0],
        turn: 0.0,
    };
    let right = Cube {
        at: [2.005, 0.0, 0.0],
        ..left
    };
    let m = map(&camera(vec3(0.0, 0.0, 10.0)), &[left, right]);
    assert!(!m.hides([0.0, 0.0, -2.0], [0.001, 0.5, 0.001]));
    // Off the slit, hidden.
    assert!(m.hides([1.0, 0.0, -2.0], [0.001, 0.5, 0.001]));
}

#[test]
fn a_one_sided_plane_hides_nothing_from_behind() {
    let (vertices, indices) = Shape::Plane.geometry();
    let positions: Vec<[f32; 3]> = vertices.iter().map(|v| v.position).collect();
    let indices: Vec<u32> = indices.iter().map(|&i| u32::from(i)).collect();
    let plane = Occluder::new(&positions, &indices, false).unwrap();
    // Seen from below: its back.
    let view = camera(vec3(0.0, -10.0, 0.5));
    let rows = [
        [4.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 4.0, 0.0],
    ];
    for (faces, hides) in [(Faces::Front, false), (Faces::Both, true)] {
        let mut m = OcclusionMap::default();
        m.begin(&view.view_proj(16.0 / 9.0), [320, 180]);
        m.draw(&plane, &rows, faces);
        m.finish();
        assert_eq!(m.hides([0.0, 3.0, 0.0], [0.5; 3]), hides, "{faces:?}");
    }
}

#[test]
fn an_occluder_past_the_near_plane_draws_what_lies_beyond_it_alone() {
    // The eye inside a wall: it hides nothing.
    let m = map(&camera(vec3(0.0, 0.0, 0.05)), &[WALL]);
    assert!(!m.hides([0.0, 0.0, -3.0], [0.5; 3]));
}

/// A little generator of numbers in `0..1`.
struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> f32 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (self.0 >> 40) as f32 / (1u64 << 24) as f32
    }

    fn range(&mut self, lo: f32, hi: f32) -> f32 {
        lo + (hi - lo) * self.next()
    }
}

#[test]
fn nothing_hidden_shows_anywhere_on_its_surface() {
    // Turned cubes, seen from about; boxes among them: wherever one is
    // said hidden, every point sampled over its faces is behind a cube.
    let mut r = Lcg(7);
    let (mut hidden, mut tested) = (0, 0);
    for _ in 0..24 {
        let eye = vec3(r.range(-12.0, 12.0), r.range(0.5, 6.0), r.range(8.0, 14.0));
        let cubes: Vec<Cube> = (0..6)
            .map(|_| Cube {
                turn: r.range(0.0, 6.3),
                scale: [r.range(0.5, 3.0), r.range(0.5, 3.0), r.range(0.2, 2.0)],
                at: [r.range(-4.0, 4.0), r.range(-1.0, 2.0), r.range(-2.0, 3.0)],
            })
            .collect();
        let view = camera(eye);
        let m = map(&view, &cubes);
        for _ in 0..200 {
            let centre = [r.range(-6.0, 6.0), r.range(-2.0, 3.0), r.range(-8.0, 2.0)];
            let half = [r.range(0.02, 0.6), r.range(0.02, 0.6), r.range(0.02, 0.6)];
            // Inside a cube: skipped.
            if cubes.iter().any(|c| c.blocks(centre, centre)) {
                continue;
            }
            tested += 1;
            if !m.hides(centre, half) {
                continue;
            }
            hidden += 1;
            let e = [eye.x, eye.y, eye.z];
            for face in 0..6 {
                let (axis, side) = (face / 2, if face % 2 == 0 { -1.0 } else { 1.0 });
                for i in 0..7 {
                    for j in 0..7 {
                        let (u, v) = (i as f32 / 6.0 * 2.0 - 1.0, j as f32 / 6.0 * 2.0 - 1.0);
                        let mut p = centre;
                        p[axis] += side * half[axis];
                        p[(axis + 1) % 3] += u * half[(axis + 1) % 3];
                        p[(axis + 2) % 3] += v * half[(axis + 2) % 3];
                        assert!(
                            cubes.iter().any(|c| c.blocks(e, p)),
                            "{p:?} of the box at {centre:?} {half:?} shows from {e:?}"
                        );
                    }
                }
            }
        }
    }
    // And the map hides a fair share of what it is given.
    assert!(hidden * 10 > tested, "{hidden} of {tested}");
}
