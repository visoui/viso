//! Ragdolls drawn: an entity whose ragdoll's bodies hold it is posed by
//! them, each body's node where the body carries it (the [`Bone`] says
//! where in it), the nodes under it following its animation's pose. Its
//! model blends from its animation to its bodies over the ragdoll's ease
//! when made and back when stood up, the bodies' last places held while it
//! blends out.

use viso_game::{Bone, EntityId, GameWorld, NOBODY, Ragdoll, Transform};
use viso_ui::scene3d::Mat4;
use viso_ui::scene3d::model::{ModelRig, Pose, Trs};

/// An entity its bodies pose, as the frame holds it.
#[derive(Debug)]
struct Posed {
    owner: EntityId,
    /// How far its model is its bodies' now, 0 its animation's.
    shown: f32,
    /// Where it heads, and how long it takes to get there from the other.
    toward: f32,
    ease: f32,
    /// Each body's node, where it is in the world, as last seen.
    nodes: Vec<(usize, Mat4)>,
    /// Scratch: the nodes in the model's space, and the pose made of them.
    local: Vec<(usize, Mat4)>,
    pose: Pose,
}

/// The ragdolls the frame poses, by entity.
#[derive(Debug, Default)]
pub(crate) struct Ragdolls {
    posed: Vec<Posed>,
    /// Scratch: each bone this frame, by owner.
    bones: Vec<(EntityId, usize, Mat4)>,
}

/// Smooth in and out between 0 and 1.
fn smooth(t: f32) -> f32 {
    t * t * (3.0 - 2.0 * t)
}

impl Ragdolls {
    /// Reads the ragdolls of `world`, their bodies drawn `alpha` of the way
    /// through the tick, and eases each `dt` seconds on.
    pub(crate) fn begin(&mut self, world: &GameWorld, alpha: f32, dt: f32) {
        self.bones.clear();
        let mut states: Vec<(EntityId, Ragdoll)> = Vec::new();
        {
            let store = world.store();
            if let Some(c) = store.component::<Bone>() {
                for t in store.matching(&[c], &[]) {
                    let table = store.table(t);
                    for p in 0..table.pages() {
                        let Some(rows) = table.column::<Bone>(p) else {
                            continue;
                        };
                        let ids = table.entities(p).iter().copied();
                        for (id, bone) in ids.zip(rows) {
                            if bone.node == u32::MAX {
                                continue;
                            }
                            let Some(t) = store.get::<Transform>(id) else {
                                continue;
                            };
                            let Some(at) = world.interpolated(id, alpha) else {
                                continue;
                            };
                            let body = Trs {
                                translation: at,
                                rotation: t.rot,
                                scale: viso_ui::scene3d::Vec3::new(1.0, 1.0, 1.0),
                            };
                            let offset = Trs {
                                translation: bone.at,
                                rotation: bone.rot,
                                scale: bone.scale,
                            };
                            let m = body.matrix().mul(&offset.matrix());
                            self.bones.push((bone.owner, bone.node as usize, m));
                        }
                    }
                }
            }
            if let Some(c) = store.component::<Ragdoll>() {
                for t in store.matching(&[c], &[]) {
                    let table = store.table(t);
                    for p in 0..table.pages() {
                        let Some(rows) = table.column::<Ragdoll>(p) else {
                            continue;
                        };
                        let ids = table.entities(p).iter().copied();
                        states.extend(ids.zip(rows.iter().copied()));
                    }
                }
            }
        }
        self.bones.sort_unstable_by_key(|b| (b.0, b.1));
        states.sort_unstable_by_key(|s| s.0);
        // Each ragdoll's state, and those it no longer has gone.
        self.posed
            .retain(|p| states.binary_search_by_key(&p.owner, |s| s.0).is_ok());
        for (owner, r) in &states {
            let held = self.bones.partition_point(|b| b.0 < *owner);
            let to = self.bones[held..].partition_point(|b| b.0 == *owner) + held;
            let at = match self.posed.binary_search_by_key(owner, |p| p.owner) {
                Ok(at) => at,
                // One never seen held by its bodies has nothing to blend.
                Err(_) if r.root == NOBODY || held == to => continue,
                Err(at) => {
                    self.posed.insert(
                        at,
                        Posed {
                            owner: *owner,
                            shown: 0.0,
                            toward: 1.0,
                            ease: r.ease,
                            nodes: Vec::new(),
                            local: Vec::new(),
                            pose: Pose::default(),
                        },
                    );
                    at
                }
            };
            let p = &mut self.posed[at];
            p.toward = if r.root == NOBODY { 0.0 } else { 1.0 };
            p.ease = r.ease;
            if held < to {
                p.nodes.clear();
                p.nodes
                    .extend(self.bones[held..to].iter().map(|&(_, n, m)| (n, m)));
            }
            let step = if p.ease > 0.0 { dt / p.ease } else { 1.0 };
            p.shown = if p.toward > p.shown {
                (p.shown + step).min(p.toward)
            } else {
                (p.shown - step).max(p.toward)
            };
        }
        // Blended all the way back: posed by its animation alone.
        self.posed.retain(|p| p.shown > 0.0 || p.toward > 0.0);
    }

    /// Whether a ragdoll still blends: the frame draws again.
    pub(crate) fn blending(&self) -> bool {
        self.posed.iter().any(|p| p.shown != p.toward)
    }

    /// Whether `owner`'s bodies pose it, or blend into or out of doing so.
    pub(crate) fn holds(&self, owner: EntityId) -> bool {
        self.posed.binary_search_by_key(&owner, |p| p.owner).is_ok()
    }

    /// `owner`'s model of `rig` posed by its bodies, blended over `pose` as
    /// far as it is, placed by `place`; `pose` for one not a ragdoll.
    pub(crate) fn pose<'a>(
        &'a mut self,
        owner: EntityId,
        rig: &ModelRig,
        pose: &'a Pose,
        place: &Mat4,
    ) -> &'a Pose {
        let Ok(at) = self.posed.binary_search_by_key(&owner, |p| p.owner) else {
            return pose;
        };
        let p = &mut self.posed[at];
        if p.shown <= 0.0 || p.nodes.is_empty() || pose.locals.len() != rig.nodes.len() {
            return pose;
        }
        let into = place.invert();
        p.local.clear();
        p.local.extend(
            p.nodes
                .iter()
                .filter(|(n, _)| *n < rig.nodes.len())
                .map(|&(n, m)| (n, into.mul(&m))),
        );
        p.pose.locals.clone_from(&pose.locals);
        p.pose.weights.clone_from(&pose.weights);
        p.pose.solve_toward(rig, &p.local, smooth(p.shown));
        &p.pose
    }
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;
    use std::sync::Arc;

    use viso_behavior::native::ModelRef;
    use viso_dsl::assets::{AssetCatalog, AssetFormat, ResourceId};
    use viso_ui::scene3d::Vec3;
    use viso_ui::scene3d::model::{ModelNode, ModelSkin};

    use super::*;

    /// Hips, a spine and its end above, a thigh, shin and toe below.
    fn rig() -> Arc<ModelRig> {
        let bones: [(&str, Option<usize>, [f32; 3]); 7] = [
            ("root", None, [0.0, 0.0, 0.0]),
            ("hips", Some(0), [0.0, 1.0, 0.0]),
            ("spine", Some(1), [0.0, 0.4, 0.0]),
            ("spine_end", Some(2), [0.0, 0.5, 0.0]),
            ("thigh", Some(1), [0.1, -0.05, 0.0]),
            ("shin", Some(4), [0.0, -0.45, 0.0]),
            ("toe", Some(5), [0.0, -0.45, 0.1]),
        ];
        let mut nodes: Vec<ModelNode> = bones
            .iter()
            .map(|&(name, parent, at)| ModelNode {
                name: name.into(),
                parent: parent.map(|p| p as u32),
                children: Vec::new(),
                rest: Trs {
                    translation: Vec3::new(at[0], at[1], at[2]),
                    ..Trs::default()
                },
                mesh: None,
                skin: None,
            })
            .collect();
        for (k, &(_, parent, _)) in bones.iter().enumerate() {
            if let Some(p) = parent {
                nodes[p].children.push(k as u32);
            }
        }
        let joints: Vec<u32> = (1..7).collect();
        Arc::new(ModelRig {
            nodes,
            roots: vec![0],
            order: (0..7).collect(),
            skins: vec![ModelSkin {
                name: "skin".into(),
                inverse_bind: vec![Mat4::IDENTITY; 6],
                reach: vec![([0.0; 3], 0.1); 6],
                joints,
            }],
            ..ModelRig::default()
        })
    }

    const SOURCE: &str = r#"
import viso::game::{Startup, GameStart, Bundle, FixedUpdate, FixedFrame, EntityId};
import viso::math::Vec3F32;
system Setup implements Startup + FixedUpdate {
    state ids: List<EntityId> = [];
    action startup(cx: GameStart) {
        ids.push(cx.spawn(Bundle::player().asset(asset("models/hero.glb")).at(Vec3F32::new(0.0f32, 0.9f32, 0.0f32))));
    }
    action fixed_update(frame: FixedFrame) {
        if frame.tick() == 2 {
            frame.kit.ragdoll(ids[0], Vec3F32::new(0.0f32, 0.0f32, 0.0f32));
        }
        if frame.tick() == 4 {
            frame.kit.unragdoll(ids[0], 0.5);
        }
    }
}
"#;

    #[test]
    fn a_ragdoll_poses_its_model_by_its_bodies_blending_in_and_back_out() {
        let origin = viso_dsl::frontend::Origin {
            package: "app".to_owned(),
            module: vec!["main".to_owned()],
            language: None,
            ..Default::default()
        };
        let catalog = AssetCatalog::of(
            "/nonexistent/assets".into(),
            [("models/hero.glb".to_owned(), AssetFormat::Gltf)],
        );
        let profile = viso_dsl::hir::TargetProfile {
            assets: Some(Rc::new(catalog)),
            ..Default::default()
        };
        let compiled =
            viso_dsl::frontend::compile_file_for(SOURCE, &origin, viso_game::natives(), profile);
        let errors: Vec<_> = compiled.errors().collect();
        assert!(errors.is_empty(), "{errors:#?}");
        let module = compiled.behavior.bytecode().expect("bytecode");
        let mut vm = viso_behavior::Vm::new(Rc::new(module), viso_behavior::Budget::default());
        vm.link(&viso_game::natives(), &[]).expect("link");
        let mut game = viso_game::Scheduler::new(vm).expect("a game");
        let rig = rig();
        let hero_asset = ModelRef(ResourceId::of("models/hero.glb").0);
        game.world().register_rig(hero_asset, rig.clone());
        game.step(3);
        assert!(game.faults().is_empty(), "{:#?}", game.faults());
        let hero = {
            let store = game.world().store();
            let c = store.component::<Ragdoll>().unwrap();
            let t = store.matching(&[c], &[]).next().expect("a ragdoll");
            store.table(t).entities(0)[0]
        };
        let mut rest = rig.rest_pose();
        rest.solve(&rig);
        let mut ragdolls = Ragdolls::default();
        ragdolls.begin(game.world(), 1.0, 0.0);
        assert!(ragdolls.blending(), "just made: blending in");
        // Not yet blended: the animation's pose.
        let at = |p: &Pose, n: usize| p.world[n].transform_point(Vec3::ZERO);
        assert_eq!(
            ragdolls.pose(hero, &rig, &rest, &Mat4::IDENTITY).world,
            rest.world
        );
        // Blended in: each node where its body carries it, here about where
        // the pose had it as the bodies were made (they fell a tick since);
        // the shin's toe following.
        ragdolls.begin(game.world(), 1.0, 1.0);
        assert!(!ragdolls.blending());
        // Moved a metre along x: the model placed back so, its bodies stay.
        let place = Mat4::from_translation(Vec3::new(1.0, 0.0, 0.0));
        let posed = ragdolls.pose(hero, &rig, &rest, &place).clone();
        for n in 1..7 {
            let want = at(&rest, n) - Vec3::new(1.0, 0.0, 0.0);
            assert!(
                (at(&posed, n) - want).length() < 0.03,
                "{n}: {:?} {want:?}",
                at(&posed, n)
            );
        }
        // Stood up: back to its animation over half a second.
        game.step(2);
        ragdolls.begin(game.world(), 1.0, 0.25);
        assert!(ragdolls.blending());
        let half = ragdolls.pose(hero, &rig, &rest, &place).clone();
        let d = (at(&half, 1) - at(&rest, 1)).length();
        assert!(d > 0.1 && d < 0.9, "half way: {d}");
        ragdolls.begin(game.world(), 1.0, 0.25);
        assert!(!ragdolls.blending());
        assert_eq!(ragdolls.pose(hero, &rig, &rest, &place).world, rest.world);
    }
}
