//! The animation server: each animated entity's place in its graph and
//! the pose its model is drawn in. A frame plays each graph by the frame's
//! time under the parameters its stage animator holds, samples the clips
//! it mixes from the entity's glTF model, lays each further layer's pose
//! over the subtree its mask names by the layer's weight, then bends the
//! aims over it. The sounds its states cue on the way are kept for the
//! frame to hand the stage, at the entity.
//! What the server holds is the presentation's alone: the World never
//! reads it.

use std::sync::Arc;

use viso_game::EntityId;
use viso_game::kit::{AimKind, AnimGraph, Animator, Graph, Sfx, StageAnimator};
use viso_ui::scene3d::model::{ModelRig, Pose, Trs, ik};
use viso_ui::scene3d::{Mat4, Vec3};

/// How far a look turns a node from where the graph posed it.
const LOOK_LIMIT: f32 = 80.0 * core::f32::consts::PI / 180.0;

/// The most cued sounds kept until a frame takes them; more are dropped.
const MAX_CUED: usize = 64;

/// An animated entity as the server holds it.
#[derive(Debug)]
struct Entry {
    on: EntityId,
    rig: Arc<ModelRig>,
    graph: AnimGraph,
    /// One a layer of the graph.
    animators: Vec<Animator>,
    /// Each further layer's nodes, by node, as its mask names them.
    masks: Vec<Vec<bool>>,
    pose: Pose,
    /// The fill under way posed it.
    seen: bool,
}

/// The animated entities' graphs and poses, by entity.
#[derive(Debug, Default)]
pub(crate) struct AnimServer {
    entries: Vec<Entry>,
    /// A layer's pose before it is laid over the pose.
    scratch: Pose,
    /// The sounds the states cued, where their entities were drawn.
    cued: Vec<(Sfx, Vec3)>,
}

/// The animators of `graph`, one a layer at its first state, and the
/// nodes of `rig` each further layer's mask holds.
fn start(graph: &Graph, rig: &ModelRig) -> (Vec<Animator>, Vec<Vec<bool>>) {
    let animators = (0..graph.layers.len())
        .map(|l| Animator::of_layer(graph, l as u16))
        .collect();
    let masks = graph.layers[1..]
        .iter()
        .map(|layer| {
            let mut held = vec![layer.mask.is_none(); rig.nodes.len()];
            if let Some(root) = layer.mask.as_deref().and_then(|m| rig.node(m)) {
                let mut open = vec![root];
                while let Some(n) = open.pop() {
                    held[n] = true;
                    open.extend(rig.nodes[n].children.iter().map(|&c| c as usize));
                }
            }
            held
        })
        .collect();
    (animators, masks)
}

/// The clips of `animator`'s states mixed into `pose` in order: each
/// toward its share of the weight so far, so the pose is their weighted
/// mean.
fn sample(
    rig: &ModelRig,
    graph: &Graph,
    animator: &Animator,
    params: &[f32],
    pose: &mut Pose,
    length: &dyn Fn(&str) -> f32,
) {
    let mut total = 0.0;
    animator.samples(graph, params, length, |c| {
        let Some(i) = rig.animation(c.clip) else {
            return;
        };
        total += c.weight;
        if total > 0.0 {
            rig.animate(pose, i, c.time, c.weight / total);
        }
    });
}

/// `a` moved `w` of the way to `b`.
fn mix(a: &Trs, b: &Trs, w: f32) -> Trs {
    Trs {
        translation: a.translation + (b.translation - a.translation) * w,
        rotation: a.rotation.slerp(b.rotation, w),
        scale: a.scale + (b.scale - a.scale) * w,
    }
}

impl AnimServer {
    /// Before a fill poses its entities.
    pub(crate) fn begin(&mut self) {
        for e in &mut self.entries {
            e.seen = false;
        }
    }

    /// After a fill: an entity it did not pose is no longer animated.
    pub(crate) fn end(&mut self) {
        self.entries.retain(|e| e.seen);
    }

    /// The entities it holds.
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    /// The pose `a`'s entity is drawn in as `rig` placed by `transform`,
    /// its graph played `dt` seconds on: the first call of a fill plays
    /// it, later ones return the same pose.
    pub(crate) fn pose(
        &mut self,
        a: &StageAnimator,
        rig: &Arc<ModelRig>,
        transform: &Mat4,
        dt: f32,
    ) -> &Pose {
        let at = match self.entries.binary_search_by(|e| e.on.cmp(&a.on)) {
            Ok(at) => at,
            Err(at) => {
                self.entries.insert(
                    at,
                    Entry {
                        on: a.on,
                        rig: rig.clone(),
                        graph: a.graph.clone(),
                        animators: Vec::new(),
                        masks: Vec::new(),
                        pose: Pose::default(),
                        seen: false,
                    },
                );
                at
            }
        };
        let e = &mut self.entries[at];
        // A new model or graph starts the graph over.
        if !Arc::ptr_eq(&e.rig, rig) || !e.graph.same(&a.graph) || e.animators.is_empty() {
            e.rig = rig.clone();
            e.graph = a.graph.clone();
            (e.animators, e.masks) = start(e.graph.graph(), rig);
        }
        if e.seen {
            return &e.pose;
        }
        e.seen = true;
        let Entry {
            rig,
            graph,
            animators,
            masks,
            pose,
            ..
        } = e;
        let length = |clip: &str| {
            rig.animation(clip)
                .map_or(0.0, |i| rig.animations[i].duration)
        };
        let graph = graph.graph();
        let at = transform.transform_point(Vec3::ZERO);
        let cued = &mut self.cued;
        for animator in animators.iter_mut() {
            animator.advance_cueing(graph, &a.params, dt, &length, &mut |sfx| {
                if cued.len() < MAX_CUED {
                    cued.push((sfx, at));
                }
            });
        }
        rig.rest(pose);
        sample(rig, graph, &animators[0], &a.params, pose, &length);
        for (k, (layer, mask)) in graph.layers[1..].iter().zip(masks.iter()).enumerate() {
            let weight = layer.weight.map_or(1.0, |p| {
                a.params
                    .get(p as usize)
                    .copied()
                    .unwrap_or(0.0)
                    .clamp(0.0, 1.0)
            });
            if weight <= 0.0 {
                continue;
            }
            let scratch = &mut self.scratch;
            scratch.locals.clone_from(&pose.locals);
            sample(rig, graph, &animators[k + 1], &a.params, scratch, &length);
            for (n, local) in pose.locals.iter_mut().enumerate() {
                if mask[n] {
                    *local = mix(local, &scratch.locals[n], weight);
                }
            }
        }
        pose.solve(rig);
        if !a.aims.is_empty() {
            let into_model = transform.invert();
            for aim in &a.aims {
                let Some(node) = rig.node(&aim.node) else {
                    continue;
                };
                let target = into_model.transform_point(aim.target);
                match aim.kind {
                    AimKind::Look => ik::look_at(rig, pose, node, target, LOOK_LIMIT),
                    AimKind::Reach => ik::two_bone(rig, pose, node, target),
                };
            }
        }
        pose
    }

    /// Takes the sounds the states cued since the last take, each where
    /// its entity was drawn, in order.
    pub(crate) fn take_cued(&mut self) -> Vec<(Sfx, Vec3)> {
        core::mem::take(&mut self.cued)
    }

    /// The pose a fill drew `on` in, while it is animated.
    pub(crate) fn posed(&self, on: EntityId) -> Option<&Pose> {
        self.entries
            .binary_search_by(|e| e.on.cmp(&on))
            .ok()
            .map(|at| &self.entries[at].pose)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use viso_game::kit::{AnimState, Graph, Motion, StageAim};
    use viso_ui::scene3d::model::{
        Channel, ChannelPath, Interpolation, ModelAnimation, ModelNode, Trs,
    };
    use viso_ui::scene3d::vec3;

    /// A root and a head above it; `Walk` carries the root two metres
    /// along `z` in a second.
    fn rig() -> Arc<ModelRig> {
        let node = |name: &str, parent: Option<u32>, y: f32| ModelNode {
            name: name.into(),
            parent,
            children: Vec::new(),
            rest: Trs {
                translation: vec3(0.0, y, 0.0),
                ..Trs::default()
            },
            mesh: None,
            skin: None,
        };
        let mut nodes = vec![node("root", None, 0.0), node("Head", Some(0), 1.5)];
        nodes[0].children = vec![1];
        Arc::new(ModelRig {
            nodes,
            roots: vec![0],
            order: vec![0, 1],
            animations: vec![ModelAnimation {
                name: "Walk".into(),
                channels: vec![Channel {
                    node: 0,
                    path: ChannelPath::Translation,
                    interpolation: Interpolation::Linear,
                    times: vec![0.0, 1.0],
                    values: vec![0.0, 0.0, 0.0, 0.0, 0.0, 2.0],
                }],
                duration: 1.0,
            }],
            ..ModelRig::default()
        })
    }

    fn walker() -> StageAnimator {
        let mut graph = Graph::default();
        graph
            .states
            .push(AnimState::new("walk", Motion::Clip("Walk".into()), true));
        StageAnimator::new(EntityId::default(), AnimGraph::new(graph))
    }

    #[test]
    fn a_fill_plays_the_graph_once_and_samples_its_clips() {
        let (rig, a) = (rig(), walker());
        let mut server = AnimServer::default();
        server.begin();
        let z = |p: &Pose| p.world[0].v[14];
        assert!((z(server.pose(&a, &rig, &Mat4::IDENTITY, 0.25)) - 0.5).abs() < 1e-5);
        // A second call in the fill does not play it on.
        assert!((z(server.pose(&a, &rig, &Mat4::IDENTITY, 0.25)) - 0.5).abs() < 1e-5);
        server.end();
        server.begin();
        assert!((z(server.pose(&a, &rig, &Mat4::IDENTITY, 0.25)) - 1.0).abs() < 1e-5);
        server.end();
        assert_eq!(server.len(), 1);
        // A fill that does not pose it lets it go.
        server.begin();
        server.end();
        assert_eq!(server.len(), 0);
    }

    /// A layer over the head alone turns the head as its clip does, by its
    /// weight, the root walking under it; the walk's cue sounds where the
    /// entity is drawn.
    #[test]
    fn a_layer_lays_its_pose_over_its_mask_by_its_weight() {
        use viso_game::kit::Layer;
        use viso_ui::scene3d::model::{Channel, ChannelPath, Interpolation, ModelAnimation};
        let mut rig = (*rig()).clone();
        rig.animations.push(ModelAnimation {
            name: "Nod".into(),
            channels: vec![
                Channel {
                    node: 1,
                    path: ChannelPath::Translation,
                    interpolation: Interpolation::Step,
                    times: vec![0.0],
                    values: vec![0.0, 2.5, 0.0],
                },
                // The root's channel is outside the mask: the walk keeps it.
                Channel {
                    node: 0,
                    path: ChannelPath::Translation,
                    interpolation: Interpolation::Step,
                    times: vec![0.0],
                    values: vec![9.0, 0.0, 0.0],
                },
            ],
            duration: 1.0,
        });
        let rig = Arc::new(rig);
        let mut graph = Graph::default();
        let mut walk = AnimState::new("walk", Motion::Clip("Walk".into()), true);
        walk.events.push((0.5, Sfx::Step));
        graph.states.push(walk);
        graph.params.push("nodding".into());
        graph.layers.push(Layer {
            name: "head".into(),
            mask: Some("Head".into()),
            weight: Some(2),
        });
        let mut nod = AnimState::new("nod", Motion::Clip("Nod".into()), true);
        nod.layer = 1;
        graph.states.push(nod);
        let mut a = StageAnimator::new(EntityId::default(), AnimGraph::new(graph));
        a.params[2] = 0.5;
        let mut server = AnimServer::default();
        server.begin();
        let at = Mat4::from_translation(vec3(4.0, 0.0, -1.0));
        let pose = server.pose(&a, &rig, &at, 0.75);
        // The head's local rest 1.5, halfway to 2.5.
        assert!(
            (pose.locals[1].translation.y - 2.0).abs() < 1e-5,
            "{:?}",
            pose.locals[1]
        );
        assert!(
            pose.locals[0].translation.x.abs() < 1e-5,
            "the root is the walk's"
        );
        assert!((pose.locals[0].translation.z - 1.5).abs() < 1e-5);
        let cued = server.take_cued();
        assert_eq!(cued.len(), 1);
        assert_eq!(cued[0].0, Sfx::Step);
        assert!((cued[0].1 - vec3(4.0, 0.0, -1.0)).length() < 1e-5);
        assert!(server.take_cued().is_empty());
    }

    #[test]
    fn an_aim_turns_its_node_toward_a_target_in_the_world() {
        let rig = rig();
        let mut a = walker();
        a.aims.push(StageAim {
            node: "Head".into(),
            target: vec3(10.0, 1.5, 0.0),
            kind: AimKind::Look,
        });
        let mut server = AnimServer::default();
        server.begin();
        let pose = server.pose(&a, &rig, &Mat4::IDENTITY, 0.0);
        let m = pose.world[1].v;
        // The head's +z now points along +x, as far as the limit lets it.
        let facing = vec3(m[8], m[9], m[10]).normalize();
        assert!((facing.x - LOOK_LIMIT.sin()).abs() < 1e-3, "{facing:?}");
    }
}
