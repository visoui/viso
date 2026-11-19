//! Clips the Simulation plays: root motion and the poses its hits are
//! tested against.
//!
//! A host registers the rig of each model asset an entity may be drawn as
//! ([`GameWorld::register_rig`]), the one its view draws. A Simulation hook
//! plays a clip of it on an entity (`world.play(id, "Lunge", 1.0, false)`):
//! each tick's Physics phase, before the bodies step, advances the clip by
//! the tick and moves the entity by what its root node moved along `x` and
//! `z`, turned to the entity's facing, as the view turns the model: a
//! character walks it (so it collides on the way), any other root is put
//! there. `world.node_at(id, "hand_r")` is where a node of the model
//! stands in the world in the pose the clip has now, the model's origin at
//! the bottom of the entity's collider as the view draws it: what a hit is
//! tested against. Sampling a rig gives the same bits on every target, so
//! both are deterministic and answered in the tick they are asked in.
//!
//! What is played is the revision's ([`Playing`]): snapshots, restores and
//! rollbacks carry it. The view draws an entity playing a clip in that
//! clip's pose over its graph's, its root kept in place where the root
//! moves the entity.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::sync::Arc;
use alloc::vec::Vec;

use viso_behavior::native::{ModelRef, NativeError};
use viso_ende::{Decoder, Encoder};
use viso_math::Vec3;
use viso_rig::{ModelRig, Pose};

use super::components::{AssetModel, Character, Collider, Facing, Parent, Transform};
use super::{EntityId, FORWARD, GameWorld, dead};
use crate::storage::{Resource, Store};

/// A clip an entity plays: the rig's animation, how far into it, how fast
/// and whether it comes round, and whether its root moves the entity.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Play {
    pub id: EntityId,
    pub asset: u64,
    pub clip: u32,
    pub time: f32,
    pub speed: f32,
    pub looped: bool,
    pub root: bool,
}

/// The clips the Simulation plays, by entity.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Playing(pub(crate) Vec<Play>);

impl Playing {
    /// What `id` plays, if anything.
    pub fn of(&self, id: EntityId) -> Option<&Play> {
        let at = self.0.binary_search_by_key(&id, |p| p.id).ok()?;
        Some(&self.0[at])
    }

    pub fn plays(&self) -> &[Play] {
        &self.0
    }
}

impl Resource for Playing {
    const NAME: &'static str = "viso::game::Playing";

    fn save(&self, out: &mut Vec<u8>) -> bool {
        // Nothing played: as no resource at all.
        if self.0.is_empty() {
            return false;
        }
        let mut enc = Encoder::appending(core::mem::take(out));
        enc.write_varint(self.0.len() as u64);
        for p in &self.0 {
            enc.write_u32(p.id.index());
            enc.write_u32(p.id.generation());
            enc.write_u64(p.asset);
            enc.write_varint(u64::from(p.clip));
            enc.write_u32(viso_behavior::codec::canonical_f32_bits(p.time));
            enc.write_u32(viso_behavior::codec::canonical_f32_bits(p.speed));
            enc.write_u8(u8::from(p.looped) | u8::from(p.root) << 1);
        }
        *out = enc.into_bytes();
        true
    }

    fn load(bytes: &[u8]) -> Option<Playing> {
        let mut dec = Decoder::new(bytes);
        let n = dec.read_count(bytes.len()).ok()?;
        let mut plays = Vec::with_capacity(n);
        for _ in 0..n {
            let id = EntityId::new(dec.read_u32().ok()?, dec.read_u32().ok()?);
            let asset = dec.read_u64().ok()?;
            let clip = u32::try_from(dec.read_varint().ok()?).ok()?;
            let time = f32::from_bits(dec.read_u32().ok()?);
            let speed = f32::from_bits(dec.read_u32().ok()?);
            let flags = dec.read_u8().ok()?;
            plays.push(Play {
                id,
                asset,
                clip,
                time,
                speed,
                looped: flags & 1 != 0,
                root: flags & 2 != 0,
            });
        }
        dec.finish().ok()?;
        plays.is_sorted_by_key(|p| p.id).then_some(Playing(plays))
    }
}

/// The rigs registered, by model asset.
#[derive(Debug, Default)]
pub(crate) struct RigLibrary {
    rigs: BTreeMap<u64, Arc<ModelRig>>,
    /// The pose `node_at` samples into.
    scratch: Pose,
}

/// Where a model's `x` and `z` go for an entity facing `facing`: as the
/// view turns it.
fn turned(facing: [f32; 2], x: f32, z: f32) -> (f32, f32) {
    let [fx, fz] = facing;
    if fx == 0.0 && fz == 0.0 {
        return (x, z);
    }
    (x * -fz + z * -fx, x * fx + z * -fz)
}

/// The turn about up that takes a model's `x` and `z` where [`turned`]
/// does.
fn facing_turn(facing: [f32; 2]) -> viso_math::Quat {
    let [fx, fz] = facing;
    let l = libm::sqrtf(fx * fx + fz * fz);
    if l == 0.0 {
        return viso_math::Quat::IDENTITY;
    }
    // cos θ = -fz, sin θ = -fx, by the half angle.
    let (c, s) = (-fz / l, -fx / l);
    let half_cos = libm::sqrtf(((1.0 + c) * 0.5).max(0.0));
    let half_sin = libm::sqrtf(((1.0 - c) * 0.5).max(0.0));
    let half_sin = if s < 0.0 { -half_sin } else { half_sin };
    viso_math::Quat::new(0.0, half_sin, 0.0, half_cos)
}

impl GameWorld {
    /// Registers `rig` as the rig of model `asset`, the one its view draws:
    /// what a clip played on an entity drawn as it samples.
    pub fn register_rig(&self, asset: ModelRef, rig: Arc<ModelRig>) {
        self.rigs.borrow_mut().rigs.insert(asset.0, rig);
    }

    /// The rig of `asset`, if registered.
    pub fn rig(&self, asset: ModelRef) -> Option<Arc<ModelRig>> {
        self.rigs.borrow().rigs.get(&asset.0).cloned()
    }

    /// What `id` plays, if anything.
    pub fn played(&self, id: EntityId) -> Option<Play> {
        self.store
            .borrow()
            .resource::<Playing>()
            .and_then(|p| p.of(id).copied())
    }

    /// Plays clip `clip` of `id`'s model from its start at `speed`, coming
    /// round when `looped`, its root moving `id` when `root`; in place of
    /// what it played.
    pub(crate) fn play(
        &self,
        id: EntityId,
        clip: &str,
        speed: f32,
        looped: bool,
        root: bool,
    ) -> Result<(), NativeError> {
        self.writer()?;
        let asset = {
            let store = self.store.borrow();
            if !store.contains(id) {
                return Err(dead(id));
            }
            store.get::<AssetModel>(id).map(|a| a.resource)
        };
        let Some(asset) = asset else {
            return Err(NativeError::new(format!(
                "{id:?} is drawn as no model: it has no clips"
            )));
        };
        let Some(rig) = self.rig(ModelRef(asset)) else {
            return Err(NativeError::new(format!(
                "the model of {id:?} has no rig registered"
            )));
        };
        let Some(index) = rig.animation(clip) else {
            return Err(NativeError::new(format!("the model has no clip `{clip}`")));
        };
        if !speed.is_finite() {
            return Err(NativeError::new(format!("a clip played at {speed}")));
        }
        let play = Play {
            id,
            asset,
            clip: index as u32,
            time: 0.0,
            speed,
            looped,
            root,
        };
        self.write_playing(|p| match p.0.binary_search_by_key(&id, |p| p.id) {
            Ok(at) => p.0[at] = play,
            Err(at) => p.0.insert(at, play),
        });
        Ok(())
    }

    /// Stops what `id` plays.
    pub(crate) fn stop_clip(&self, id: EntityId) -> Result<(), NativeError> {
        self.writer()?;
        if self.played(id).is_some() {
            self.write_playing(|p| p.0.retain(|p| p.id != id));
        }
        Ok(())
    }

    /// Writes what is played, in the running hook's transaction.
    fn write_playing(&self, f: impl FnOnce(&mut Playing)) {
        {
            let mut store = self.store.borrow_mut();
            if store.resource::<Playing>().is_none() {
                store.insert_resource(Playing::default());
            }
        }
        let id = self.ids.playing;
        self.with_txn(|txn| {
            if let Some(playing) = txn.resource_mut::<Playing>(id) {
                f(playing);
            }
        });
    }

    /// Where node `node` of `id`'s model stands in the world in the pose
    /// what `id` plays has now (at rest when it plays nothing): the model's
    /// origin at the bottom of `id`'s collider, turned to its facing.
    pub fn node_at(&self, id: EntityId, node: &str) -> Result<Vec3, NativeError> {
        let store = self.store.borrow();
        if !store.contains(id) {
            return Err(dead(id));
        }
        let Some(asset) = store.get::<AssetModel>(id).map(|a| a.resource) else {
            return Err(NativeError::new(format!("{id:?} is drawn as no model")));
        };
        let mut library = self.rigs.borrow_mut();
        let RigLibrary { rigs, scratch } = &mut *library;
        let Some(rig) = rigs.get(&asset) else {
            return Err(NativeError::new(format!(
                "the model of {id:?} has no rig registered"
            )));
        };
        let Some(n) = rig.node(node) else {
            return Err(NativeError::new(format!("the model has no node `{node}`")));
        };
        rig.rest(scratch);
        if let Some(p) = store.resource::<Playing>().and_then(|p| p.of(id)) {
            rig.animate(scratch, p.clip as usize, p.time, 1.0);
            if p.root {
                keep_in_place(rig, scratch);
            }
        }
        scratch.solve(rig);
        let local = scratch.world[n].transform_point(Vec3::ZERO);
        let facing = store
            .get::<Facing>(id)
            .map_or(FORWARD, |f| [f.dir.x, f.dir.y]);
        let at = store.get::<Transform>(id).map_or(Vec3::ZERO, |t| t.at);
        let lift = store.get::<Collider>(id).map_or(0.0, |c| c.half.y);
        let (x, z) = turned(facing, local.x, local.z);
        Ok(Vec3::new(at.x + x, at.y - lift + local.y, at.z + z))
    }

    /// `id`'s model's rig and the pose what it plays has now (at rest when
    /// it plays nothing), solved in the model's space, and where the model
    /// stands: its origin at the bottom of `id`'s collider, turned to its
    /// facing about up, as the view draws it.
    pub(crate) fn model_posed(
        &self,
        id: EntityId,
    ) -> Result<(Arc<ModelRig>, Pose, Vec3, viso_math::Quat), NativeError> {
        let store = self.store.borrow();
        if !store.contains(id) {
            return Err(dead(id));
        }
        let Some(asset) = store.get::<AssetModel>(id).map(|a| a.resource) else {
            return Err(NativeError::new(format!("{id:?} is drawn as no model")));
        };
        let Some(rig) = self.rig(ModelRef(asset)) else {
            return Err(NativeError::new(format!(
                "the model of {id:?} has no rig registered"
            )));
        };
        let mut pose = rig.rest_pose();
        if let Some(p) = store.resource::<Playing>().and_then(|p| p.of(id)) {
            rig.animate(&mut pose, p.clip as usize, p.time, 1.0);
            if p.root {
                keep_in_place(&rig, &mut pose);
            }
        }
        pose.solve(&rig);
        let facing = store
            .get::<Facing>(id)
            .map_or(FORWARD, |f| [f.dir.x, f.dir.y]);
        let at = store.get::<Transform>(id).map_or(Vec3::ZERO, |t| t.at);
        let lift = store.get::<Collider>(id).map_or(0.0, |c| c.half.y);
        Ok((
            rig,
            pose,
            Vec3::new(at.x, at.y - lift, at.z),
            facing_turn(facing),
        ))
    }

    /// Advances every clip played by `dt` and moves each entity whose root
    /// moves it: in the Physics phase, before the bodies step.
    pub(super) fn motion_step(&self, store: &mut Store, dt: f32) {
        let Some(playing) = store.resource::<Playing>() else {
            return;
        };
        if playing.0.is_empty() {
            return;
        }
        let mut plays = playing.0.clone();
        let rigs = self.rigs.borrow();
        let mut moves = Vec::new();
        plays.retain(|p| store.contains(p.id));
        for p in &mut plays {
            let Some(rig) = rigs.rigs.get(&p.asset) else {
                continue;
            };
            let Some(animation) = rig.animations.get(p.clip as usize) else {
                continue;
            };
            let length = animation.duration;
            let (from, mut to) = (p.time, p.time + dt * p.speed);
            let mut came_round = 0;
            if p.looped && length > 0.0 {
                while to >= length {
                    to -= length;
                    came_round += 1;
                }
                while to < 0.0 {
                    to += length;
                    came_round -= 1;
                }
            } else {
                to = to.clamp(0.0, length.max(0.0));
            }
            p.time = to;
            if !p.root {
                continue;
            }
            let Some(root) = rig.motion_root() else {
                continue;
            };
            let at = |t: f32| rig.translation_at(p.clip as usize, root, t);
            let (Some(a), Some(b)) = (at(from), at(to)) else {
                continue;
            };
            // Each time round adds the clip's whole way.
            let mut way = b - a;
            if came_round != 0
                && let (Some(start), Some(end)) = (at(0.0), at(length))
            {
                way += (end - start) * came_round as f32;
            }
            if way.x != 0.0 || way.z != 0.0 {
                moves.push((p.id, way.x, way.z));
            }
        }
        drop(rigs);
        for (id, x, z) in moves {
            let facing = store
                .get::<Facing>(id)
                .map_or(FORWARD, |f| [f.dir.x, f.dir.y]);
            let (x, z) = turned(facing, x, z);
            if let Some(mut c) = store.get_mut::<Character>(id) {
                if dt > 0.0 {
                    c.walk.x += x / dt;
                    c.walk.z += z / dt;
                }
            } else if !store.has::<Parent>(id)
                && let Some(mut t) = store.get_mut::<Transform>(id)
            {
                t.at.x += x;
                t.at.z += z;
            }
        }
        if let Some(playing) = store.resource_mut::<Playing>() {
            playing.0 = plays;
        }
    }
}

/// Holds the root of `pose` where it rests along `x` and `z`: what moves
/// the entity is not drawn again on the model.
pub fn keep_in_place(rig: &ModelRig, pose: &mut Pose) {
    let Some(root) = rig.motion_root() else {
        return;
    };
    let (Some(local), Some(node)) = (pose.locals.get_mut(root), rig.nodes.get(root)) else {
        return;
    };
    local.translation.x = node.rest.translation.x;
    local.translation.z = node.rest.translation.z;
}
