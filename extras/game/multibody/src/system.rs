//! The Physics-phase systems: the static world near the articulations
//! gathered, then every articulation stepped and its links' poses written
//! to their transforms.

use alloc::vec::Vec;

use viso_game::schedule::{Query, Res, ResMut, Run};
use viso_game::storage::Resource;
use viso_game::{BodyKind, Collider, EntityId, FixedTime, NOBODY, Transform, Velocity};

use crate::articulation::Articulation;
use crate::components::{Joint, Link, MultibodySettings, Tendon};
use crate::contact::StaticShape;
use crate::spatial::{Q, V3};

/// A link as the tick found it.
#[derive(Debug, Clone, Copy)]
struct Gathered {
    id: EntityId,
    link: Link,
    joint: Joint,
    /// Its parent's place in the gathered links, its root's, its depth and
    /// its index in its articulation.
    parent: u32,
    root: u32,
    depth: u32,
    local: u32,
}

const NONE: u32 = u32::MAX;

/// A tendon as the tick found it: its terms' places in the gathered links
/// and its articulation's root.
#[derive(Debug, Clone, Copy)]
struct GatheredTendon {
    tendon: Tendon,
    terms: [u32; 4],
    root: u32,
    /// Its place in query order.
    seq: u32,
}

/// What the systems keep between ticks: the buffers a step reuses. Derived
/// state, never saved.
#[derive(Debug, Clone, Default)]
pub(crate) struct Scratch {
    links: Vec<Gathered>,
    order: Vec<u32>,
    tendons: Vec<GatheredTendon>,
    statics: Vec<StaticShape>,
    model: Articulation,
}

impl Resource for Scratch {
    const NAME: &'static str = "viso::game::multibody::Scratch";
}

/// How far past a link's bounds the static world is gathered, in metres.
const REACH: f32 = 2.0;

/// Gathers the static boxes, balls and capsules whose bounds reach the
/// bounds of the links.
pub(crate) fn gather_statics(
    mut scratch: ResMut<Scratch>,
    mut links: Query<(&Link, &Transform)>,
    mut bodies: Query<(&Transform, &viso_game::Body, &Collider)>,
    _run: Run,
) {
    let scratch = &mut *scratch;
    scratch.statics.clear();
    let (mut min, mut max) = (
        V3::new(f64::MAX, f64::MAX, f64::MAX),
        V3::new(f64::MIN, f64::MIN, f64::MIN),
    );
    let mut any = false;
    for (l, t) in links.iter_mut() {
        let r = f64::from(l.half.x.abs().max(l.half.y.abs()).max(l.half.z.abs()) + REACH);
        let at = V3::from_f32(t.at);
        let lo = at - V3::new(r, r, r);
        let hi = at + V3::new(r, r, r);
        min = V3::new(min.x.min(lo.x), min.y.min(lo.y), min.z.min(lo.z));
        max = V3::new(max.x.max(hi.x), max.y.max(hi.y), max.z.max(hi.z));
        any = true;
    }
    if !any {
        return;
    }
    for (t, b, c) in bodies.iter_mut() {
        if b.kind != BodyKind::Block as u16 || c.one_way || c.shape > 2 {
            continue;
        }
        let half = V3::from_f32(c.half) * f64::from(t.scale.abs());
        let s = StaticShape::new(
            c.shape,
            V3::from_f32(t.at),
            Q::from_f32(t.rot).to_m3(),
            half,
            f64::from(c.friction.max(0.0)),
        );
        let apart = s.max.x < min.x
            || s.max.y < min.y
            || s.max.z < min.z
            || s.min.x > max.x
            || s.min.y > max.y
            || s.min.z > max.z;
        if !apart {
            scratch.statics.push(s);
        }
    }
}

/// Steps every articulation one tick and writes its links back: their
/// joints' state, their transforms and velocities.
pub(crate) fn step_articulations(
    settings: Res<MultibodySettings>,
    time: Res<FixedTime>,
    mut scratch: ResMut<Scratch>,
    mut links: Query<(EntityId, &Link, &mut Joint, &mut Transform, &mut Velocity)>,
    mut tendons: Query<&Tendon>,
    _run: Run,
) {
    let scratch = &mut *scratch;
    let dt = if time.dt > 0.0 { time.dt } else { 1.0 / 60.0 };
    scratch.links.clear();
    for (id, l, j, _, _) in links.iter_mut() {
        scratch.links.push(Gathered {
            id,
            link: *l,
            joint: *j,
            parent: NONE,
            root: NONE,
            depth: 0,
            local: NONE,
        });
    }
    if scratch.links.is_empty() {
        return;
    }
    let found = &mut scratch.links;
    found.sort_unstable_by_key(|g| g.id);
    let find = |found: &[Gathered], id: EntityId| {
        found
            .binary_search_by_key(&id, |g| g.id)
            .map_or(NONE, |i| i as u32)
    };
    for i in 0..found.len() {
        let parent = found[i].link.parent;
        found[i].parent = if parent == NOBODY {
            NONE
        } else {
            match find(found, parent) {
                // A link whose parent is gone is not stepped.
                NONE => i as u32,
                p => p,
            }
        };
    }
    // Each link's root and depth, walking up; a broken or cyclic chain has
    // no root.
    let n = found.len();
    for i in 0..n {
        let (mut at, mut depth) = (i, 0u32);
        let root = loop {
            let p = found[at].parent;
            if p == NONE {
                break at as u32;
            }
            if p as usize == at || depth as usize >= n {
                break NONE;
            }
            at = p as usize;
            depth += 1;
        };
        found[i].root = root;
        found[i].depth = depth;
    }
    scratch.order.clear();
    scratch
        .order
        .extend((0..n as u32).filter(|&i| found[i as usize].root != NONE));
    scratch.order.sort_unstable_by_key(|&i| {
        let g = &found[i as usize];
        (found[g.root as usize].id, g.depth, g.id)
    });
    scratch.tendons.clear();
    for (seq, t) in tendons.iter_mut().enumerate() {
        let mut terms = [NONE; 4];
        let mut root = NONE;
        let mut fine = true;
        for (k, (id, c)) in t.terms().into_iter().enumerate() {
            if id == NOBODY || c == 0.0 {
                continue;
            }
            let g = find(found, id);
            if g == NONE || found[g as usize].root == NONE {
                fine = false;
                break;
            }
            let r = found[g as usize].root;
            if root != NONE && root != r {
                fine = false;
                break;
            }
            root = r;
            terms[k] = g;
        }
        if fine && root != NONE {
            scratch.tendons.push(GatheredTendon {
                tendon: *t,
                terms,
                root,
                seq: seq as u32,
            });
        }
    }
    scratch
        .tendons
        .sort_unstable_by_key(|t| (found[t.root as usize].id, t.seq));
    let settings = *settings;
    let mut start = 0;
    let mut next_tendon = 0;
    while start < scratch.order.len() {
        let root = found[scratch.order[start] as usize].root;
        let mut end = start;
        let model = &mut scratch.model;
        model.clear();
        while end < scratch.order.len() && found[scratch.order[end] as usize].root == root {
            let g = scratch.order[end] as usize;
            let parent = found[g].parent;
            let parent = (parent != NONE).then(|| found[parent as usize].local as usize);
            let local = model.push(parent, &found[g].link, &found[g].joint);
            found[g].local = local as u32;
            end += 1;
        }
        let root_id = found[root as usize].id;
        while next_tendon < scratch.tendons.len()
            && found[scratch.tendons[next_tendon].root as usize].id < root_id
        {
            next_tendon += 1;
        }
        while next_tendon < scratch.tendons.len() && scratch.tendons[next_tendon].root == root {
            let t = &scratch.tendons[next_tendon];
            let terms = t
                .terms
                .map(|g| (g != NONE).then(|| found[g as usize].local as usize));
            model.push_tendon(terms, &t.tendon);
            next_tendon += 1;
        }
        model.step(dt, &settings, &scratch.statics);
        for k in start..end {
            let g = &found[scratch.order[k] as usize];
            let local = g.local as usize;
            let (at, turn) = model.pose(local);
            let (linear, angular) = model.world_velocity(local);
            let Some((_, _, mut joint, mut t, mut v)) = links.get_mut(g.id) else {
                continue;
            };
            let mut state = *joint;
            model.write_state(local, &mut state);
            if state != *joint {
                *joint = state;
            }
            let (at, rot) = (at.to_f32(), turn.to_f32());
            if t.at != at || t.rot != rot {
                t.at = at;
                t.rot = rot;
            }
            let (linear, angular) = (linear.to_f32(), angular.to_f32());
            if v.linear != linear || v.angular != angular {
                v.linear = linear;
                v.angular = angular;
            }
        }
        start = end;
    }
}
