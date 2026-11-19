//! Soft bodies by extended position-based dynamics (XPBD) in small steps: a
//! body is particles held by constraints, stepped by predicting where each
//! particle goes and moving them until the constraints hold, then taking
//! their velocities from how far they moved. Each step is split into
//! substeps of one pass each, which converges faster than many passes of
//! one step and keeps stiff bodies stable.
//!
//! - edges keep their rest length, as stiff as their compliance says (`0`
//!   rigid): a cloth, a rope, a jelly's skin;
//! - a closed surface keeps its volume times its `pressure`: a jelly, a
//!   ball;
//! - planes, spheres, boxes and distance fields push particles out of them,
//!   with friction;
//! - a particle of no mass is pinned where it is put;
//! - goals draw each particle back toward a place as a spring of some
//!   hertz, whatever its mass: a body that follows a shape and wobbles;
//! - the air pushes on its triangles by the area facing it and the speed
//!   through them: a cloth in the wind.
//!
//! Every operation is IEEE arithmetic on single floats in a fixed order, so
//! a body stepped alike lands alike on every target.

use alloc::vec::Vec;

use viso_math::{Quat, Vec3};

use crate::field::DistanceField;

/// IEEE square root, correctly rounded either way: the same bits.
#[cfg(feature = "std")]
fn sqrt(x: f32) -> f32 {
    x.sqrt()
}

#[cfg(not(feature = "std"))]
fn sqrt(x: f32) -> f32 {
    libm::sqrtf(x)
}

type V = [f32; 3];

/// Slower than this along what it touches, in m/s, a particle of a body with
/// friction sticks.
const STICK: f32 = 0.05;
/// The fastest a particle moves, in m/s: a particle pushed far out in one
/// substep leaves no faster.
const MOST_SPEED: f32 = 60.0;

fn sub(a: V, b: V) -> V {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn add(a: V, b: V) -> V {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn scale(a: V, s: f32) -> V {
    [a[0] * s, a[1] * s, a[2] * s]
}

fn dot(a: V, b: V) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: V, b: V) -> V {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

/// What pushes a body's particles out: a plane through `normal · p = at`
/// (solid below), a sphere, a box of half extents about a centre, or a
/// distance field placed at `at` turned by `turn`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SoftCollider<'a> {
    Plane {
        normal: V,
        at: f32,
    },
    Sphere {
        centre: V,
        radius: f32,
    },
    Box {
        centre: V,
        half: V,
    },
    Field {
        field: &'a DistanceField,
        at: V,
        turn: Quat,
    },
}

impl SoftCollider<'_> {
    /// How far `p` is inside, and the way out, if it is.
    fn contact(&self, p: V) -> Option<(f32, V)> {
        match *self {
            SoftCollider::Plane { normal, at } => {
                let d = at - dot(normal, p);
                (d > 0.0).then_some((d, normal))
            }
            SoftCollider::Sphere { centre, radius } => {
                let r = sub(p, centre);
                let l = sqrt(dot(r, r));
                if l >= radius {
                    return None;
                }
                let n = if l > 1e-9 {
                    scale(r, 1.0 / l)
                } else {
                    [0.0, 1.0, 0.0]
                };
                Some((radius - l, n))
            }
            SoftCollider::Box { centre, half } => {
                let r = sub(p, centre);
                let inside: [f32; 3] = core::array::from_fn(|k| half[k] - r[k].abs());
                if inside.iter().any(|&d| d <= 0.0) {
                    return None;
                }
                // Out through the nearest face.
                let k = (0..3)
                    .min_by(|&a, &b| inside[a].total_cmp(&inside[b]))
                    .unwrap_or(1);
                let mut n = [0.0; 3];
                n[k] = if r[k] < 0.0 { -1.0 } else { 1.0 };
                Some((inside[k], n))
            }
            SoftCollider::Field { field, at, turn } => {
                let local = turn.conjugate().rotate(Vec3::from_array(sub(p, at)));
                let (depth, n) = field.contact(local.to_array())?;
                Some((depth, turn.rotate(Vec3::from_array(n)).to_array()))
            }
        }
    }
}

/// How a body responds: its edges' and its volume's compliance (inverse
/// stiffness, `0` rigid), the volume it keeps as a share of its rest one,
/// how much of its velocity it keeps a second, and its friction on what it
/// touches.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SoftMaterial {
    pub stretch: f32,
    pub volume: f32,
    pub pressure: f32,
    pub damping: f32,
    pub friction: f32,
}

impl SoftMaterial {
    /// A firm jelly.
    pub const JELLY: SoftMaterial = SoftMaterial {
        stretch: 1e-3,
        volume: 0.0,
        pressure: 1.0,
        damping: 0.2,
        friction: 0.5,
    };
    /// A cloth: stiff edges, no volume.
    pub const CLOTH: SoftMaterial = SoftMaterial {
        stretch: 0.0,
        volume: 0.0,
        pressure: 0.0,
        damping: 0.9,
        friction: 0.3,
    };
}

/// A soft body: its particles, their constraints, and how it responds.
#[derive(Debug, Clone, PartialEq)]
pub struct SoftBody {
    pub positions: Vec<V>,
    velocities: Vec<V>,
    previous: Vec<V>,
    inverse_mass: Vec<f32>,
    /// Each edge's ends and rest length.
    edges: Vec<(u32, u32, f32)>,
    /// Its surface, outward: what keeps its volume where its material has
    /// pressure, and what the air pushes on.
    triangles: Vec<[u32; 3]>,
    rest_volume: f32,
    pub material: SoftMaterial,
    /// Scratch: the volume's gradient at each particle.
    gradient: Vec<V>,
    /// Where each particle is drawn back toward; empty for nowhere.
    goals: Vec<V>,
    /// The square of the goals' springs' angular frequency.
    goal_omega2: f32,
    /// The air it moves through, in m/s, and how hard it pushes on its
    /// surface (`0` not at all).
    wind: V,
    drag: f32,
}

impl SoftBody {
    /// A body of the mesh `positions` and `triangles` (each edge of them
    /// held), weighing `mass` spread over its particles; it keeps its
    /// volume when the material has pressure and the mesh is closed.
    pub fn of_mesh(
        positions: &[V],
        triangles: &[[u32; 3]],
        mass: f32,
        material: SoftMaterial,
    ) -> SoftBody {
        let n = positions.len();
        let mut edges: Vec<(u32, u32)> = triangles
            .iter()
            .flat_map(|t| [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])])
            .map(|(a, b)| (a.min(b), a.max(b)))
            .filter(|&(a, b)| a != b && (b as usize) < n)
            .collect();
        edges.sort_unstable();
        edges.dedup();
        let edges = edges
            .into_iter()
            .map(|(a, b)| {
                let d = sub(positions[b as usize], positions[a as usize]);
                (a, b, sqrt(dot(d, d)))
            })
            .collect();
        let each = if n > 0 {
            mass.max(1e-6) / n as f32
        } else {
            1.0
        };
        let triangles = triangles
            .iter()
            .copied()
            .filter(|t| t.iter().all(|&i| (i as usize) < n))
            .collect();
        let mut body = SoftBody {
            positions: positions.to_vec(),
            velocities: alloc::vec![[0.0; 3]; n],
            previous: positions.to_vec(),
            inverse_mass: alloc::vec![1.0 / each; n],
            edges,
            triangles,
            rest_volume: 0.0,
            material,
            gradient: Vec::new(),
            goals: Vec::new(),
            goal_omega2: 0.0,
            wind: [0.0; 3],
            drag: 0.0,
        };
        if material.pressure > 0.0 {
            body.rest_volume = body.volume();
        }
        body
    }

    /// Pins particle `i` where it is, or frees it.
    pub fn pin(&mut self, i: usize, pinned: bool, mass: f32) {
        if let Some(w) = self.inverse_mass.get_mut(i) {
            *w = if pinned { 0.0 } else { 1.0 / mass.max(1e-6) };
            if pinned {
                self.velocities[i] = [0.0; 3];
            }
        }
    }

    /// Moves a pinned particle `i` to `to`.
    pub fn move_pinned(&mut self, i: usize, to: V) {
        if self.inverse_mass.get(i) == Some(&0.0) {
            self.positions[i] = to;
        }
    }

    /// Draws each particle back toward its place in `goals` (one each, or
    /// none to stop) as a spring of `hertz` would, whatever its mass: a
    /// body that follows a shape and wobbles about it.
    pub fn follow(&mut self, goals: &[V], hertz: f32) {
        self.goals.clear();
        if goals.len() == self.positions.len() && hertz.is_finite() && hertz > 0.0 {
            self.goals.extend_from_slice(goals);
        }
        let omega = core::f32::consts::TAU * hertz.max(0.0);
        self.goal_omega2 = omega * omega;
    }

    /// Adds `dv` to every free particle's velocity.
    pub fn push(&mut self, dv: V) {
        for (v, &w) in self.velocities.iter_mut().zip(&self.inverse_mass) {
            if w != 0.0 {
                *v = add(*v, dv);
            }
        }
    }

    /// Moves it through air blowing at `wind`, which pushes on its
    /// triangles by `drag` times the area facing it and the speed through.
    pub fn blow(&mut self, wind: V, drag: f32) {
        self.wind = wind;
        self.drag = if drag.is_finite() { drag.max(0.0) } else { 0.0 };
    }

    /// Its triangles.
    pub fn triangles(&self) -> &[[u32; 3]] {
        &self.triangles
    }

    /// Moves it by `by`, as a world shifts its origin.
    pub fn shift(&mut self, by: V) {
        for p in self
            .positions
            .iter_mut()
            .chain(&mut self.previous)
            .chain(&mut self.goals)
        {
            *p = add(*p, by);
        }
    }

    /// The volume its surface bounds.
    pub fn volume(&self) -> f32 {
        self.triangles
            .iter()
            .map(|t| {
                let [a, b, c] = t.map(|i| self.positions[i as usize]);
                dot(a, cross(b, c)) / 6.0
            })
            .sum()
    }

    /// Its rest volume.
    pub fn rest_volume(&self) -> f32 {
        self.rest_volume
    }

    /// Each edge's length over its rest length, at most and on average.
    pub fn stretch(&self) -> (f32, f32) {
        let mut most = 0.0f32;
        let mut sum = 0.0;
        for &(a, b, rest) in &self.edges {
            let d = sub(self.positions[b as usize], self.positions[a as usize]);
            let r = sqrt(dot(d, d)) / rest.max(1e-9);
            most = most.max((r - 1.0).abs());
            sum += r;
        }
        (most, sum / self.edges.len().max(1) as f32)
    }

    /// Its centre of mass.
    pub fn centre(&self) -> V {
        let n = self.positions.len().max(1) as f32;
        let s = self.positions.iter().fold([0.0; 3], |s, &p| add(s, p));
        scale(s, 1.0 / n)
    }

    /// Its kinetic energy per unit mass, a measure of how still it is.
    pub fn motion(&self) -> f32 {
        let n = self.velocities.len().max(1) as f32;
        self.velocities.iter().map(|v| dot(*v, *v)).sum::<f32>() * 0.5 / n
    }

    /// Steps it `dt` seconds in `substeps`, under `gravity`, pushed out of
    /// `colliders`.
    pub fn step(&mut self, dt: f32, substeps: u32, gravity: V, colliders: &[SoftCollider]) {
        let substeps = substeps.clamp(1, 64);
        if !(dt > 0.0 && dt.is_finite()) {
            return;
        }
        let h = dt / substeps as f32;
        let keep = libm::powf(self.material.damping.clamp(0.0, 1.0), h);
        self.air(dt);
        for _ in 0..substeps {
            for i in 0..self.positions.len() {
                self.previous[i] = self.positions[i];
                if self.inverse_mass[i] == 0.0 {
                    continue;
                }
                let mut v = add(self.velocities[i], scale(gravity, h));
                if let Some(&g) = self.goals.get(i) {
                    v = add(v, scale(sub(g, self.positions[i]), self.goal_omega2 * h));
                }
                self.velocities[i] = v;
                self.positions[i] = add(self.positions[i], scale(v, h));
            }
            self.solve_volume(h);
            self.solve_edges(h);
            self.collide(colliders, h);
            for i in 0..self.positions.len() {
                if self.inverse_mass[i] != 0.0 {
                    let v = scale(sub(self.positions[i], self.previous[i]), keep / h);
                    let speed = sqrt(dot(v, v));
                    self.velocities[i] = if speed > MOST_SPEED {
                        scale(v, MOST_SPEED / speed)
                    } else {
                        v
                    };
                }
            }
        }
    }

    /// The air's push over a step of `dt`: on each triangle, along its
    /// normal, by its area and the speed of the air through it.
    fn air(&mut self, dt: f32) {
        if self.drag == 0.0 {
            return;
        }
        let k = self.drag * dt / 3.0;
        for t in 0..self.triangles.len() {
            let [a, b, c] = self.triangles[t].map(|i| i as usize);
            let (pa, pb, pc) = (self.positions[a], self.positions[b], self.positions[c]);
            // Half the cross product: the normal, as long as the area.
            let n = scale(cross(sub(pb, pa), sub(pc, pa)), 0.5);
            let area = sqrt(dot(n, n));
            if area < 1e-12 {
                continue;
            }
            let mean = scale(
                add(
                    add(self.velocities[a], self.velocities[b]),
                    self.velocities[c],
                ),
                1.0 / 3.0,
            );
            let through = dot(sub(self.wind, mean), n) / area;
            let dv = scale(n, k * through);
            for i in [a, b, c] {
                let w = self.inverse_mass[i];
                if w != 0.0 {
                    self.velocities[i] = add(self.velocities[i], scale(dv, w));
                }
            }
        }
    }

    fn solve_edges(&mut self, h: f32) {
        let alpha = self.material.stretch.max(0.0) / (h * h);
        for &(a, b, rest) in &self.edges {
            let (a, b) = (a as usize, b as usize);
            let (wa, wb) = (self.inverse_mass[a], self.inverse_mass[b]);
            let w = wa + wb;
            if w == 0.0 {
                continue;
            }
            let d = sub(self.positions[b], self.positions[a]);
            let l = sqrt(dot(d, d));
            if l < 1e-9 {
                continue;
            }
            let n = scale(d, 1.0 / l);
            let lambda = -(l - rest) / (w + alpha);
            self.positions[a] = add(self.positions[a], scale(n, -lambda * wa));
            self.positions[b] = add(self.positions[b], scale(n, lambda * wb));
        }
    }

    /// Keeps the volume at its rest one times the pressure: one global
    /// constraint, its gradient at each particle a sixth of the cross
    /// products of its triangles' other corners.
    fn solve_volume(&mut self, h: f32) {
        if self.triangles.is_empty() || self.material.pressure <= 0.0 {
            return;
        }
        let target = self.rest_volume * self.material.pressure;
        let c = self.volume() - target;
        let n = self.positions.len();
        let mut grad = core::mem::take(&mut self.gradient);
        grad.clear();
        grad.resize(n, [0.0; 3]);
        for t in &self.triangles {
            let [a, b, cc] = t.map(|i| i as usize);
            let (pa, pb, pc) = (self.positions[a], self.positions[b], self.positions[cc]);
            grad[a] = add(grad[a], scale(cross(pb, pc), 1.0 / 6.0));
            grad[b] = add(grad[b], scale(cross(pc, pa), 1.0 / 6.0));
            grad[cc] = add(grad[cc], scale(cross(pa, pb), 1.0 / 6.0));
        }
        let w: f32 = (0..n)
            .map(|i| self.inverse_mass[i] * dot(grad[i], grad[i]))
            .sum();
        let alpha = self.material.volume.max(0.0) / (h * h);
        if w + alpha > 0.0 {
            let lambda = -c / (w + alpha);
            for (i, g) in grad.iter().enumerate() {
                self.positions[i] =
                    add(self.positions[i], scale(*g, lambda * self.inverse_mass[i]));
            }
        }
        self.gradient = grad;
    }

    fn collide(&mut self, colliders: &[SoftCollider], h: f32) {
        let mu = self.material.friction.max(0.0);
        for i in 0..self.positions.len() {
            if self.inverse_mass[i] == 0.0 {
                continue;
            }
            for c in colliders {
                let Some((depth, n)) = c.contact(self.positions[i]) else {
                    continue;
                };
                let p = add(self.positions[i], scale(n, depth));
                // Friction: the motion along the surface this substep, cut
                // by up to `mu` times the push out; slower than a creep, it
                // sticks.
                let moved = sub(p, self.previous[i]);
                let along = sub(moved, scale(n, dot(moved, n)));
                let l = sqrt(dot(along, along));
                let hold = (mu * depth).max(if mu > 0.0 { STICK * h } else { 0.0 });
                let cut = if l > 1e-9 { (hold / l).min(1.0) } else { 0.0 };
                let held = sub(p, scale(along, cut));
                // Held back where it was, it may be in again (it was in
                // there, or the surface curves): out once more, unheld.
                self.positions[i] = match c.contact(held) {
                    Some((d, m)) => add(held, scale(m, d)),
                    None => held,
                };
            }
        }
    }
}

/// A sphere of `radius` at `at`, wound outward: an icosahedron's faces
/// halved along each edge `levels` times (`2` 162 particles, `3` 642).
pub fn ball(levels: u32, radius: f32, at: V) -> (Vec<V>, Vec<[u32; 3]>) {
    let t = (1.0 + sqrt(5.0)) / 2.0;
    let mut p: Vec<V> = alloc::vec![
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
    let mut f: Vec<[u32; 3]> = alloc::vec![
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
    let norm = |v: V| scale(v, 1.0 / sqrt(dot(v, v)));
    for v in &mut p {
        *v = norm(*v);
    }
    for _ in 0..levels {
        let mut mid = alloc::collections::BTreeMap::new();
        let mut next = Vec::new();
        for t in &f {
            let mut m = |a: u32, b: u32| {
                *mid.entry((a.min(b), a.max(b))).or_insert_with(|| {
                    let (x, y) = (p[a as usize], p[b as usize]);
                    p.push(norm(scale(add(x, y), 0.5)));
                    p.len() as u32 - 1
                })
            };
            let (ab, bc, ca) = (m(t[0], t[1]), m(t[1], t[2]), m(t[2], t[0]));
            next.extend([[t[0], ab, ca], [t[1], bc, ab], [t[2], ca, bc], [ab, bc, ca]]);
        }
        f = next;
    }
    (p.iter().map(|&v| add(scale(v, radius), at)).collect(), f)
}

/// A sheet of `columns` × `rows` particles, `width` across `x` and
/// `height` down `y` from its top left corner `at`, row by row from the
/// top, its triangles facing `+z`.
pub fn sheet(
    columns: usize,
    rows: usize,
    width: f32,
    height: f32,
    at: V,
) -> (Vec<V>, Vec<[u32; 3]>) {
    let (columns, rows) = (columns.max(2), rows.max(2));
    let (dx, dy) = (width / (columns - 1) as f32, height / (rows - 1) as f32);
    let p = (0..columns * rows)
        .map(|k| {
            let (i, j) = ((k % columns) as f32, (k / columns) as f32);
            [at[0] + i * dx, at[1] - j * dy, at[2]]
        })
        .collect();
    let mut f = Vec::new();
    for j in 0..rows - 1 {
        for i in 0..columns - 1 {
            let a = (j * columns + i) as u32;
            let (b, c, d) = (a + 1, a + columns as u32, a + columns as u32 + 1);
            f.extend([[a, c, b], [b, c, d]]);
        }
    }
    (p, f)
}

#[cfg(test)]
mod tests;
