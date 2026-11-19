//! Ragdolls: `kit.ragdoll(id, push)` hands an entity drawn as a rigged glTF
//! model to the rigid-body server as a body a bone, from the pose it has
//! now, and `kit.unragdoll(id, seconds)` stands it up again where the
//! bodies lie.
//!
//! The bones are the model's skin's joints: each with a joint under it gets
//! a capsule from it to where its chain next meets a bone with a body (or
//! ends), so a hips and a spine too short for a body of their own ride the
//! one beneath them, and a hand and its fingers the forearm's; the root
//! always has one. Each body is ball-jointed to the one above it where they
//! meet, its swing held to a cone and its turning held back a little, and
//! none collides with another of the same ragdoll. Each carries a [`Bone`]
//! naming its node and where the node sits in it, so the frame poses the
//! model by the bodies, blended from and back to its animation over the
//! ragdoll's `ease`. The entity follows its root body, its own body a
//! sensor of no push meanwhile ([`Ragdoll`]).

use alloc::format;
use alloc::vec::Vec;

use viso_behavior::native::NativeError;
use viso_math::{Mat4, Quat, Vec3};
use viso_rig::Trs;

use super::Model;

use crate::storage::Store;
use crate::world::{
    Body, BodyKind, Bone, Bundle, EntityId, GameWorld, JointKind, NOBODY, Ragdoll, Shape,
    Transform, Velocity,
};

/// The most bodies a ragdoll has.
pub const MAX_BONES: usize = 24;
/// A bone shorter than this share of the model's size rides the one above.
const SHORTEST: f32 = 0.08;
/// A body's radius as a share of its length, within these shares of the
/// model's size.
const THICK: f32 = 0.25;
const THINNEST: f32 = 0.02;
const THICKEST: f32 = 0.08;
/// How far a bone swings from where it started on the one above, degrees.
const CONE: f32 = 70.0;
/// The torque holding a joint's turning back, as a share of what its
/// bone's weight turns it by held out flat.
const STIFF: f32 = 0.15;
/// How long a ragdoll blends in when made, seconds.
const EASE_IN: f32 = 0.15;
/// The node of a ragdoll's joint's [`Bone`].
const JOINT_NODE: u32 = u32::MAX;
/// The kind a [`Ragdoll`] was of when its entity had no body.
const NO_BODY: u16 = u16::MAX;

/// The shortest turn taking `+y` onto the unit `to`.
fn up_onto(to: Vec3) -> Quat {
    let d = to.y;
    if d < -0.999_999 {
        return Quat::new(1.0, 0.0, 0.0, 0.0);
    }
    // The cross of +y and `to`, half way.
    Quat::new(to.z, 0.0, -to.x, 1.0 + d).normalize()
}

/// The id of component `T` in `world`.
fn part<T: crate::storage::Component>(
    world: &GameWorld,
) -> Result<crate::storage::ComponentId, NativeError> {
    world
        .store()
        .component::<T>()
        .ok_or_else(|| NativeError::new("the world holds no such part"))
}

fn position(m: &Mat4) -> Vec3 {
    Vec3::new(m.v[12], m.v[13], m.v[14])
}

impl GameWorld {
    /// Removes the bodies and joints of `owner`'s ragdoll.
    pub(crate) fn remove_bones(&self, owner: EntityId) -> Result<(), NativeError> {
        for b in self.bones_of(owner) {
            self.remove(b)?;
        }
        Ok(())
    }

    /// Each body of `owner`'s ragdoll, and its joints.
    fn bones_of(&self, owner: EntityId) -> Vec<EntityId> {
        let store = self.store();
        let Some(c) = store.component::<Bone>() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for t in store.matching(&[c], &[]) {
            let table = store.table(t);
            for p in 0..table.pages() {
                let Some(rows) = table.column::<Bone>(p) else {
                    continue;
                };
                let ids = table.entities(p).iter().copied();
                out.extend(
                    ids.zip(rows)
                        .filter(|(_, b)| b.owner == owner)
                        .map(|(id, _)| id),
                );
            }
        }
        out
    }

    /// Makes `id` a ragdoll, each body moving as `id` did plus `push`
    /// (m/s); its bodies, root first. One that is a ragdoll already stays
    /// one, its bodies pushed.
    pub(crate) fn ragdoll(&self, id: EntityId, push: Vec3) -> Result<Vec<EntityId>, NativeError> {
        let writer = self.writer()?;
        if !push.to_array().iter().all(|v| v.is_finite()) {
            return Err(NativeError::new(format!("a ragdoll pushed by {push:?}")));
        }
        if let Some(r) = self.part_of::<Ragdoll>(writer, id)
            && r.root != NOBODY
        {
            let bones: Vec<EntityId> = self
                .bones_of(id)
                .into_iter()
                .filter(|&b| {
                    self.part_of::<Bone>(writer, b)
                        .is_some_and(|b| b.node != JOINT_NODE)
                })
                .collect();
            for &b in &bones {
                if let Some(mut v) = self.part_of::<Velocity>(writer, b) {
                    v.linear += push;
                    self.set_part(writer, b, part::<Velocity>(self)?, v)?;
                }
            }
            return Ok(bones);
        }
        let (rig, pose, foot, turn) = self.model_posed(id)?;
        let Some(skin) = rig.skins.first() else {
            return Err(NativeError::new(format!(
                "the model of {id:?} has no skin to make a ragdoll of"
            )));
        };
        let n = rig.nodes.len();
        let mut joint = alloc::vec![false; n];
        for &j in &skin.joints {
            if let Some(f) = joint.get_mut(j as usize) {
                *f = true;
            }
        }
        // Each node in the world, as the view draws it.
        let place = Mat4::from_translation(foot).mul(&turn.to_mat4());
        let world: Vec<Mat4> = pose.world.iter().map(|m| place.mul(m)).collect();
        let at = |k: usize| position(&world[k]);
        // The model's size, at rest.
        let mut rest = rig.rest_pose();
        rest.solve(&rig);
        let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
        for (k, m) in rest.world.iter().enumerate() {
            if joint[k] {
                let p = position(m).to_array();
                for a in 0..3 {
                    lo[a] = lo[a].min(p[a]);
                    hi[a] = hi[a].max(p[a]);
                }
            }
        }
        let size = (0..3).map(|a| hi[a] - lo[a]).fold(0.0f32, f32::max);
        if !(size.is_finite() && size > 1e-4) {
            return Err(NativeError::new("a ragdoll's skin has no size"));
        }
        // The joint each joint's chain goes on to: at rest, the one most
        // along the way it came (up from the root), the one with more
        // joints under it if two are alike.
        let mut under = alloc::vec![0usize; n];
        for &k in rig.order.iter().rev() {
            let k = k as usize;
            if let Some(p) = rig.nodes[k].parent
                && joint[k]
            {
                under[p as usize] += under[k] + 1;
            }
        }
        let rest_at = |k: usize| position(&rest.world[k]);
        let next: Vec<Option<usize>> = (0..n)
            .map(|k| {
                let came = match rig.nodes[k].parent {
                    Some(p) if joint[p as usize] => rest_at(k) - rest_at(p as usize),
                    _ => Vec3::new(0.0, 1.0, 0.0),
                };
                let came = if came.length() > 1e-6 {
                    came.normalize()
                } else {
                    Vec3::new(0.0, 1.0, 0.0)
                };
                let along = |c: usize| {
                    let d = rest_at(c) - rest_at(k);
                    if d.length() > 1e-6 {
                        d.normalize().dot(came)
                    } else {
                        -1.0
                    }
                };
                rig.nodes[k]
                    .children
                    .iter()
                    .map(|&c| c as usize)
                    .filter(|&c| joint[c])
                    .max_by(|&a, &b| along(a).total_cmp(&along(b)).then(under[a].cmp(&under[b])))
            })
            .collect();
        let length = |k: usize| next[k].map_or(0.0, |c| (at(c) - at(k)).length());
        // The bones that get a body: the root, and the longest of the rest.
        let root = rig
            .order
            .iter()
            .map(|&k| k as usize)
            .find(|&k| joint[k] && next[k].is_some())
            .ok_or_else(|| NativeError::new("a ragdoll's skin has no bones"))?;
        let mut long: Vec<usize> = (0..n)
            .filter(|&k| joint[k] && k != root && length(k) >= SHORTEST * size)
            .collect();
        long.sort_by(|&a, &b| length(b).total_cmp(&length(a)).then(a.cmp(&b)));
        long.truncate(MAX_BONES - 1);
        let mut bodied = alloc::vec![false; n];
        bodied[root] = true;
        for &k in &long {
            bodied[k] = true;
        }
        // Each body's capsule, down its chain to the next body or its end.
        let mut bones: Vec<(usize, Vec3, Vec3)> = Vec::new();
        for &k in &rig.order {
            let k = k as usize;
            if !bodied[k] {
                continue;
            }
            let mut end = k;
            while let Some(c) = next[end] {
                end = c;
                if bodied[c] {
                    break;
                }
            }
            bones.push((k, at(k), at(end)));
        }
        let velocity = self
            .part_of::<Velocity>(writer, id)
            .map_or(Vec3::ZERO, |v| v.linear)
            + push;
        let Some(bone_c) = self.store().component::<Bone>() else {
            return Err(NativeError::new("the world holds no bones"));
        };
        let mut ids: Vec<EntityId> = Vec::with_capacity(bones.len());
        let mut body_of = alloc::vec![None; n];
        let mut masses: Vec<f32> = Vec::with_capacity(bones.len());
        for &(k, from, to) in &bones {
            let span = to - from;
            let long = span.length();
            let radius = (THICK * long).clamp(THINNEST * size, THICKEST * size);
            let (centre, rot, height) = if long > 1e-4 {
                (
                    from + span * 0.5,
                    up_onto(span * (1.0 / long)),
                    long.max(2.0 * radius),
                )
            } else {
                (from, Quat::IDENTITY, 2.0 * radius)
            };
            let shape = Shape::capsule(radius, height);
            let body = Bundle::shaped(BodyKind::Dynamic, shape)
                .turned_to(rot)
                .model(Model::Hidden)
                .at(centre);
            let b = self.spawn(body)?;
            // Where the node sits in its body.
            let frame = Mat4::from_translation(centre).mul(&rot.to_mat4());
            let o = Trs::of_matrix(&frame.invert().mul(&world[k]));
            let bone = Bone {
                owner: id,
                node: k as u32,
                at: o.translation,
                rot: o.rotation,
                scale: o.scale,
            };
            self.set_part(writer, b, bone_c, bone)?;
            self.set_part(
                writer,
                b,
                part::<Velocity>(self)?,
                Velocity {
                    linear: velocity,
                    angular: Vec3::ZERO,
                },
            )?;
            let half = (height * 0.5 - radius).max(0.0);
            let volume =
                core::f32::consts::PI * radius * radius * (2.0 * half + 4.0 / 3.0 * radius);
            masses.push(volume);
            body_of[k] = Some(ids.len());
            ids.push(b);
        }
        // Each body jointed to the nearest above it with one, where it
        // starts.
        for (i, &(k, from, to)) in bones.iter().enumerate() {
            let mut up = rig.nodes[k].parent;
            let above = loop {
                match up {
                    Some(p) if body_of[p as usize].is_some() => break body_of[p as usize],
                    Some(p) => up = rig.nodes[p as usize].parent,
                    None => break None,
                }
            };
            let Some(a) = above else {
                continue;
            };
            let span = to - from;
            let axis = if span.length() > 1e-4 {
                span.normalize()
            } else {
                Vec3::new(0.0, 1.0, 0.0)
            };
            // Held back by a share of what its weight turns it by.
            let hold = STIFF * masses[i] * 9.81 * span.length() * 0.5;
            let j = Bundle::joint(JointKind::Ball, ids[a], ids[i])
                .axis(axis)
                .limits(0.0, CONE)
                .motor(0.0, hold)
                .at(from);
            let j = self.spawn(j)?;
            let bone = Bone {
                owner: id,
                node: JOINT_NODE,
                at: Vec3::ZERO,
                rot: Quat::IDENTITY,
                scale: Vec3::ZERO,
            };
            self.set_part(writer, j, bone_c, bone)?;
        }
        // The entity follows its root body, pushing nothing meanwhile.
        let was = match self.part_of::<Body>(writer, id) {
            Some(mut body) => {
                let was = body.kind;
                body.kind = BodyKind::Sensor as u16;
                self.set_part(writer, id, part::<Body>(self)?, body)?;
                was
            }
            None => NO_BODY,
        };
        let at = self.part_of::<Transform>(writer, id).map_or(foot, |t| t.at);
        let Some(c) = self.store().component::<Ragdoll>() else {
            return Err(NativeError::new("the world holds no ragdolls"));
        };
        let (_, from, to) = bones[0];
        let ragdoll = Ragdoll {
            root: ids[0],
            offset: at - (from + (to - from) * 0.5),
            was,
            ease: EASE_IN,
        };
        self.set_part(writer, id, c, ragdoll)?;
        Ok(ids)
    }

    /// Stands `id` up again where its ragdoll's root lies, on what is
    /// under it, its bodies gone; the frame blends its model back to its
    /// animation over `seconds`.
    pub(crate) fn unragdoll(&self, id: EntityId, seconds: f32) -> Result<(), NativeError> {
        let writer = self.writer()?;
        if !(seconds.is_finite() && seconds >= 0.0) {
            return Err(NativeError::new(format!(
                "a ragdoll blends out over a time not negative, not {seconds}"
            )));
        }
        let Some(mut r) = self
            .part_of::<Ragdoll>(writer, id)
            .filter(|r| r.root != NOBODY)
        else {
            self.skip();
            return Ok(());
        };
        let lies = self.part_of::<Transform>(writer, r.root).map(|t| t.at);
        let half = self
            .part_of::<crate::world::Collider>(writer, id)
            .map_or(0.0, |c| c.half.y);
        self.remove_bones(id)?;
        if r.was != NO_BODY
            && let Some(mut body) = self.part_of::<Body>(writer, id)
        {
            body.kind = r.was;
            self.set_part(writer, id, part::<Body>(self)?, body)?;
        }
        if let (Some(lies), Some(mut t)) = (lies, self.part_of::<Transform>(writer, id)) {
            // On what is under it, but its own bodies and itself.
            let floor = self.ground_under(lies.to_array(), 4.0, |e| {
                e == id || self.store().get::<Bone>(e).is_some_and(|b| b.owner == id)
            });
            t.at = Vec3::new(lies.x, floor.map_or(lies.y, |f| f + half), lies.z);
            self.set_part(writer, id, part::<Transform>(self)?, t)?;
        }
        if let Some(mut v) = self.part_of::<Velocity>(writer, id) {
            v.linear = Vec3::ZERO;
            self.set_part(writer, id, part::<Velocity>(self)?, v)?;
        }
        let Some(c) = self.store().component::<Ragdoll>() else {
            return Ok(());
        };
        r.root = NOBODY;
        r.ease = seconds;
        self.set_part(writer, id, c, r)
    }
}

/// Moves each ragdoll's entity to its root body: after the bodies step.
pub(crate) fn follow_roots(store: &mut Store) {
    let Some(c) = store.component::<Ragdoll>() else {
        return;
    };
    let mut follow: Vec<(EntityId, EntityId, Vec3)> = Vec::new();
    for t in store.matching(&[c], &[]) {
        let table = store.table(t);
        for p in 0..table.pages() {
            let Some(rows) = table.column::<Ragdoll>(p) else {
                continue;
            };
            let ids = table.entities(p).iter().copied();
            follow.extend(
                ids.zip(rows)
                    .filter(|(_, r)| r.root != NOBODY)
                    .map(|(id, r)| (id, r.root, r.offset)),
            );
        }
    }
    for (id, root, offset) in follow {
        let Some(at) = store.get::<Transform>(root).map(|t| t.at) else {
            continue;
        };
        if let Some(mut t) = store.get_mut::<Transform>(id) {
            t.at = at + offset;
        }
    }
}
