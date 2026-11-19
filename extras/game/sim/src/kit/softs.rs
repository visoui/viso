//! Soft props on the stage, by [`SoftBody`]: a jelly that follows an entity,
//! wobbling about it as it moves and sagging under its own weight, and a
//! cloth hung from one by its top edge, swinging as it moves and blown by
//! the stage's wind. Both rest on the ground under their entity.
//!
//! A soft prop is Presentation: the frame steps it, nothing in the
//! Simulation reads it, and it goes with its entity.

use alloc::format;
use alloc::sync::Arc;
use alloc::vec::Vec;

use viso_behavior::native::{ModelRef, NativeError};
use viso_math::Quat;

use crate::field::DistanceField;
use crate::soft::{SoftBody, SoftCollider, SoftMaterial, ball, sheet};
use crate::world::{Collider, CollisionShape, EntityId, GameWorld, ShapeKind, Transform};

type V = [f32; 3];

/// The most soft props the stage holds; past them a new one replaces none.
pub const MAX_SOFT: usize = 16;
/// How fast a jelly springs back to its shape.
const JELLY_HERTZ: f32 = 4.0;
/// How hard the air pushes on a cloth.
const CLOTH_DRAG: f32 = 1.2;
/// Substeps a frame, and the longest frame stepped whole.
const SUBSTEPS: u32 = 8;
const LONGEST: f32 = 1.0 / 20.0;
const G: V = [0.0, -9.81, 0.0];

/// What a soft prop is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SoftKind {
    Jelly,
    Cloth,
}

/// A soft prop on an entity, as the frame draws it: its particles and its
/// triangles over them, wound outward (a cloth's facing `+z` at rest, seen
/// from both sides), in linear `color`.
#[derive(Debug, Clone)]
pub struct StageSoft {
    pub owner: EntityId,
    pub kind: SoftKind,
    pub color: [f32; 3],
    body: SoftBody,
    /// Each particle's place about its owner, unturned.
    rest: Vec<V>,
    /// The particles held to their places: a cloth's top edge.
    pinned: Vec<u32>,
    /// Scratch: where each particle's place is this frame.
    goals: Vec<V>,
}

impl StageSoft {
    /// Its particles, in the world.
    pub fn positions(&self) -> &[V] {
        &self.body.positions
    }

    /// Its triangles over them.
    pub fn triangles(&self) -> &[[u32; 3]] {
        self.body.triangles()
    }
}

/// Where `id` is drawn `alpha` of the way through its tick, and how it is
/// turned; `None` once it is gone.
pub(super) fn place_of(world: &GameWorld, id: EntityId, alpha: f32) -> Option<(V, Quat)> {
    let at = world.interpolated(id, alpha)?;
    let rot = world
        .store()
        .get::<Transform>(id)
        .map_or(Quat::IDENTITY, |t| t.rot);
    Some((at.to_array(), rot))
}

/// A distance field on an entity, where it is drawn.
#[derive(Debug, Clone)]
pub(super) struct PlacedField {
    pub owner: EntityId,
    pub field: Arc<DistanceField>,
    pub at: V,
    pub turn: Quat,
}

/// The distance fields of the world's colliders, each where its entity is
/// drawn `alpha` of the way through the tick.
pub(super) fn fields_of(world: &GameWorld, alpha: f32, out: &mut Vec<PlacedField>) {
    out.clear();
    let mut found: Vec<(EntityId, u64)> = Vec::new();
    {
        let store = world.store();
        let Some(c) = store.component::<Collider>() else {
            return;
        };
        for t in store.matching(&[c], &[]) {
            let table = store.table(t);
            for p in 0..table.pages() {
                let Some(rows) = table.column::<Collider>(p) else {
                    continue;
                };
                let ids = table.entities(p).iter().copied();
                found.extend(
                    ids.zip(rows.iter())
                        .filter(|(_, c)| c.shape == ShapeKind::Field as u16)
                        .map(|(id, c)| (id, c.asset)),
                );
            }
        }
    }
    for (owner, asset) in found {
        let Some(shape) = world.geometry(ModelRef(asset)) else {
            continue;
        };
        let CollisionShape::Field(field) = &*shape else {
            continue;
        };
        if let Some((at, turn)) = place_of(world, owner, alpha) {
            out.push(PlacedField {
                owner,
                field: field.clone(),
                at,
                turn,
            });
        }
    }
}

fn turned(q: Quat, v: V) -> V {
    q.rotate(viso_math::Vec3::from_array(v)).to_array()
}

fn add(a: V, b: V) -> V {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

/// A size checked: finite, above 0 and at most `most`.
pub(super) fn size(what: &str, v: f64, most: f32) -> Result<f32, NativeError> {
    let f = v as f32;
    if f.is_finite() && f > 0.0 && f <= most {
        Ok(f)
    } else {
        Err(NativeError::new(format!(
            "a {what} is above 0 and at most {most} metres, not {v}"
        )))
    }
}

/// A color checked: finite and not negative.
pub(super) fn color(c: viso_math::Vec3) -> Result<[f32; 3], NativeError> {
    let c = c.to_array();
    if c.iter().all(|v| v.is_finite() && *v >= 0.0) {
        Ok(c)
    } else {
        Err(NativeError::new(format!(
            "a soft prop's color is finite and not negative, not {c:?}"
        )))
    }
}

/// The stage's soft props.
#[derive(Debug, Clone, Default)]
pub(super) struct Softs {
    list: Vec<StageSoft>,
}

impl Softs {
    fn put(&mut self, soft: StageSoft) {
        if let Some(k) = self.list.iter().position(|s| s.owner == soft.owner) {
            self.list[k] = soft;
        } else if self.list.len() < MAX_SOFT {
            self.list.push(soft);
        }
    }

    /// A jelly ball of `radius` on `owner`, now at `at` turned `rot`; one
    /// it held before goes.
    pub(super) fn jelly(
        &mut self,
        owner: EntityId,
        at: V,
        rot: Quat,
        radius: f32,
        color: [f32; 3],
    ) {
        let (rest, triangles) = ball(2, radius, [0.0; 3]);
        let placed: Vec<V> = rest.iter().map(|&p| add(at, turned(rot, p))).collect();
        let body = SoftBody::of_mesh(&placed, &triangles, 1.0, SoftMaterial::JELLY);
        self.put(StageSoft {
            owner,
            kind: SoftKind::Jelly,
            color,
            body,
            rest,
            pinned: Vec::new(),
            goals: Vec::new(),
        });
    }

    /// A cloth `width` by `height` hung by its top edge's middle from
    /// `owner`, now at `at` turned `rot`; one it held before goes.
    pub(super) fn cloth(
        &mut self,
        owner: EntityId,
        at: V,
        rot: Quat,
        [width, height]: [f32; 2],
        color: [f32; 3],
    ) {
        // About ten centimetres between particles, within reason.
        let columns = ((width / 0.1) as usize + 1).clamp(4, 24);
        let rows = ((height / 0.1) as usize + 1).clamp(4, 32);
        let (rest, triangles) = sheet(columns, rows, width, height, [-0.5 * width, 0.0, 0.0]);
        let placed: Vec<V> = rest.iter().map(|&p| add(at, turned(rot, p))).collect();
        let mut body = SoftBody::of_mesh(
            &placed,
            &triangles,
            width * height * 0.3,
            SoftMaterial::CLOTH,
        );
        let pinned: Vec<u32> = (0..columns as u32).collect();
        for &i in &pinned {
            body.pin(i as usize, true, 0.0);
        }
        self.put(StageSoft {
            owner,
            kind: SoftKind::Cloth,
            color,
            body,
            rest,
            pinned,
            goals: Vec::new(),
        });
    }

    /// Lets go of `owner`'s.
    pub(super) fn drop(&mut self, owner: EntityId) {
        self.list.retain(|s| s.owner != owner);
    }

    /// Steps each `dt` seconds, its owner where `place` says (a prop whose
    /// owner is gone goes with it), resting on the ground `ground` finds
    /// under its owner's point and pushed out of `fields` but its owner's,
    /// blown by `wind`.
    pub(super) fn step(
        &mut self,
        dt: f32,
        wind: V,
        place: impl Fn(EntityId) -> Option<(V, Quat)>,
        ground: impl Fn(EntityId, V) -> Option<f32>,
        fields: &[PlacedField],
    ) {
        let dt = if dt.is_finite() {
            dt.clamp(0.0, LONGEST)
        } else {
            0.0
        };
        self.list.retain_mut(|s| {
            let Some((at, rot)) = place(s.owner) else {
                return false;
            };
            if dt == 0.0 {
                return true;
            }
            s.goals.clear();
            s.goals
                .extend(s.rest.iter().map(|&p| add(at, turned(rot, p))));
            match s.kind {
                SoftKind::Jelly => s.body.follow(&s.goals, JELLY_HERTZ),
                SoftKind::Cloth => {
                    for &i in &s.pinned {
                        s.body.move_pinned(i as usize, s.goals[i as usize]);
                    }
                    s.body.blow(wind, CLOTH_DRAG);
                }
            }
            let mut colliders: Vec<SoftCollider<'_>> = fields
                .iter()
                .filter(|f| f.owner != s.owner)
                .map(|f| SoftCollider::Field {
                    field: &f.field,
                    at: f.at,
                    turn: f.turn,
                })
                .collect();
            if let Some(floor) = ground(s.owner, at) {
                colliders.push(SoftCollider::Plane {
                    normal: [0.0, 1.0, 0.0],
                    at: floor,
                });
            }
            s.body.step(dt, SUBSTEPS, G, &colliders);
            true
        });
    }

    pub(super) fn shift(&mut self, by: V) {
        for s in &mut self.list {
            s.body.shift(by);
        }
    }

    pub(super) fn clear(&mut self) {
        self.list.clear();
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = &StageSoft> + '_ {
        self.list.iter()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(n: u32) -> EntityId {
        EntityId::new(n, 0)
    }

    #[test]
    fn a_jelly_follows_its_owner_and_a_cloth_hangs_from_it() {
        let mut softs = Softs::default();
        softs.jelly(id(1), [0.0, 1.0, 0.0], Quat::IDENTITY, 0.4, [1.0, 0.2, 0.2]);
        softs.cloth(
            id(2),
            [3.0, 2.0, 0.0],
            Quat::IDENTITY,
            [1.0, 1.5],
            [0.2, 0.2, 1.0],
        );
        let centre = |s: &StageSoft| {
            let n = s.positions().len() as f32;
            s.positions()
                .iter()
                .fold([0.0; 3], |a, &p| add(a, p))
                .map(|c| c / n)
        };
        // The jelly's owner moves two metres along x over a second.
        for k in 0..240 {
            let x = (k as f32 / 60.0 * 2.0).min(2.0);
            let place = |e: EntityId| {
                Some(match e.index() {
                    1 => ([x, 1.0, 0.0], Quat::IDENTITY),
                    _ => ([3.0, 2.0, 0.0], Quat::IDENTITY),
                })
            };
            softs.step(1.0 / 60.0, [0.0; 3], place, |_, _| Some(0.0), &[]);
        }
        let jelly = softs.iter().find(|s| s.kind == SoftKind::Jelly).unwrap();
        let c = centre(jelly);
        assert!((c[0] - 2.0).abs() < 0.02, "with its owner: {c:?}");
        // Sagging a little under its weight.
        assert!(c[1] < 1.0 && c[1] > 0.95, "{c:?}");
        let cloth = softs.iter().find(|s| s.kind == SoftKind::Cloth).unwrap();
        let low = cloth
            .positions()
            .iter()
            .map(|p| p[1])
            .fold(f32::MAX, f32::min);
        assert!((low - 0.5).abs() < 0.05, "hangs its height: {low}");
        assert_eq!(cloth.positions()[0], [2.5, 2.0, 0.0], "held at its top");
        // Its owner gone, a prop goes.
        softs.step(
            1.0 / 60.0,
            [0.0; 3],
            |e| (e.index() == 1).then_some(([2.0, 1.0, 0.0], Quat::IDENTITY)),
            |_, _| None,
            &[],
        );
        assert_eq!(softs.iter().count(), 1);
    }

    #[test]
    fn a_cloth_blows_in_the_wind_and_rests_on_the_ground() {
        let mut softs = Softs::default();
        softs.cloth(id(1), [0.0, 1.0, 0.0], Quat::IDENTITY, [1.0, 2.0], [1.0; 3]);
        let place = |_| Some(([0.0, 1.0, 0.0], Quat::IDENTITY));
        for _ in 0..240 {
            softs.step(1.0 / 60.0, [0.0, 0.0, 5.0], place, |_, _| Some(0.0), &[]);
        }
        let cloth = softs.iter().next().unwrap();
        let deepest = cloth
            .positions()
            .iter()
            .map(|p| p[1])
            .fold(f32::MAX, f32::min);
        let out = cloth
            .positions()
            .iter()
            .map(|p| p[2])
            .fold(f32::MIN, f32::max);
        assert!(deepest > -0.01, "on the ground, not through it: {deepest}");
        assert!(out > 0.2, "blown along the wind: {out}");
    }

    #[test]
    fn a_cloth_hung_into_a_field_lies_on_its_surface() {
        // A bowl: a box with a ball scooped out of its top.
        let bowl = |p: V| {
            crate::field::cuboid(p, [0.0; 3], [1.5, 0.5, 1.5]).max(-crate::field::sphere(
                p,
                [0.0, 1.0, 0.0],
                1.2,
            ))
        };
        let field = DistanceField::from_fn([41, 21, 41], 0.1, [-2.0, -1.0, -2.0], bowl).unwrap();
        let fields = [PlacedField {
            owner: id(9),
            field: Arc::new(field),
            at: [0.0, 0.0, 0.0],
            turn: Quat::IDENTITY,
        }];
        let mut softs = Softs::default();
        softs.cloth(id(1), [0.0, 1.5, 0.0], Quat::IDENTITY, [1.2, 2.5], [1.0; 3]);
        for _ in 0..240 {
            let place = |_| Some(([0.0, 1.5, 0.0], Quat::IDENTITY));
            softs.step(1.0 / 60.0, [0.0; 3], place, |_, _| None, &fields);
        }
        let cloth = softs.iter().next().unwrap();
        // It hangs into the bowl and lies on it, not through it.
        let lowest = cloth
            .positions()
            .iter()
            .map(|p| p[1])
            .fold(f32::MAX, f32::min);
        assert!(lowest < 0.0, "into the bowl: {lowest}");
        for p in cloth.positions() {
            let d = fields[0].field.distance(*p);
            assert!(d > -0.01, "outside the bowl: {p:?} {d}");
        }
    }

    #[test]
    fn a_second_prop_on_an_entity_replaces_the_first_and_the_stage_holds_so_many() {
        let mut softs = Softs::default();
        for k in 0..MAX_SOFT as u32 + 4 {
            softs.jelly(id(k), [0.0; 3], Quat::IDENTITY, 0.3, [1.0; 3]);
        }
        assert_eq!(softs.iter().count(), MAX_SOFT);
        softs.cloth(id(0), [0.0; 3], Quat::IDENTITY, [1.0, 1.0], [1.0; 3]);
        assert_eq!(softs.iter().count(), MAX_SOFT);
        assert_eq!(softs.iter().next().unwrap().kind, SoftKind::Cloth);
        softs.drop(id(0));
        assert_eq!(softs.iter().count(), MAX_SOFT - 1);
    }

    #[test]
    #[ignore]
    fn how_long_a_frame_of_soft_props_takes() {
        let mut softs = Softs::default();
        for k in 0..8 {
            let at = [k as f32 * 2.0, 1.5, 0.0];
            if k % 2 == 0 {
                softs.jelly(id(k), at, Quat::IDENTITY, 0.5, [1.0; 3]);
            } else {
                softs.cloth(id(k), at, Quat::IDENTITY, [1.0, 1.5], [1.0; 3]);
            }
        }
        let frames = 600;
        let t = std::time::Instant::now();
        for f in 0..frames {
            let sway = (f as f32 * 0.05).sin();
            softs.step(
                1.0 / 60.0,
                [0.0, 0.0, 3.0],
                |e| Some(([e.index() as f32 * 2.0 + sway, 1.5, 0.0], Quat::IDENTITY)),
                |_, _| Some(0.0),
                &[],
            );
        }
        let particles: usize = softs.iter().map(|s| s.positions().len()).sum();
        eprintln!(
            "{:?} a frame, 8 props of {particles} particles",
            t.elapsed() / frames
        );
    }
}
