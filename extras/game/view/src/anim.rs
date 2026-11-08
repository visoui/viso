//! The animation server: each animated entity's place in its graph and
//! the pose its model is drawn in. A frame plays each graph by the frame's
//! time under the parameters its stage animator holds, samples the clips
//! it mixes from the entity's glTF model, then bends the aims over it.
//! What the server holds is the presentation's alone: the World never
//! reads it.

use std::sync::Arc;

use viso_game::EntityId;
use viso_game::kit::{AimKind, AnimGraph, Animator, StageAnimator};
use viso_ui::scene3d::Mat4;
use viso_ui::scene3d::model::{ModelRig, Pose, ik};

/// How far a look turns a node from where the graph posed it.
const LOOK_LIMIT: f32 = 80.0 * core::f32::consts::PI / 180.0;

/// An animated entity as the server holds it.
#[derive(Debug)]
struct Entry {
    on: EntityId,
    rig: Arc<ModelRig>,
    graph: AnimGraph,
    animator: Animator,
    pose: Pose,
    /// The fill under way posed it.
    seen: bool,
}

/// The animated entities' graphs and poses, by entity.
#[derive(Debug, Default)]
pub(crate) struct AnimServer {
    entries: Vec<Entry>,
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
                        animator: Animator::default(),
                        pose: Pose::default(),
                        seen: false,
                    },
                );
                at
            }
        };
        let e = &mut self.entries[at];
        // A new model or graph starts the graph over.
        if !Arc::ptr_eq(&e.rig, rig) || !e.graph.same(&a.graph) {
            e.rig = rig.clone();
            e.graph = a.graph.clone();
            e.animator = Animator::default();
        }
        if e.seen {
            return &e.pose;
        }
        e.seen = true;
        let Entry {
            rig,
            graph,
            animator,
            pose,
            ..
        } = e;
        let length = |clip: &str| {
            rig.animation(clip)
                .map_or(0.0, |i| rig.animations[i].duration)
        };
        let graph = graph.graph();
        animator.advance(graph, &a.params, dt, &length);
        // The clips mixed in order: each toward its share of the weight so
        // far, so the pose is their weighted mean.
        rig.rest(pose);
        let mut total = 0.0;
        animator.samples(graph, &a.params, &length, |c| {
            let Some(i) = rig.animation(c.clip) else {
                return;
            };
            total += c.weight;
            if total > 0.0 {
                rig.animate(pose, i, c.time, c.weight / total);
            }
        });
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
        graph.states.push(AnimState {
            name: "walk".into(),
            motion: Motion::Clip("Walk".into()),
            looping: true,
            rate: 1.0,
        });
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
