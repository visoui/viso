//! Clips the Simulation plays: a character walked by its clip's root, a
//! body put where its root goes, a clip that comes round and one that
//! stops at its end, the place of a node in the pose played, and all of it
//! carried by a snapshot and the same on a restored run.

use std::rc::Rc;
use std::sync::Arc;

use viso_behavior::native::ModelRef;
use viso_behavior::{Budget, Value, Vm};
use viso_dsl::assets::{AssetCatalog, AssetFormat};
use viso_dsl::frontend::{Origin, compile_file_for};
use viso_dsl::hir::TargetProfile;
use viso_game::{EntityId, GameSnapshot, Scheduler};
use viso_math::{Quat, vec3};
use viso_rig::{Channel, ChannelPath, Interpolation, ModelAnimation, ModelNode, ModelRig, Trs};

const SCENE: &str = r#"
import viso::game::{Startup, GameStart, FixedUpdate, FixedFrame, Bundle, EntityId};
import viso::math::Vec3F32;

system Setup implements Startup + FixedUpdate {
    state ids: List<EntityId> = [];
    state hand = Vec3F32::new(0.0f32, 0.0f32, 0.0f32);

    action startup(cx: GameStart) {
        cx.spawn(Bundle::block(Vec3F32::new(80.0f32, 1.0f32, 80.0f32)).at(Vec3F32::new(0.0f32, -0.5f32, 0.0f32)));
        ids.push(cx.spawn(Bundle::player().asset(asset("models/hero.glb")).at(Vec3F32::new(0.0f32, 0.9f32, 0.0f32))));
        ids.push(cx.spawn(Bundle::sensor(Vec3F32::new(0.5f32, 0.5f32, 0.5f32)).asset(asset("models/hero.glb")).at(Vec3F32::new(10.0f32, 0.5f32, 0.0f32))));
    }

    action fixed_update(frame: FixedFrame) {
        if frame.tick() == 1 {
            frame.world.play(ids[0], "Walk", 1.0f32, true, true);
            frame.world.play(ids[1], "Walk", 1.0f32, false, true);
        }
        hand = frame.world.node_at(ids[0], "Hand");
    }
}
"#;

/// A root and a hand beside it; `Walk` carries the root two metres ahead
/// in a second, along the model's `-z`, the way it faces.
fn rig() -> Arc<ModelRig> {
    let node = |name: &str, parent: Option<u32>, at: [f32; 3]| ModelNode {
        name: name.into(),
        parent,
        children: Vec::new(),
        rest: Trs {
            translation: vec3(at[0], at[1], at[2]),
            rotation: Quat::IDENTITY,
            ..Trs::default()
        },
        mesh: None,
        skin: None,
    };
    let mut nodes = vec![
        node("root", None, [0.0; 3]),
        node("Hand", Some(0), [0.5, 1.0, 0.0]),
    ];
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
                values: vec![0.0, 0.0, 0.0, 0.0, 0.0, -2.0],
            }],
            duration: 1.0,
        }],
        ..ModelRig::default()
    })
}

fn game() -> Scheduler {
    let origin = Origin {
        package: "app".to_owned(),
        module: vec!["main".to_owned()],
        language: None,
        ..Default::default()
    };
    let catalog = AssetCatalog::of(
        "/nonexistent/assets".into(),
        [("models/hero.glb".to_owned(), AssetFormat::Gltf)],
    );
    let profile = TargetProfile {
        assets: Some(Rc::new(catalog)),
        ..TargetProfile::default()
    };
    let compiled = compile_file_for(SCENE, &origin, viso_game::natives(), profile);
    let errors: Vec<_> = compiled.errors().collect();
    assert!(errors.is_empty(), "{errors:#?}");
    let module = compiled.behavior.bytecode().expect("bytecode");
    let module = Rc::new(module.with_tick_rate(60).expect("a tick rate"));
    let mut vm = Vm::new(module, Budget::default());
    vm.link(&viso_game::natives(), &[]).expect("link");
    let game = Scheduler::new(vm).expect("a game");
    let hero = viso_dsl::assets::ResourceId::of("models/hero.glb").0;
    game.world().register_rig(ModelRef(hero), rig());
    game
}

fn ids(game: &Scheduler) -> Vec<EntityId> {
    let module = game.vm().module();
    let component = module.component("Setup").expect("system");
    let slot = module.layout(component).state("ids").expect("state");
    let Value::List(ids) = &game.instance(0).states()[slot] else {
        panic!("a list")
    };
    ids.iter()
        .map(|v| <EntityId as viso_behavior::native::NativeValue>::from_value(v).expect("an id"))
        .collect()
}

fn at(game: &Scheduler, id: EntityId) -> [f32; 3] {
    game.world().position(id).expect("alive").to_array()
}

#[test]
fn a_clips_root_walks_a_character_and_puts_a_body_where_it_goes() {
    let mut game = game();
    game.step(61);
    let [walker, body] = ids(&game)[..] else {
        panic!("two")
    };
    // A second of the clip: two metres ahead, the model facing the
    // entity's way as drawn.
    let w = at(&game, walker);
    assert!((w[2] + 2.0).abs() < 0.1, "{w:?}");
    assert!(w[0].abs() < 1e-3, "{w:?}");
    let b = at(&game, body);
    assert!((b[2] + 2.0).abs() < 1e-3, "{b:?}");
    // The looped clip goes on; the other stops at its end.
    game.step(60);
    let w = at(&game, walker);
    assert!((w[2] + 4.0).abs() < 0.2, "{w:?}");
    assert!((at(&game, body)[2] + 2.0).abs() < 1e-3);
    let play = game.world().played(body).expect("still played");
    assert_eq!(play.time, 1.0);
    let play = game.world().played(walker).expect("played");
    assert!(play.time < 1.0);
}

#[test]
fn a_node_stands_where_the_pose_played_puts_it() {
    let mut game = game();
    game.step(31);
    let walker = ids(&game)[0];
    let w = at(&game, walker);
    // The hand, half a metre aside and a metre over the model's origin at
    // the bottom of the collider; the root's walk is the entity's, not the
    // model's.
    let hand = game
        .world()
        .node_at(walker, "Hand")
        .expect("a hand")
        .to_array();
    assert!((hand[0] - (w[0] + 0.5)).abs() < 1e-4, "{hand:?} by {w:?}");
    assert!(
        (hand[1] - (w[1] - 0.9 + 1.0)).abs() < 1e-4,
        "{hand:?} by {w:?}"
    );
    assert!((hand[2] - w[2]).abs() < 1e-4, "{hand:?} by {w:?}");
}

#[test]
fn what_is_played_goes_with_a_snapshot_and_runs_on_the_same() {
    let mut game = game();
    game.step(30);
    let bytes = game.snapshot().encode();
    game.step(40);
    let mut again = self::game();
    again.step(1);
    let snapshot = GameSnapshot::decode(&bytes).expect("a snapshot");
    again.restore(&snapshot);
    again.step(40);
    assert_eq!(again.world().store().hash(), game.world().store().hash());
    for (a, b) in ids(&game).into_iter().zip(ids(&again)) {
        assert_eq!(at(&game, a), at(&again, b));
        assert_eq!(game.world().played(a), again.world().played(b));
    }
}
