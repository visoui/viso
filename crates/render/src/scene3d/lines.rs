//! Lines and points of a width in pixels, in the world or over the view,
//! and the gizmos drawn of them over a corner of the view: axes showing
//! which way the camera looks, and a cube whose faces, edges and corners
//! pick the view to turn to.

use viso_gpu::scene::{SceneInstance, line_segment, screen_quad, screen_segment};
use viso_math::{LinearStraight, Vec3, vec3};

use super::{Camera, SceneFrame, premultiplied};

impl SceneFrame {
    /// Draw a line from `from` to `to`, `width` pixels wide with round
    /// ends, in `color`, hidden where the opaque surfaces are in front of
    /// it; smoothed over a pixel, unlit and unfogged.
    pub fn push_line(&mut self, from: Vec3, to: Vec3, color: LinearStraight, width: f32) {
        let i = line_segment(from.to_array(), to.to_array(), width, premultiplied(color));
        self.lines.push(i);
    }

    /// [`push_line`](Self::push_line), drawn over everything.
    pub fn push_line_over(&mut self, from: Vec3, to: Vec3, color: LinearStraight, width: f32) {
        let i = line_segment(from.to_array(), to.to_array(), width, premultiplied(color));
        self.lines_over.push(i);
    }

    /// Draw a round point `size` pixels across at `at`, as
    /// [`push_line`](Self::push_line) draws a line.
    pub fn push_point(&mut self, at: Vec3, color: LinearStraight, size: f32) {
        self.push_line(at, at, color, size);
    }

    /// [`push_point`](Self::push_point), drawn over everything.
    pub fn push_point_over(&mut self, at: Vec3, color: LinearStraight, size: f32) {
        self.push_line_over(at, at, color, size);
    }

    /// Draw a line over the view from `from` to `to`, in pixels from its
    /// point `anchor` (`0` to `1` across and down: `[1.0, 1.0]` its bottom
    /// right corner), over everything, as [`push_line`](Self::push_line)
    /// draws one.
    pub fn push_screen_line(
        &mut self,
        anchor: [f32; 2],
        from: [f32; 2],
        to: [f32; 2],
        color: LinearStraight,
        width: f32,
    ) {
        let i = screen_segment(anchor, from, to, width, premultiplied(color));
        self.lines_over.push(i);
    }

    /// Fill a convex quad over the view, its `corners` in order about it in
    /// pixels from its point `anchor`, in `color`, over everything.
    pub fn push_screen_quad(
        &mut self,
        anchor: [f32; 2],
        corners: [[f32; 2]; 4],
        color: LinearStraight,
    ) {
        self.lines_over
            .push(screen_quad(anchor, corners, premultiplied(color)));
    }

    /// The lines and points hidden behind the opaque surfaces, and those
    /// drawn over everything, in the order they were pushed; the anchor of
    /// one of the view, a share of it, in the place of its origin.
    pub(crate) fn lines(&self) -> (&[SceneInstance], &[SceneInstance]) {
        (&self.lines, &self.lines_over)
    }
}

/// The ways `camera` looks: right, up and toward the eye, unit.
fn basis(camera: &Camera) -> (Vec3, Vec3, Vec3) {
    let back = (camera.eye - camera.target).normalize();
    let mut right = camera.up.cross(back);
    if right.length() < 1e-6 {
        right = vec3(1.0, 0.0, 0.0).cross(back);
    }
    let right = right.normalize();
    (right, back.cross(right), back)
}

/// `v`, a direction of the world, as the camera's basis sees it: across
/// and down in pixels for each unit, and how far toward the eye.
fn seen((right, up, back): (Vec3, Vec3, Vec3), v: Vec3) -> ([f32; 2], f32) {
    ([v.dot(right), -v.dot(up)], v.dot(back))
}

/// The world's axes as the camera sees them, drawn over a corner of the
/// view: a line from the middle toward each, its end a dot marked with its
/// letter, the axes' far ends fainter; nearer axes over farther ones.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Axes {
    /// Its point of the view, `0` to `1` across and down.
    pub anchor: [f32; 2],
    /// Its middle, in pixels from `anchor`.
    pub offset: [f32; 2],
    /// How far its axes reach, in pixels.
    pub radius: f32,
}

impl Default for Axes {
    /// In the bottom left corner, 40 pixels across.
    fn default() -> Axes {
        Axes {
            anchor: [0.0, 1.0],
            offset: [56.0, -56.0],
            radius: 40.0,
        }
    }
}

/// Each axis's direction and color: x red, y green, z blue.
const AXES: [([f32; 3], [f32; 3]); 3] = [
    ([1.0, 0.0, 0.0], [0.9, 0.2, 0.25]),
    ([0.0, 1.0, 0.0], [0.35, 0.8, 0.2]),
    ([0.0, 0.0, 1.0], [0.2, 0.45, 0.95]),
];

/// The strokes of each axis's letter, in a unit box about its middle,
/// down positive.
const LETTERS: [&[[[f32; 2]; 2]]; 3] = [
    &[[[-0.5, -0.6], [0.5, 0.6]], [[-0.5, 0.6], [0.5, -0.6]]],
    &[
        [[-0.5, -0.6], [0.0, 0.0]],
        [[0.5, -0.6], [0.0, 0.0]],
        [[0.0, 0.0], [0.0, 0.6]],
    ],
    &[
        [[-0.5, -0.6], [0.5, -0.6]],
        [[0.5, -0.6], [-0.5, 0.6]],
        [[-0.5, 0.6], [0.5, 0.6]],
    ],
];

impl Axes {
    /// Draws them into `frame` as its camera sees the world.
    pub fn push(&self, frame: &mut SceneFrame) {
        let b = basis(&frame.camera);
        let r = self.radius;
        let o = self.offset;
        let dot = (r * 0.42).max(6.0);
        // Each axis's ends, farthest first.
        let mut ends: [(f32, usize, f32); 6] = [(0.0, 0, 0.0); 6];
        for (k, (axis, _)) in AXES.iter().enumerate() {
            let (_, z) = seen(b, Vec3::from_array(*axis));
            ends[k * 2] = (z, k, 1.0);
            ends[k * 2 + 1] = (-z, k, -1.0);
        }
        ends.sort_by(|a, b| a.0.total_cmp(&b.0));
        for &(_, k, sign) in &ends {
            let (axis, rgb) = AXES[k];
            let (s, _) = seen(b, Vec3::from_array(axis) * sign);
            let tip = [o[0] + s[0] * r, o[1] + s[1] * r];
            let color = |k: f32| LinearStraight::new(rgb[0] * k, rgb[1] * k, rgb[2] * k, 1.0);
            if sign > 0.0 {
                frame.push_screen_line(self.anchor, o, tip, color(1.0), 2.5);
                frame.push_screen_line(self.anchor, tip, tip, color(1.0), dot);
                let h = dot * 0.28;
                let ink = LinearStraight::new(0.02, 0.02, 0.02, 1.0);
                for &[a, c] in LETTERS[k] {
                    frame.push_screen_line(
                        self.anchor,
                        [tip[0] + a[0] * h, tip[1] + a[1] * h],
                        [tip[0] + c[0] * h, tip[1] + c[1] * h],
                        ink,
                        1.5,
                    );
                }
            } else {
                frame.push_screen_line(self.anchor, tip, tip, color(0.45), dot * 0.75);
            }
        }
    }
}

/// A cube over a corner of the view, turned as the camera sees the world:
/// each face tinted by its axis, the region the pointer is over lit; its
/// faces, edges and corners pick the way to look from ([`pick`](Self::pick)).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ViewCube {
    /// Its point of the view, `0` to `1` across and down.
    pub anchor: [f32; 2],
    /// Its middle, in pixels from `anchor`.
    pub offset: [f32; 2],
    /// How far across a face is, in pixels.
    pub size: f32,
    /// The region lit: the way [`pick`](Self::pick) gave for the pointer.
    pub hovered: Option<Vec3>,
}

impl Default for ViewCube {
    /// In the top right corner, 64 pixels a face.
    fn default() -> ViewCube {
        ViewCube {
            anchor: [1.0, 0.0],
            offset: [-72.0, 72.0],
            size: 64.0,
            hovered: None,
        }
    }
}

/// How far from a face's middle its edge bands start, a share of its half
/// width.
const BAND: f32 = 0.6;

/// A face of the unit cube: its normal and the two ways across it.
type Face = (Vec3, Vec3, Vec3);

/// The faces a cube shows, farthest first, each with how much it faces
/// the eye; how many; and the camera's basis.
type Shown = ([(Vec3, Vec3, Vec3, f32); 6], usize, (Vec3, Vec3, Vec3));

/// The faces of the unit cube.
fn faces() -> [Face; 6] {
    let (x, y, z) = (
        vec3(1.0, 0.0, 0.0),
        vec3(0.0, 1.0, 0.0),
        vec3(0.0, 0.0, 1.0),
    );
    [
        (x, z * -1.0, y),
        (x * -1.0, z, y),
        (y, x, z * -1.0),
        (y * -1.0, x, z),
        (z, x, y),
        (z * -1.0, x * -1.0, y),
    ]
}

/// The edges of face cell `(i, j)` (each `0` to `2`: a band, the middle, a
/// band) of a face, in the face's coordinates, `-1` to `1`.
fn cell_span(i: usize) -> (f32, f32) {
    [(-1.0, -BAND), (-BAND, BAND), (BAND, 1.0)][i]
}

impl ViewCube {
    /// Each face it shows to `camera`, farthest first: its normal, the
    /// ways across it, and how much it faces the eye.
    fn shown(camera: &Camera) -> Shown {
        let b = basis(camera);
        let mut out = [(Vec3::ZERO, Vec3::ZERO, Vec3::ZERO, 0.0); 6];
        let mut n = 0;
        for (normal, u, v) in faces() {
            let facing = normal.dot(b.2);
            if facing > 1e-3 {
                out[n] = (normal, u, v, facing);
                n += 1;
            }
        }
        out[..n].sort_by(|a, b| a.3.total_cmp(&b.3));
        (out, n, b)
    }

    /// Where on the view, in pixels from the anchor, the cube's point `p`
    /// (each coordinate `-1` to `1`) lies.
    fn at(&self, b: (Vec3, Vec3, Vec3), p: Vec3) -> [f32; 2] {
        let (s, _) = seen(b, p);
        let k = self.size * 0.5;
        [self.offset[0] + s[0] * k, self.offset[1] + s[1] * k]
    }

    /// The corners of cell `(i, j)` of face `(n, u, v)`.
    fn cell(
        &self,
        b: (Vec3, Vec3, Vec3),
        (n, u, v): (Vec3, Vec3, Vec3),
        i: usize,
        j: usize,
    ) -> [[f32; 2]; 4] {
        let ((u0, u1), (v0, v1)) = (cell_span(i), cell_span(j));
        let p = |a: f32, c: f32| self.at(b, n + u * a + v * c);
        [p(u0, v0), p(u1, v0), p(u1, v1), p(u0, v1)]
    }

    /// The way to look from that cell `(i, j)` of face `(n, u, v)` picks:
    /// the face's normal, or between it and the faces beside its edge or
    /// corner.
    fn way((n, u, v): (Vec3, Vec3, Vec3), i: usize, j: usize) -> Vec3 {
        (n + u * (i as f32 - 1.0) + v * (j as f32 - 1.0)).normalize()
    }

    /// Draws it into `frame` as its camera sees the world.
    pub fn push(&self, frame: &mut SceneFrame) {
        let (shown, n, b) = Self::shown(&frame.camera);
        let lit = |w: Vec3| self.hovered.is_some_and(|h| h.dot(w) > 0.999);
        for &(normal, u, v, facing) in &shown[..n] {
            let tint = axis_tint(normal);
            let shade = 0.45 + 0.4 * facing;
            for i in 0..3 {
                for j in 0..3 {
                    let k = if lit(Self::way((normal, u, v), i, j)) {
                        1.0
                    } else {
                        shade
                    };
                    let color = LinearStraight::new(tint[0] * k, tint[1] * k, tint[2] * k, 0.92);
                    frame.push_screen_quad(self.anchor, self.cell(b, (normal, u, v), i, j), color);
                }
            }
            // Its outline over it.
            let c = self.cell(b, (normal, u, v), 0, 0)[0];
            let corners = [
                c,
                self.at(b, normal + u - v),
                self.at(b, normal + u + v),
                self.at(b, normal - u + v),
            ];
            let edge = LinearStraight::new(0.05, 0.05, 0.06, 1.0);
            for k in 0..4 {
                frame.push_screen_line(self.anchor, corners[k], corners[(k + 1) % 4], edge, 1.5);
            }
        }
    }

    /// The way to look from (a unit direction from the target toward the
    /// eye) that the point `pointer` of a view `size` pixels large picks,
    /// as `camera` sees the cube: the face, edge or corner under it; `None`
    /// off the cube. Turn the camera to it with [`Camera::seen_from`].
    pub fn pick(&self, camera: &Camera, size: [f32; 2], pointer: [f32; 2]) -> Option<Vec3> {
        let (shown, n, b) = Self::shown(camera);
        let at = [
            pointer[0] - self.anchor[0] * size[0],
            pointer[1] - self.anchor[1] * size[1],
        ];
        // The nearest face first.
        for &(normal, u, v, _) in shown[..n].iter().rev() {
            for i in 0..3 {
                for j in 0..3 {
                    if inside(&self.cell(b, (normal, u, v), i, j), at) {
                        return Some(Self::way((normal, u, v), i, j));
                    }
                }
            }
        }
        None
    }
}

/// A face's tint: its axis's color, lighter.
fn axis_tint(normal: Vec3) -> [f32; 3] {
    let k = AXES
        .iter()
        .position(|(a, _)| Vec3::from_array(*a).dot(normal).abs() > 0.5)
        .unwrap_or(0);
    let c = AXES[k].1;
    let light = if normal.dot(Vec3::from_array(AXES[k].0)) > 0.0 {
        0.55
    } else {
        0.75
    };
    c.map(|v| v + (1.0 - v) * light)
}

/// Whether `p` lies in the convex quad `q`, either way about.
fn inside(q: &[[f32; 2]; 4], p: [f32; 2]) -> bool {
    let side =
        |a: [f32; 2], b: [f32; 2]| (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0]);
    let s: [f32; 4] = core::array::from_fn(|k| side(q[k], q[(k + 1) % 4]));
    s.iter().all(|&v| v >= 0.0) || s.iter().all(|&v| v <= 0.0)
}

impl Camera {
    /// The camera turned about its target to look from `way` (a direction
    /// from the target toward the eye, as [`ViewCube::pick`] gives), as far
    /// from it as it is; its up the world's `+y`, or `-z` looking straight
    /// down and `+z` straight up.
    pub fn seen_from(&self, way: Vec3) -> Camera {
        let way = way.normalize();
        let distance = (self.eye - self.target).length();
        let up = if way.y > 0.999 {
            vec3(0.0, 0.0, -1.0)
        } else if way.y < -0.999 {
            vec3(0.0, 0.0, 1.0)
        } else {
            vec3(0.0, 1.0, 0.0)
        };
        Camera {
            eye: self.target + way * distance,
            up,
            ..*self
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn looking(eye: Vec3) -> Camera {
        Camera {
            eye,
            target: Vec3::ZERO,
            ..Camera::default()
        }
    }

    #[test]
    fn the_cube_picks_the_face_edge_or_corner_under_the_pointer() {
        let cube = ViewCube::default();
        let size = [800.0, 600.0];
        let middle = [size[0] + cube.offset[0], cube.offset[1]];
        // Straight on its front: the middle picks the front, the right band
        // the edge toward +x, off it nothing.
        let camera = looking(vec3(0.0, 0.0, 10.0));
        let way = cube.pick(&camera, size, middle).unwrap();
        assert!((way - vec3(0.0, 0.0, 1.0)).length() < 1e-5, "{way:?}");
        let right = [middle[0] + cube.size * 0.45, middle[1]];
        let way = cube.pick(&camera, size, right).unwrap();
        assert!(
            (way - vec3(1.0, 0.0, 1.0).normalize()).length() < 1e-5,
            "{way:?}"
        );
        let corner = [middle[0] + cube.size * 0.45, middle[1] - cube.size * 0.45];
        let way = cube.pick(&camera, size, corner).unwrap();
        assert!(
            (way - vec3(1.0, 1.0, 1.0).normalize()).length() < 1e-5,
            "{way:?}"
        );
        assert!(cube.pick(&camera, size, [10.0, 300.0]).is_none());
        // Seen from above and the side, its top's middle picks the top.
        let camera = looking(vec3(6.0, 8.0, 6.0));
        let b = basis(&camera);
        let top = cube.at(b, vec3(0.0, 1.0, 0.0));
        let way = cube
            .pick(&camera, size, [size[0] + top[0], top[1]])
            .unwrap();
        assert!((way - vec3(0.0, 1.0, 0.0)).length() < 1e-5, "{way:?}");
    }

    #[test]
    fn a_camera_seen_from_a_way_keeps_its_target_and_distance() {
        let camera = looking(vec3(3.0, 4.0, 0.0));
        let top = camera.seen_from(vec3(0.0, 1.0, 0.0));
        assert!((top.eye - vec3(0.0, 5.0, 0.0)).length() < 1e-5);
        assert_eq!(top.up, vec3(0.0, 0.0, -1.0));
        let side = camera.seen_from(vec3(1.0, 0.0, 1.0));
        assert!((side.eye.length() - 5.0).abs() < 1e-4 && side.up == vec3(0.0, 1.0, 0.0));
    }
}
