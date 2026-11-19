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
//! - planes, spheres and boxes push particles out of them, with friction;
//! - a particle of no mass is pinned where it is put.
//!
//! Every operation is IEEE arithmetic on single floats in a fixed order, so
//! a body stepped alike lands alike on every target.

use alloc::vec::Vec;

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
/// (solid below), a sphere, or a box of half extents about a centre.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SoftCollider {
    Plane { normal: V, at: f32 },
    Sphere { centre: V, radius: f32 },
    Box { centre: V, half: V },
}

impl SoftCollider {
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
        stretch: 1e-4,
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
    /// The surface its volume is kept within, outward; empty for none.
    triangles: Vec<[u32; 3]>,
    rest_volume: f32,
    pub material: SoftMaterial,
    /// Scratch: the volume's gradient at each particle.
    gradient: Vec<V>,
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
        let mut body = SoftBody {
            positions: positions.to_vec(),
            velocities: alloc::vec![[0.0; 3]; n],
            previous: positions.to_vec(),
            inverse_mass: alloc::vec![1.0 / each; n],
            edges,
            triangles: Vec::new(),
            rest_volume: 0.0,
            material,
            gradient: Vec::new(),
        };
        if material.pressure > 0.0 {
            body.triangles = triangles
                .iter()
                .copied()
                .filter(|t| t.iter().all(|&i| (i as usize) < n))
                .collect();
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
        for _ in 0..substeps {
            for i in 0..self.positions.len() {
                self.previous[i] = self.positions[i];
                if self.inverse_mass[i] == 0.0 {
                    continue;
                }
                let v = add(self.velocities[i], scale(gravity, h));
                self.velocities[i] = v;
                self.positions[i] = add(self.positions[i], scale(v, h));
            }
            self.solve_volume(h);
            self.solve_edges(h);
            self.collide(colliders, h);
            for i in 0..self.positions.len() {
                if self.inverse_mass[i] != 0.0 {
                    self.velocities[i] = scale(sub(self.positions[i], self.previous[i]), keep / h);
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
        if self.triangles.is_empty() {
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
                self.positions[i] = sub(p, scale(along, cut));
            }
        }
    }
}

#[cfg(test)]
mod tests;
