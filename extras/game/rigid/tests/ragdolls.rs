//! Ragdolls on the rigid server: a rigged character handed to its bodies
//! falls from its pose and lies on the ground, its bodies jointed where its
//! bones meet and the entity following them; it replays bit for bit; and
//! stood up again it is a character on its feet where it lay, its bodies
//! gone.

use std::rc::Rc;
use std::sync::Arc;

use viso_behavior::native::ModelRef;
use viso_behavior::{Budget, Value, Vm};
use viso_dsl::assets::{AssetCatalog, AssetFormat, ResourceId};
use viso_dsl::frontend::{Origin, compile_file_for};
use viso_dsl::hir::TargetProfile;
use viso_game::{Body, BodyKind, Bone, EntityId, NOBODY, Ragdoll, Scheduler, Transform};
use viso_game_rigid::Rigid;
use viso_math::{Mat4, Vec3, vec3};
use viso_rig::{ModelNode, ModelRig, ModelSkin, Trs};

const SCENE: &str = r#"
import viso::game::{Startup, GameStart, FixedUpdate, FixedFrame, Bundle, EntityId};
import viso::math::Vec3F32;

system Setup implements Startup + FixedUpdate {
    state ids: List<EntityId> = [];
    state bones: List<EntityId> = [];

    action startup(cx: GameStart) {
        cx.spawn(Bundle::block(Vec3F32::new(40.0f32, 1.0f32, 40.0f32)).at(Vec3F32::new(0.0f32, -0.5f32, 0.0f32)));
        ids.push(cx.spawn(Bundle::player().asset(asset("models/hero.glb")).at(Vec3F32::new(0.0f32, 0.9f32, 0.0f32))));
    }

    action fixed_update(frame: FixedFrame) {
        if frame.tick() == 2 {
            bones = frame.kit.ragdoll(ids[0], Vec3F32::new(1.5f32, 0.0f32, 0.0f32));
        }
        if frame.tick() == STAND {
            frame.kit.unragdoll(ids[0], 0.3);
        }
    }
}
"#;

/// The bones of a figure 1.8 m tall standing with its arms out, by name,
/// parent and place from it.
const BONES: &[(&str, Option<usize>, [f32; 3])] = &[
    ("Armature", None, [0.0, 0.0, 0.0]),
    ("hips", Some(0), [0.0, 1.0, 0.0]),
    ("spine", Some(1), [0.0, 0.12, 0.0]),
    ("chest", Some(2), [0.0, 0.25, 0.0]),
    ("neck", Some(3), [0.0, 0.2, 0.0]),
    ("head", Some(4), [0.0, 0.08, 0.0]),
    ("head_end", Some(5), [0.0, 0.2, 0.0]),
    ("l_shoulder", Some(3), [0.15, 0.15, 0.0]),
    ("l_arm", Some(7), [0.12, 0.0, 0.0]),
    ("l_forearm", Some(8), [0.28, 0.0, 0.0]),
    ("l_hand", Some(9), [0.25, 0.0, 0.0]),
    ("l_finger", Some(10), [0.08, 0.0, 0.0]),
    ("r_shoulder", Some(3), [-0.15, 0.15, 0.0]),
    ("r_arm", Some(12), [-0.12, 0.0, 0.0]),
    ("r_forearm", Some(13), [-0.28, 0.0, 0.0]),
    ("r_hand", Some(14), [-0.25, 0.0, 0.0]),
    ("r_finger", Some(15), [-0.08, 0.0, 0.0]),
    ("l_thigh", Some(1), [0.1, -0.05, 0.0]),
    ("l_shin", Some(17), [0.0, -0.45, 0.0]),
    ("l_foot", Some(18), [0.0, -0.42, 0.0]),
    ("l_toe", Some(19), [0.0, -0.05, 0.12]),
    ("r_thigh", Some(1), [-0.1, -0.05, 0.0]),
    ("r_shin", Some(21), [0.0, -0.45, 0.0]),
    ("r_foot", Some(22), [0.0, -0.42, 0.0]),
    ("r_toe", Some(23), [0.0, -0.05, 0.12]),
];

fn rig() -> Arc<ModelRig> {
    let mut nodes: Vec<ModelNode> = BONES
        .iter()
        .map(|&(name, parent, at)| ModelNode {
            name: name.into(),
            parent: parent.map(|p| p as u32),
            children: Vec::new(),
            rest: Trs {
                translation: vec3(at[0], at[1], at[2]),
                ..Trs::default()
            },
            mesh: None,
            skin: None,
        })
        .collect();
    for (k, &(_, parent, _)) in BONES.iter().enumerate() {
        if let Some(p) = parent {
            nodes[p].children.push(k as u32);
        }
    }
    let joints: Vec<u32> = (1..BONES.len() as u32).collect();
    let skin = ModelSkin {
        name: "skin".into(),
        inverse_bind: vec![Mat4::IDENTITY; joints.len()],
        reach: vec![([0.0; 3], 0.1); joints.len()],
        joints,
    };
    Arc::new(ModelRig {
        nodes,
        roots: vec![0],
        order: (0..BONES.len() as u32).collect(),
        skins: vec![skin],
        ..ModelRig::default()
    })
}

fn game(stand: u64) -> Scheduler {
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
    let source = SCENE.replace("STAND", &stand.to_string());
    let compiled = compile_file_for(&source, &origin, viso_game::natives(), profile);
    let errors: Vec<_> = compiled.errors().collect();
    assert!(errors.is_empty(), "{errors:#?}");
    let module = compiled.behavior.bytecode().expect("bytecode");
    let module = Rc::new(module.with_tick_rate(60).expect("a tick rate"));
    let mut vm = Vm::new(module, Budget::default());
    vm.link(&viso_game::natives(), &[]).expect("link");
    let game = Scheduler::with_physics(vm, 3, Box::new(Rigid::new())).expect("a game");
    let hero = ResourceId::of("models/hero.glb").0;
    game.world().register_rig(ModelRef(hero), rig());
    game
}

fn list(game: &Scheduler, name: &str) -> Vec<EntityId> {
    let module = game.vm().module();
    let component = module.component("Setup").expect("system");
    let slot = module.layout(component).state(name).expect("state");
    let Value::List(ids) = &game.instance(0).states()[slot] else {
        panic!("a list")
    };
    ids.iter()
        .map(|v| <EntityId as viso_behavior::native::NativeValue>::from_value(v).expect("an id"))
        .collect()
}

/// Where each body of the ragdoll puts its node, by node.
fn nodes(game: &Scheduler) -> Vec<(u32, Vec3)> {
    let world = game.world();
    let store = world.store();
    list(game, "bones")
        .iter()
        .map(|&b| {
            let bone = *store.get::<Bone>(b).expect("a bone");
            let t = *store.get::<Transform>(b).expect("placed");
            (bone.node, t.at + t.rot.rotate(bone.at))
        })
        .collect()
}

#[test]
fn a_ragdoll_falls_from_its_pose_and_lies_jointed_on_the_ground() {
    let mut game = game(100_000);
    game.step(3);
    assert!(game.faults().is_empty(), "{:#?}", game.faults());
    let hero = list(&game, "ids")[0];
    let bones = list(&game, "bones");
    // Hips, spine, chest, head, two arms, forearms, thighs and shins: the
    // neck, shoulders, hands and feet too short for their own.
    assert_eq!(bones.len(), 12);
    let named = |n: u32| BONES[n as usize].0;
    let mut which: Vec<&str> = nodes(&game).iter().map(|&(n, _)| named(n)).collect();
    which.sort_unstable();
    assert_eq!(
        which,
        [
            "chest",
            "head",
            "hips",
            "l_arm",
            "l_forearm",
            "l_shin",
            "l_thigh",
            "r_arm",
            "r_forearm",
            "r_shin",
            "r_thigh",
            "spine"
        ]
    );
    // Each node where the pose had it as the bodies are made.
    let mut rest = rig().rest_pose();
    rest.solve(&rig());
    for (n, at) in nodes(&game) {
        let want = rest.world[n as usize].transform_point(Vec3::ZERO);
        assert!((at - want).length() < 0.05, "{}: {at:?} {want:?}", named(n));
    }
    {
        let store = game.world().store();
        assert_eq!(
            store.get::<Body>(hero).unwrap().kind,
            BodyKind::Sensor as u16
        );
        assert_eq!(store.get::<Ragdoll>(hero).unwrap().root, bones[0]);
    }
    game.step(240);
    let at = nodes(&game);
    for &(n, p) in &at {
        assert!(p.y < 0.6 && p.y > -0.05, "{} lying: {p:?}", named(n));
    }
    // Pushed along +x as it fell.
    let hips = at.iter().find(|(n, _)| named(*n) == "hips").unwrap().1;
    assert!(hips.x > 0.2, "{hips:?}");
    // The joints hold: each body's node as far from the one above as the
    // bones between them reach.
    let place = |name: &str| at.iter().find(|(n, _)| named(*n) == name).unwrap().1;
    for (child, parent, reach) in [
        ("l_forearm", "l_arm", 0.28),
        ("r_shin", "r_thigh", 0.45),
        ("head", "chest", 0.28),
        ("chest", "spine", 0.25),
        ("spine", "hips", 0.12),
    ] {
        let d = (place(child) - place(parent)).length();
        assert!((d - reach).abs() < 0.05, "{child} from {parent}: {d}");
    }
    // The entity follows its root.
    let hero_at = game.world().position(hero).unwrap();
    assert!((hero_at - hips).length() < 0.6, "{hero_at:?} {hips:?}");
}

#[test]
fn a_ragdoll_replays_bit_for_bit() {
    let run = || {
        let mut game = game(100_000);
        game.step(200);
        nodes(&game)
            .into_iter()
            .map(|(n, p)| (n, p.to_array().map(f32::to_bits)))
            .collect::<Vec<_>>()
    };
    assert_eq!(run(), run());
}

#[test]
fn a_ragdoll_stood_up_is_a_character_on_its_feet_where_it_lay() {
    let mut game = game(200);
    game.step(199);
    let hero = list(&game, "ids")[0];
    let root = game.world().store().get::<Ragdoll>(hero).unwrap().root;
    let lay = game.world().position(root).unwrap();
    game.step(60);
    let world = game.world();
    let store = world.store();
    let r = store.get::<Ragdoll>(hero).unwrap();
    assert_eq!((r.root, r.ease), (NOBODY, 0.3));
    assert_eq!(
        store.get::<Body>(hero).unwrap().kind,
        BodyKind::Character as u16
    );
    assert!(
        list(&game, "bones").iter().all(|&b| !store.contains(b)),
        "its bodies gone"
    );
    drop(store);
    let at = world.position(hero).unwrap();
    assert!((at.y - 0.9).abs() < 0.05, "on its feet: {at:?}");
    assert!(
        (at.x - lay.x).abs() < 0.3 && (at.z - lay.z).abs() < 0.3,
        "{at:?} {lay:?}"
    );
}

#[test]
#[ignore]
fn how_long_a_tick_of_ragdolls_takes() {
    let mut game = game(100_000);
    game.step(30);
    let t = std::time::Instant::now();
    game.step(600);
    eprintln!("{:?} a tick, a ragdoll of 12 bodies", t.elapsed() / 600);
}
