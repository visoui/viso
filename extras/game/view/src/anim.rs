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

use viso_game::kit::{AimKind, AnimGraph, Animator, Graph, Motion, Sfx, StageAnimator};
use viso_game::{EntityId, Play, keep_in_place};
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
    /// The rig's animation each clip the graph names plays, and how long.
    clips: Clips,
    /// The node each aim bends, by aim, and the name it was found by.
    aims: Vec<(Arc<str>, Option<usize>)>,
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
    /// The entities with no graph that play a clip the Simulation plays,
    /// by entity: each one's pose and whether the fill posed it.
    played: Vec<(EntityId, Pose, bool)>,
}

/// Where a graph holds a clip's name, and the rig's animation of that name
/// with its length, when the rig has one.
type ClipAt = ((usize, usize), Option<(usize, f32)>);

/// The rig's animations the clips of a graph name, by where the graph holds
/// each name: found once, not by name each frame.
#[derive(Debug, Default)]
struct Clips(Vec<ClipAt>);

impl Clips {
    fn of(graph: &Graph, rig: &ModelRig) -> Clips {
        let mut clips = Vec::new();
        let mut name = |c: &str| {
            let found = rig.animation(c).map(|i| (i, rig.animations[i].duration));
            clips.push(((c.as_ptr() as usize, c.len()), found));
        };
        for state in &graph.states {
            match &state.motion {
                Motion::Clip(c) => name(c),
                Motion::Blend { points, .. } => points.iter().for_each(|(_, c)| name(c)),
                Motion::Blend2 { points, .. } => points.iter().for_each(|(_, c)| name(c)),
            }
        }
        clips.sort_unstable_by_key(|&(at, _)| at);
        clips.dedup_by_key(|&mut (at, _)| at);
        Clips(clips)
    }

    /// The animation `clip` plays and how long, `clip` one of the graph's.
    fn get(&self, clip: &str) -> Option<(usize, f32)> {
        let at = (clip.as_ptr() as usize, clip.len());
        self.0
            .binary_search_by_key(&at, |&(at, _)| at)
            .ok()
            .and_then(|i| self.0[i].1)
    }

    fn length(&self, clip: &str) -> f32 {
        self.get(clip).map_or(0.0, |(_, d)| d)
    }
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
    clips: &Clips,
) {
    let mut total = 0.0;
    animator.samples(graph, params, &|c| clips.length(c), |c| {
        let Some((i, _)) = clips.get(c.clip) else {
            return;
        };
        total += c.weight;
        if total > 0.0 {
            rig.animate(pose, i, c.time, c.weight / total);
        }
    });
}

/// The clips of `animator`'s states added to `pose`, each its change from
/// its first frame by its weight, times `weight`.
fn add(
    rig: &ModelRig,
    graph: &Graph,
    animator: &Animator,
    params: &[f32],
    pose: &mut Pose,
    clips: &Clips,
    weight: f32,
) {
    animator.samples(graph, params, &|c| clips.length(c), |c| {
        if let Some((i, _)) = clips.get(c.clip) {
            rig.animate_additive(pose, i, c.time, c.weight * weight);
        }
    });
}

/// The clip `play` the Simulation plays laid over `pose` whole: its root
/// kept in place when the root moves the entity, which the world does.
fn lay_play(rig: &ModelRig, pose: &mut Pose, play: &Play) {
    rig.animate(pose, play.clip as usize, play.time, 1.0);
    if play.root {
        keep_in_place(rig, pose);
    }
}

/// `a` moved `w` of the way to `b`.
fn mix(a: &Trs, b: &Trs, w: f32) -> Trs {
    Trs {
        translation: a.translation + (b.translation - a.translation) * w,
        rotation: a.rotation.slerp_portable(b.rotation, w),
        scale: a.scale + (b.scale - a.scale) * w,
    }
}

impl AnimServer {
    /// Before a fill poses its entities.
    pub(crate) fn begin(&mut self) {
        for e in &mut self.entries {
            e.seen = false;
        }
        for p in &mut self.played {
            p.2 = false;
        }
    }

    /// After a fill: an entity it did not pose is no longer animated.
    pub(crate) fn end(&mut self) {
        self.entries.retain(|e| e.seen);
        self.played.retain(|p| p.2);
    }

    /// The pose `on`, which has no graph, is drawn in: `rig` at rest under
    /// the clip `play` the Simulation plays on it.
    pub(crate) fn played_pose(&mut self, on: EntityId, rig: &ModelRig, play: &Play) -> &Pose {
        let at = match self.played.binary_search_by(|p| p.0.cmp(&on)) {
            Ok(at) => at,
            Err(at) => {
                self.played.insert(at, (on, Pose::default(), false));
                at
            }
        };
        let (_, pose, seen) = &mut self.played[at];
        if !*seen {
            *seen = true;
            rig.rest(pose);
            lay_play(rig, pose, play);
            pose.solve(rig);
        }
        pose
    }

    /// The entities it holds.
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    /// The pose `a`'s entity is drawn in as `rig` placed by `transform`,
    /// its graph played `dt` seconds on: the first call of a fill plays
    /// it, later ones return the same pose.
    /// A clip the Simulation plays on it, `play`, is laid over the graph's
    /// pose.
    pub(crate) fn pose(
        &mut self,
        a: &StageAnimator,
        rig: &Arc<ModelRig>,
        transform: &Mat4,
        dt: f32,
        play: Option<&Play>,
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
                        clips: Clips::default(),
                        aims: Vec::new(),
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
            e.clips = Clips::of(e.graph.graph(), rig);
            e.aims.clear();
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
            clips,
            aims,
            ..
        } = e;
        let length = |clip: &str| clips.length(clip);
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
        sample(rig, graph, &animators[0], &a.params, pose, clips);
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
            if layer.additive {
                add(
                    rig,
                    graph,
                    &animators[k + 1],
                    &a.params,
                    scratch,
                    clips,
                    weight,
                );
                for (n, local) in pose.locals.iter_mut().enumerate() {
                    if mask[n] {
                        *local = scratch.locals[n];
                    }
                }
                continue;
            }
            sample(rig, graph, &animators[k + 1], &a.params, scratch, clips);
            for (n, local) in pose.locals.iter_mut().enumerate() {
                if mask[n] {
                    *local = mix(local, &scratch.locals[n], weight);
                }
            }
        }
        if let Some(play) = play {
            lay_play(rig, pose, play);
        }
        pose.solve(rig);
        if !a.aims.is_empty() {
            let into_model = transform.invert();
            aims.truncate(a.aims.len());
            for (k, aim) in a.aims.iter().enumerate() {
                if aims.get(k).is_none_or(|(name, _)| *name != aim.node) {
                    let found = (aim.node.clone(), rig.node(&aim.node));
                    match aims.get_mut(k) {
                        Some(held) => *held = found,
                        None => aims.push(found),
                    }
                }
                let Some(node) = aims[k].1 else {
                    continue;
                };
                let target = into_model.transform_point(aim.target);
                let w = aim.weight;
                match aim.kind {
                    AimKind::Look => {
                        let above = aim.above as usize;
                        ik::look_along(rig, pose, node, above, target, LOOK_LIMIT, w)
                    }
                    AimKind::Reach => {
                        let pole = aim.pole.map(|p| into_model.transform_point(p));
                        ik::two_bone_toward(rig, pose, node, target, pole, w)
                    }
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
    fn a_clip_the_simulation_plays_is_drawn_its_root_kept_where_it_moves_the_entity() {
        let rig = rig();
        let mut server = AnimServer::default();
        let play = |root| Play {
            id: EntityId::default(),
            asset: 0,
            clip: 0,
            time: 0.5,
            speed: 1.0,
            looped: true,
            root,
        };
        let z = |p: &Pose| p.world[0].v[14];
        server.begin();
        let on = EntityId::new(1, 0);
        assert_eq!(z(server.played_pose(on, &rig, &play(true))), 0.0);
        let other = EntityId::new(2, 0);
        assert!((z(server.played_pose(other, &rig, &play(false))) - 1.0).abs() < 1e-5);
        server.end();
        // Laid over a graph's pose, whole.
        server.begin();
        let a = walker();
        let pose = server.pose(&a, &rig, &Mat4::IDENTITY, 0.25, Some(&play(false)));
        assert!((z(pose) - 1.0).abs() < 1e-5);
        server.end();
        // A fill that poses neither lets them go.
        server.begin();
        server.end();
        assert_eq!(server.len(), 0);
        assert!(server.played.is_empty());
    }

    #[test]
    fn a_fill_plays_the_graph_once_and_samples_its_clips() {
        let (rig, a) = (rig(), walker());
        let mut server = AnimServer::default();
        server.begin();
        let z = |p: &Pose| p.world[0].v[14];
        assert!((z(server.pose(&a, &rig, &Mat4::IDENTITY, 0.25, None)) - 0.5).abs() < 1e-5);
        // A second call in the fill does not play it on.
        assert!((z(server.pose(&a, &rig, &Mat4::IDENTITY, 0.25, None)) - 0.5).abs() < 1e-5);
        server.end();
        server.begin();
        assert!((z(server.pose(&a, &rig, &Mat4::IDENTITY, 0.25, None)) - 1.0).abs() < 1e-5);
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
    /// An additive layer adds its clip's change from its first frame over
    /// the walk: the head bobs up from where the walk holds it, the root's
    /// held channel adds nothing.
    #[test]
    fn an_additive_layer_adds_its_change_over_the_layers_before_it() {
        use viso_game::kit::Layer;
        let mut rig = (*rig()).clone();
        let still = |node, v: [f32; 3]| Channel {
            node,
            path: ChannelPath::Translation,
            interpolation: Interpolation::Linear,
            times: vec![0.0, 1.0],
            values: [v, v].concat(),
        };
        rig.animations.push(ModelAnimation {
            name: "Bob".into(),
            channels: vec![
                Channel {
                    values: vec![0.0, 0.0, 0.0, 0.0, 0.4, 0.0],
                    ..still(1, [0.0; 3])
                },
                still(0, [9.0, 0.0, 0.0]),
            ],
            duration: 1.0,
        });
        let rig = Arc::new(rig);
        let mut graph = Graph::default();
        graph
            .states
            .push(AnimState::new("walk", Motion::Clip("Walk".into()), true));
        graph.layers.push(Layer {
            name: "breath".into(),
            mask: None,
            weight: None,
            additive: true,
        });
        let mut bob = AnimState::new("bob", Motion::Clip("Bob".into()), true);
        bob.layer = 1;
        graph.states.push(bob);
        let a = StageAnimator::new(EntityId::default(), AnimGraph::new(graph));
        let mut server = AnimServer::default();
        server.begin();
        let pose = server.pose(&a, &rig, &Mat4::IDENTITY, 0.5, None);
        assert!(
            (pose.locals[1].translation.y - 1.7).abs() < 1e-5,
            "{:?}",
            pose.locals[1]
        );
        assert!(pose.locals[0].translation.x.abs() < 1e-5);
        assert!((pose.locals[0].translation.z - 1.0).abs() < 1e-5);
    }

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
            additive: false,
        });
        let mut nod = AnimState::new("nod", Motion::Clip("Nod".into()), true);
        nod.layer = 1;
        graph.states.push(nod);
        let mut a = StageAnimator::new(EntityId::default(), AnimGraph::new(graph));
        a.params[2] = 0.5;
        let mut server = AnimServer::default();
        server.begin();
        let at = Mat4::from_translation(vec3(4.0, 0.0, -1.0));
        let pose = server.pose(&a, &rig, &at, 0.75, None);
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
        a.aims
            .push(StageAim::new("Head", vec3(10.0, 1.5, 0.0), AimKind::Look));
        let mut server = AnimServer::default();
        server.begin();
        let pose = server.pose(&a, &rig, &Mat4::IDENTITY, 0.0, None);
        let m = pose.world[1].v;
        // The head's +z now points along +x, as far as the limit lets it.
        let facing = vec3(m[8], m[9], m[10]).normalize();
        assert!((facing.x - LOOK_LIMIT.sin()).abs() < 1e-3, "{facing:?}");
    }

    /// What posing costs an entity a frame: a 60-node chain, a plane blend
    /// of four clips turning every node, a look and a reach. Timing only;
    /// `cargo test --release -p viso-game-view --lib pose_cost -- --ignored
    /// --nocapture`.
    #[test]
    #[ignore]
    fn pose_cost() {
        const NODES: u32 = 60;
        let nodes = (0..NODES)
            .map(|n| ModelNode {
                name: format!("n{n}"),
                parent: n.checked_sub(1),
                children: if n + 1 < NODES {
                    vec![n + 1]
                } else {
                    Vec::new()
                },
                rest: Trs {
                    translation: vec3(0.0, 0.1, 0.0),
                    ..Trs::default()
                },
                mesh: None,
                skin: None,
            })
            .collect();
        let clip = |name: &str, turn: f32| ModelAnimation {
            name: name.into(),
            channels: (0..NODES)
                .map(|n| {
                    let q = viso_ui::scene3d::Quat::from_axis_angle(vec3(0.0, 0.0, 1.0), turn);
                    Channel {
                        node: n,
                        path: ChannelPath::Rotation,
                        interpolation: Interpolation::Linear,
                        times: (0..30).map(|k| k as f32 / 30.0).collect(),
                        values: (0..30).flat_map(|_| [q.x, q.y, q.z, q.w]).collect(),
                    }
                })
                .collect(),
            duration: 1.0,
        };
        let rig = Arc::new(ModelRig {
            nodes,
            roots: vec![0],
            order: (0..NODES).collect(),
            animations: ["Idle", "Walk", "Left", "Right"]
                .iter()
                .enumerate()
                .map(|(k, n)| clip(n, 0.1 * k as f32))
                .collect(),
            ..ModelRig::default()
        });
        let mut graph = Graph::default();
        let points = vec![
            ([0.0, 0.0], "Idle".into()),
            ([0.0, 3.0], "Walk".into()),
            ([-3.0, 0.0], "Left".into()),
            ([3.0, 0.0], "Right".into()),
        ];
        graph.params.push("x".into());
        graph.params.push("z".into());
        graph.states.push(AnimState::new(
            "move",
            Motion::Blend2 {
                params: [2, 3],
                points,
            },
            true,
        ));
        let graph = AnimGraph::new(graph);
        const ENTITIES: u32 = 400;
        let animators: Vec<StageAnimator> = (0..ENTITIES)
            .map(|k| {
                let mut a = StageAnimator::new(EntityId::new(k, 0), graph.clone());
                a.params[2] = 1.0;
                a.params[3] = 1.5;
                a.aims
                    .push(StageAim::new("n59", vec3(1.0, 5.0, 1.0), AimKind::Look));
                a.aims
                    .push(StageAim::new("n30", vec3(1.0, 2.0, 0.0), AimKind::Reach));
                a
            })
            .collect();
        let mut server = AnimServer::default();
        let frame = |server: &mut AnimServer| {
            server.begin();
            for a in &animators {
                server.pose(a, &rig, &Mat4::IDENTITY, 1.0 / 60.0, None);
            }
            server.end();
        };
        frame(&mut server);
        let t = std::time::Instant::now();
        for _ in 0..60 {
            frame(&mut server);
        }
        let us = t.elapsed().as_secs_f64() * 1e6 / 60.0 / f64::from(ENTITIES);
        eprintln!("pose: {us:.2} µs an entity a frame ({NODES} nodes, 4 clips, 2 aims)");
    }
}
