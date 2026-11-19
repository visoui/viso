//! A model's rig: its node hierarchy, skins, morphs and animations, and
//! the [`Pose`] they place its nodes in.
//!
//! [`ModelRig::rest`] sets a pose to the nodes' own transforms,
//! [`ModelRig::animate`] samples an animation into it (step, linear and
//! cubic-spline keys; rotations by a spherical interpolation that gives the
//! same bits on every platform), and [`Pose::solve`] composes each node's
//! transform down the hierarchy; [`Pose::solve_under`] only a subtree's. A
//! skin's joint matrices come from the solved pose; [`ik`] bends a solved
//! pose toward a target.
//!
//! It needs no renderer: a game's server samples the same poses its view
//! draws.

pub mod ik;

use viso_math::{Mat4, Quat, Vec3, vec3};

/// A node whose mesh morphs, and its weights at rest, one a target.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct NodeMorph {
    pub node: u32,
    pub weights: Vec<f32>,
}

/// A node's transform: translation, then rotation, then scale.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Trs {
    pub translation: Vec3,
    pub rotation: Quat,
    pub scale: Vec3,
}

impl Default for Trs {
    fn default() -> Trs {
        Trs {
            translation: Vec3::ZERO,
            rotation: Quat::IDENTITY,
            scale: vec3(1.0, 1.0, 1.0),
        }
    }
}

impl Trs {
    /// It as a matrix: `T · R · S`.
    pub fn matrix(&self) -> Mat4 {
        let r = self.rotation.to_mat4().v;
        let s = [self.scale.x, self.scale.y, self.scale.z];
        let t = self.translation;
        Mat4 {
            v: [
                r[0] * s[0],
                r[1] * s[0],
                r[2] * s[0],
                0.0,
                r[4] * s[1],
                r[5] * s[1],
                r[6] * s[1],
                0.0,
                r[8] * s[2],
                r[9] * s[2],
                r[10] * s[2],
                0.0,
                t.x,
                t.y,
                t.z,
                1.0,
            ],
        }
    }
}

/// One node of a model's hierarchy.
#[derive(Debug, Clone, PartialEq)]
pub struct ModelNode {
    pub name: String,
    pub parent: Option<u32>,
    pub children: Vec<u32>,
    /// Its transform at rest, relative to its parent.
    pub rest: Trs,
    /// The mesh it draws, by index.
    pub mesh: Option<u32>,
    /// The skin its mesh follows, by index.
    pub skin: Option<u32>,
}

/// A skin: the joints a skinned mesh follows.
#[derive(Debug, Clone, PartialEq)]
pub struct ModelSkin {
    pub name: String,
    /// The joint nodes, in the order a vertex's joint indices name them.
    pub joints: Vec<u32>,
    /// Each joint's inverse bind matrix: model space at bind time to the
    /// joint's space.
    pub inverse_bind: Vec<Mat4>,
    /// Each joint's reach in its own space: the sphere `(centre, radius)`
    /// around the vertices it moves, for bounding the posed mesh.
    pub reach: Vec<([f32; 3], f32)>,
}

/// Which part of a node's transform a channel animates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChannelPath {
    Translation,
    Rotation,
    Scale,
    /// The node's morph target weights, one a target.
    Weights,
}

/// How a channel's value runs between its keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Interpolation {
    /// Held until the next key.
    Step,
    /// Linearly, rotations spherically.
    Linear,
    /// A cubic Hermite spline through the keys, each with an in and an out
    /// tangent.
    CubicSpline,
}

/// One animated property of one node.
#[derive(Debug, Clone, PartialEq)]
pub struct Channel {
    pub node: u32,
    pub path: ChannelPath,
    pub interpolation: Interpolation,
    /// Key times in seconds, ascending.
    pub times: Vec<f32>,
    /// Three floats a key (four for a rotation, `x y z w`); a cubic spline's
    /// keys are each an in tangent, the value and an out tangent.
    pub values: Vec<f32>,
}

/// An animation: channels played together over `duration` seconds.
#[derive(Debug, Clone, PartialEq)]
pub struct ModelAnimation {
    pub name: String,
    pub channels: Vec<Channel>,
    /// The last key's time.
    pub duration: f32,
}

/// A model's hierarchy, skins and animations: what placing it needs.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ModelRig {
    pub nodes: Vec<ModelNode>,
    /// The root nodes of the scene it shows, in order.
    pub roots: Vec<u32>,
    /// Every node under the roots, each after its parent.
    pub order: Vec<u32>,
    pub skins: Vec<ModelSkin>,
    pub animations: Vec<ModelAnimation>,
    /// Each mesh's bounding box in its own space, `(min, max)`.
    pub mesh_bounds: Vec<([f32; 3], [f32; 3])>,
    /// The nodes whose meshes morph, by node.
    pub morphs: Vec<NodeMorph>,
}

impl ModelRig {
    /// About the bytes it holds.
    pub fn bytes(&self) -> u64 {
        let channels: usize = self
            .animations
            .iter()
            .flat_map(|a| &a.channels)
            .map(|c| (c.times.len() + c.values.len()) * 4)
            .sum();
        let skins: usize = self.skins.iter().map(|s| s.joints.len() * 84).sum();
        (self.nodes.len() * size_of::<ModelNode>() + channels + skins) as u64
    }

    /// The animation named `name`.
    pub fn animation(&self, name: &str) -> Option<usize> {
        self.animations.iter().position(|a| a.name == name)
    }

    /// The node named `name`.
    pub fn node(&self, name: &str) -> Option<usize> {
        self.nodes.iter().position(|n| n.name == name)
    }

    /// A pose of every node at rest, solved.
    pub fn rest_pose(&self) -> Pose {
        let mut pose = Pose::default();
        self.rest(&mut pose);
        pose.solve(self);
        pose
    }

    /// Sets `pose` to every node's rest transform, reusing its storage. Solve
    /// it before reading world transforms.
    pub fn rest(&self, pose: &mut Pose) {
        pose.locals.clear();
        pose.locals.extend(self.nodes.iter().map(|n| n.rest));
        pose.weights.resize_with(self.morphs.len(), Vec::new);
        for (w, m) in pose.weights.iter_mut().zip(&self.morphs) {
            w.clone_from(&m.weights);
        }
    }

    /// Where among [`morphs`](Self::morphs) node `node` is.
    pub fn morph_of(&self, node: u32) -> Option<usize> {
        self.morphs.binary_search_by_key(&node, |m| m.node).ok()
    }

    /// Samples animation `index` at `time` seconds (clamped to its keys)
    /// into `pose`, over whatever it held: blend weight `weight` toward the
    /// sampled transforms, `1.0` replacing them. Solve it before reading world
    /// transforms.
    pub fn animate(&self, pose: &mut Pose, index: usize, time: f32, weight: f32) {
        if pose.locals.len() != self.nodes.len() {
            self.rest(pose);
        }
        let Some(animation) = self.animations.get(index) else {
            return;
        };
        let weight = weight.clamp(0.0, 1.0);
        for channel in &animation.channels {
            if channel.path == ChannelPath::Weights {
                let Some(w) = self
                    .morph_of(channel.node)
                    .and_then(|m| pose.weights.get_mut(m))
                else {
                    continue;
                };
                sample_weights(channel, time, weight, w);
                continue;
            }
            let Some(local) = pose.locals.get_mut(channel.node as usize) else {
                continue;
            };
            let lanes = if channel.path == ChannelPath::Rotation {
                4
            } else {
                3
            };
            let value = sample(channel, lanes, time);
            match channel.path {
                ChannelPath::Translation => {
                    let v = vec3(value[0], value[1], value[2]);
                    local.translation = local.translation + (v - local.translation) * weight;
                }
                ChannelPath::Scale => {
                    let v = vec3(value[0], value[1], value[2]);
                    local.scale = local.scale + (v - local.scale) * weight;
                }
                ChannelPath::Rotation => {
                    let q = Quat::new(value[0], value[1], value[2], value[3]).normalize();
                    local.rotation = if weight >= 1.0 {
                        q
                    } else {
                        local.rotation.slerp_portable(q, weight)
                    };
                }
                ChannelPath::Weights => {}
            }
        }
    }

    /// Adds animation `index` at `time` seconds (clamped to its keys) to
    /// `pose` as a layer over it: each channel's change from its first key,
    /// `weight` of it (`1.0` all of it), on top of whatever the pose holds;
    /// so a breath, a flinch or a lean made over any pose plays over the
    /// walk the pose holds. Translations and weights add, rotations turn
    /// after the pose's own, scales multiply. Solve it before reading world
    /// transforms.
    pub fn animate_additive(&self, pose: &mut Pose, index: usize, time: f32, weight: f32) {
        if pose.locals.len() != self.nodes.len() {
            self.rest(pose);
        }
        let Some(animation) = self.animations.get(index) else {
            return;
        };
        let weight = weight.max(0.0);
        if weight == 0.0 {
            return;
        }
        for channel in &animation.channels {
            if channel.path == ChannelPath::Weights {
                let Some(w) = self
                    .morph_of(channel.node)
                    .and_then(|m| pose.weights.get_mut(m))
                else {
                    continue;
                };
                // Its change: the sample over zeros, less the first key.
                let lanes = w.len().min(32);
                let (mut now, mut first) = ([0.0f32; 32], [0.0f32; 32]);
                sample_weights(channel, time, 1.0, &mut now[..lanes]);
                sample_weights(channel, f32::MIN, 1.0, &mut first[..lanes]);
                for (i, v) in w.iter_mut().take(lanes).enumerate() {
                    *v += (now[i] - first[i]) * weight;
                }
                continue;
            }
            let Some(local) = pose.locals.get_mut(channel.node as usize) else {
                continue;
            };
            let lanes = if channel.path == ChannelPath::Rotation {
                4
            } else {
                3
            };
            let (v, v0) = (
                sample(channel, lanes, time),
                sample(channel, lanes, f32::MIN),
            );
            match channel.path {
                ChannelPath::Translation => {
                    let d = vec3(v[0] - v0[0], v[1] - v0[1], v[2] - v0[2]);
                    local.translation += d * weight;
                }
                ChannelPath::Scale => {
                    let ratio = |a: f32, b: f32| if b.abs() > 1e-6 { a / b } else { 1.0 };
                    let r = vec3(ratio(v[0], v0[0]), ratio(v[1], v0[1]), ratio(v[2], v0[2]));
                    let k = vec3(1.0, 1.0, 1.0) + (r - vec3(1.0, 1.0, 1.0)) * weight;
                    local.scale = vec3(
                        local.scale.x * k.x,
                        local.scale.y * k.y,
                        local.scale.z * k.z,
                    );
                }
                ChannelPath::Rotation => {
                    let q = Quat::new(v[0], v[1], v[2], v[3]).normalize();
                    let q0 = Quat::new(v0[0], v0[1], v0[2], v0[3]).normalize();
                    let delta = q0.conjugate().mul(q).normalize();
                    let delta = if weight >= 1.0 {
                        delta
                    } else {
                        Quat::IDENTITY.slerp_portable(delta, weight)
                    };
                    local.rotation = local.rotation.mul(delta).normalize();
                }
                ChannelPath::Weights => {}
            }
        }
    }

    /// Node `node`'s translation in animation `index` at `time` seconds
    /// (clamped to its keys), relative to its parent; `None` when the
    /// animation does not move it. What root motion reads, without
    /// sampling the rest.
    pub fn translation_at(&self, index: usize, node: usize, time: f32) -> Option<Vec3> {
        let channel = self
            .animations
            .get(index)?
            .channels
            .iter()
            .find(|c| c.node as usize == node && c.path == ChannelPath::Translation)?;
        let v = sample(channel, 3, time);
        Some(vec3(v[0], v[1], v[2]))
    }

    /// The node root motion follows: the first root the scene shows.
    pub fn motion_root(&self) -> Option<usize> {
        self.roots.first().map(|&r| r as usize)
    }

    /// Skin `index`'s joint matrices in `pose` (solved): each joint's world
    /// transform times its inverse bind matrix, taking a vertex from bind
    /// space to where the pose puts it in the model's space. Reuses `out`.
    pub fn joint_matrices(&self, pose: &Pose, index: usize, out: &mut Vec<Mat4>) {
        out.clear();
        let Some(skin) = self.skins.get(index) else {
            return;
        };
        out.extend(skin.joints.iter().zip(&skin.inverse_bind).map(|(&j, ibm)| {
            pose.world
                .get(j as usize)
                .map_or(*ibm, |world| world.mul(ibm))
        }));
    }
}

/// A model's nodes placed: each node's transform relative to its parent and,
/// once [`solve`](Self::solve)d, relative to the model.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Pose {
    pub locals: Vec<Trs>,
    pub world: Vec<Mat4>,
    /// The morph target weights of each of the rig's
    /// [`morphs`](ModelRig::morphs).
    pub weights: Vec<Vec<f32>>,
}

impl Pose {
    /// The morph target weights of node `node` of `rig`, when it morphs.
    pub fn weights_of(&self, rig: &ModelRig, node: u32) -> Option<&[f32]> {
        rig.morph_of(node)
            .and_then(|m| self.weights.get(m))
            .map(Vec::as_slice)
    }

    /// Composes each node's transform with its parents', down the rig's
    /// hierarchy. Reuses its storage.
    pub fn solve(&mut self, rig: &ModelRig) {
        if self.locals.len() != rig.nodes.len() {
            rig.rest(self);
        }
        self.world.clear();
        self.world.resize(rig.nodes.len(), Mat4::IDENTITY);
        for &n in &rig.order {
            let n = n as usize;
            let local = self.locals[n].matrix();
            self.world[n] = match rig.nodes[n].parent {
                Some(p) => self.world[p as usize].mul(&local),
                None => local,
            };
        }
    }

    /// [`solve`](Self::solve) for node `node` and those under it alone, the
    /// rest solved already: after only their locals changed.
    pub fn solve_under(&mut self, rig: &ModelRig, node: usize) {
        if self.world.len() != rig.nodes.len() || self.locals.len() != rig.nodes.len() {
            self.solve(rig);
            return;
        }
        let local = self.locals[node].matrix();
        let world = match rig.nodes[node].parent {
            Some(p) => self.world[p as usize].mul(&local),
            None => local,
        };
        self.world[node] = world;
        for &c in &rig.nodes[node].children {
            self.solve_child(rig, c as usize, world);
        }
    }

    fn solve_child(&mut self, rig: &ModelRig, n: usize, parent: Mat4) {
        let world = parent.mul(&self.locals[n].matrix());
        self.world[n] = world;
        for &c in &rig.nodes[n].children {
            self.solve_child(rig, c as usize, world);
        }
    }
}

/// `channel`'s weights at `time`, one a target of `out`, mixed into `out`
/// by `weight`.
fn sample_weights(channel: &Channel, time: f32, weight: f32, out: &mut [f32]) {
    let lanes = out.len();
    let times = &channel.times;
    if lanes == 0 || times.is_empty() {
        return;
    }
    let cubic = channel.interpolation == Interpolation::CubicSpline;
    let stride = if cubic { lanes * 3 } else { lanes };
    let at = |key: usize, part: usize, i: usize| {
        channel
            .values
            .get(key * stride + part * lanes + i)
            .copied()
            .unwrap_or(0.0)
    };
    let value_part = usize::from(cubic);
    let last = times.len() - 1;
    let mut put = |i: usize, v: f32| out[i] += (v - out[i]) * weight;
    if time <= times[0] || last == 0 || time >= times[last] {
        let k = if time <= times[0] { 0 } else { last };
        (0..lanes).for_each(|i| put(i, at(k, value_part, i)));
        return;
    }
    let k = times.partition_point(|&t| t <= time) - 1;
    let (t0, t1) = (times[k], times[k + 1]);
    let dt = t1 - t0;
    let s = if dt > 0.0 { (time - t0) / dt } else { 0.0 };
    for i in 0..lanes {
        let v = match channel.interpolation {
            Interpolation::Step => at(k, 0, i),
            Interpolation::Linear => at(k, 0, i) + (at(k + 1, 0, i) - at(k, 0, i)) * s,
            Interpolation::CubicSpline => {
                let (s2, s3) = (s * s, s * s * s);
                (2.0 * s3 - 3.0 * s2 + 1.0) * at(k, 1, i)
                    + (s3 - 2.0 * s2 + s) * dt * at(k, 2, i)
                    + (-2.0 * s3 + 3.0 * s2) * at(k + 1, 1, i)
                    + (s3 - s2) * dt * at(k + 1, 0, i)
            }
        };
        put(i, v);
    }
}

/// `channel`'s value at `time`, `lanes` floats a key.
fn sample(channel: &Channel, lanes: usize, time: f32) -> [f32; 4] {
    let times = &channel.times;
    let cubic = channel.interpolation == Interpolation::CubicSpline;
    let stride = if cubic { lanes * 3 } else { lanes };
    let at = |key: usize, part: usize| -> [f32; 4] {
        let base = key * stride + part * lanes;
        core::array::from_fn(|i| {
            if i < lanes {
                channel.values.get(base + i).copied().unwrap_or(0.0)
            } else {
                0.0
            }
        })
    };
    let value_part = usize::from(cubic);
    let last = times.len().saturating_sub(1);
    if times.is_empty() {
        return [0.0, 0.0, 0.0, 1.0];
    }
    if time <= times[0] || last == 0 {
        return at(0, value_part);
    }
    if time >= times[last] {
        return at(last, value_part);
    }
    // The key at or before `time`.
    let k = times.partition_point(|&t| t <= time) - 1;
    let (t0, t1) = (times[k], times[k + 1]);
    let dt = t1 - t0;
    let s = if dt > 0.0 { (time - t0) / dt } else { 0.0 };
    match channel.interpolation {
        Interpolation::Step => at(k, 0),
        Interpolation::Linear => {
            let (a, b) = (at(k, 0), at(k + 1, 0));
            if lanes == 4 {
                let q = Quat::new(a[0], a[1], a[2], a[3])
                    .normalize()
                    .slerp(Quat::new(b[0], b[1], b[2], b[3]).normalize(), s);
                [q.x, q.y, q.z, q.w]
            } else {
                core::array::from_fn(|i| a[i] + (b[i] - a[i]) * s)
            }
        }
        Interpolation::CubicSpline => {
            let (p0, m0) = (at(k, 1), at(k, 2));
            let (p1, m1) = (at(k + 1, 1), at(k + 1, 0));
            let (s2, s3) = (s * s, s * s * s);
            let h00 = 2.0 * s3 - 3.0 * s2 + 1.0;
            let h10 = s3 - 2.0 * s2 + s;
            let h01 = -2.0 * s3 + 3.0 * s2;
            let h11 = s3 - s2;
            core::array::from_fn(|i| {
                h00 * p0[i] + h10 * dt * m0[i] + h01 * p1[i] + h11 * dt * m1[i]
            })
        }
    }
}

#[cfg(test)]
mod tests;
