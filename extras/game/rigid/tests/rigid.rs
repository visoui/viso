//! The rigid server under a `.vs` game: bodies stack and fall asleep, an
//! impulse sends a crate off, a character walks on the floor and a static
//! cell, the contacts come by the contract's rule, the queries see the
//! rigid world, and a run repeats bit for bit.

use std::rc::Rc;
use std::sync::Arc;

use viso_behavior::{Budget, Value, Vm};
use viso_dsl::frontend::{Origin, compile_file_in};
use viso_game::{
    Character, EntityId, Physics, QueryShape, Scheduler, StaticBox, StaticCell, Transform,
};
use viso_game_rigid::{Rigid, RigidPhysics};

const SCENE: &str = r#"
import viso::game::{Startup, GameStart, Bundle, FixedUpdate, FixedFrame, CollisionListener, CollisionEvent, EntityId};
import viso::game::physics::Shape;
import viso::input::InputAxis;
import viso::math::Vec3F32;

system Setup implements Startup + FixedUpdate + CollisionListener {
    state touched = 0;
    state ids: List<EntityId> = [];

    action startup(cx: GameStart) {
        cx.spawn(Bundle::block(Vec3F32::new(40.0f32, 1.0f32, 40.0f32)).at(Vec3F32::new(0.0f32, -0.5f32, 0.0f32)));
        let unit = Vec3F32::new(1.0f32, 1.0f32, 1.0f32);
        for i in 0..3 {
            ids.push(cx.spawn(Bundle::rigid(Shape::cuboid(unit)).at(Vec3F32::new(-6.0f32, 0.5f32 + i as F32, 0.0f32))));
        }
        ids.push(cx.spawn(Bundle::rigid(Shape::cuboid(unit)).at(Vec3F32::new(6.0f32, 0.5f32, 0.0f32))));
        ids.push(cx.spawn(Bundle::player().at(Vec3F32::new(0.0f32, 2.0f32, -6.0f32))));
        ids.push(cx.spawn(Bundle::sensor(Vec3F32::new(2.0f32, 2.0f32, 2.0f32)).at(Vec3F32::new(3.0f32, 1.0f32, -6.0f32))));
    }

    action fixed_update(frame: FixedFrame) {
        if frame.tick() == 30 {
            frame.physics.impulse(ids[3], Vec3F32::new(0.0f32, 0.0f32, 4.0f32));
        }
        // The hero walks +x for a second once it stands, through the sensor.
        if frame.tick() >= 60 && frame.tick() < 120 {
            frame.physics.walk(ids[4], 5.0f32, 0.0f32);
        }
    }

    action collision(event: CollisionEvent) {
        touched += 1;
    }
}
"#;

fn game() -> Scheduler {
    game_in(None)
}

/// The game, its world in cells of `cell` metres when given.
fn game_in(cell: Option<f32>) -> Scheduler {
    let origin = Origin {
        package: "app".to_owned(),
        module: vec!["main".to_owned()],
        language: None,
        ..Default::default()
    };
    let compiled = compile_file_in(SCENE, &origin, viso_game::natives());
    let errors: Vec<_> = compiled.errors().collect();
    assert!(errors.is_empty(), "{errors:#?}");
    let module = compiled.behavior.bytecode().expect("bytecode");
    let module = module.with_tick_rate(60).expect("a tick rate");
    let module = Rc::new(module.with_cell_size(cell.and_then(viso_behavior::CellSize::new)));
    let mut vm = Vm::new(module, Budget::default());
    vm.link(&viso_game::natives(), &[]).expect("link");
    Scheduler::with_physics(vm, 7, Box::new(Rigid::new())).expect("a game")
}

fn state(game: &Scheduler, name: &str) -> Value {
    let module = game.vm().module();
    let component = module.component("Setup").expect("system");
    let slot = module.layout(component).state(name).expect("state");
    game.instance(0).states()[slot].clone()
}

fn spawned(game: &Scheduler) -> Vec<EntityId> {
    let Value::List(ids) = state(game, "ids") else {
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
fn bodies_stack_slide_and_a_character_walks() {
    let mut game = game();
    assert_eq!(game.world().physics().0, "rigid");
    game.step(1);
    let ids = spawned(&game);
    game.step(59);
    // The stack stands, each crate on the one below.
    for (i, &id) in ids[..3].iter().enumerate() {
        let y = at(&game, id)[1];
        assert!((y - (0.5 + i as f32)).abs() < 0.05, "crate {i} at {y}");
    }
    // The pushed crate went off along z and slows on the floor.
    let pushed = at(&game, ids[3]);
    assert!(pushed[2] > 0.5, "{pushed:?}");
    // The hero landed: its capsule's foot on the floor.
    let hero = ids[4];
    let y = at(&game, hero)[1];
    assert!((y - 0.9).abs() < 0.05, "{y}");
    let store = game.world().store();
    assert!(store.get::<Character>(hero).expect("a character").on_floor);
    drop(store);
    game.step(60);
    let x = at(&game, hero)[0];
    assert!((4.5..5.5).contains(&x), "walked 5 m: {x}");
    // Through the sensor: one contact.
    assert_eq!(state(&game, "touched").as_int(), Some(1));
}

#[test]
fn resting_bodies_fall_asleep_and_cost_no_write() {
    let mut game = game();
    game.step(400);
    let ids = spawned(&game);
    let stamp = |game: &Scheduler| {
        let store = game.world().store();
        ids[..4]
            .iter()
            .map(|&id| {
                store
                    .get::<Transform>(id)
                    .expect("a transform")
                    .at
                    .to_array()
            })
            .collect::<Vec<_>>()
    };
    let before = stamp(&game);
    game.step(30);
    assert_eq!(stamp(&game), before, "asleep, nothing moves");
}

#[test]
fn a_run_repeats_bit_for_bit() {
    let mut a = game();
    let mut b = game();
    for _ in 0..4 {
        a.step(40);
        b.step(40);
        assert_eq!(a.snapshot().hash(), b.snapshot().hash());
    }
}

#[test]
fn queries_see_the_rigid_world() {
    let mut game = game();
    game.step(60);
    let ids = spawned(&game);
    let world = game.world();
    let ray = |from: [f32; 3], dir: [f32; 3]| {
        let shape = QueryShape::Ray {
            from,
            dir,
            max: 20.0,
        };
        world.physics_query(shape).expect("a query").pop()
    };
    // Down onto the top crate of the stack.
    let hit = ray([-6.0, 10.0, 0.0], [0.0, -1.0, 0.0]).expect("the stack");
    assert_eq!(hit.entity, Some(ids[2]));
    assert!((hit.distance - 7.0).abs() < 0.05, "{hit:?}");
    assert!(hit.normal[1] > 0.99);
    // Down beside everything: the floor.
    let floor = ray([10.0, 10.0, 10.0], [0.0, -1.0, 0.0]).expect("the floor");
    assert!((floor.distance - 10.0).abs() < 1e-3, "{floor:?}");
    // The sensor is not met.
    assert_eq!(
        ray([3.0, 5.0, -6.0], [0.0, -1.0, 0.0]).map(|h| h.distance > 4.9),
        Some(true)
    );
    let shape = QueryShape::Overlap {
        center: [-6.0, 1.5, 0.0],
        half: [0.6, 1.4, 0.6],
    };
    let hits = world.physics_query(shape).expect("a query");
    let met: Vec<_> = hits.iter().filter_map(|h| h.entity).collect();
    assert_eq!(met, ids[..3]);
}

#[test]
fn a_character_stands_on_a_static_cell() {
    let mut game = game();
    let cell = Arc::new(StaticCell {
        boxes: vec![StaticBox {
            one_way: false,
            decor: false,
            at: [0.0, 0.25, -6.0],
            half: [2.0, 0.25, 2.0],
        }],
        batches: Vec::new(),
        scatter: Vec::new(),
        terrain: Vec::new(),
        tiles: Vec::new(),
    });
    game.world().load_static(Some((0, 0)), cell);
    game.step(60);
    let hero = spawned(&game)[4];
    let y = at(&game, hero)[1];
    assert!((y - 1.4).abs() < 0.05, "on the cell's top at 0.5: {y}");
    assert!(game.world().unload_static(Some((0, 0))));
    game.step(60);
    let y = at(&game, hero)[1];
    assert!((y - 0.9).abs() < 0.05, "back on the floor: {y}");
}

/// A character stands on a static cell's terrain, a ray meets it, and it
/// goes with the cell.
#[test]
fn a_character_stands_on_a_static_cells_terrain() {
    let mut game = game();
    // A plane a metre up over 40 m, rising a little toward +x.
    let (side, spacing) = (21u32, 2.0f32);
    let heights = (0..side * side)
        .map(|k| 1.0 + (k % side) as f32 * 0.01)
        .collect();
    let tile = viso_game::level::HeightTile {
        origin: [-20.0, -20.0],
        spacing,
        columns: side,
        rows: side,
        heights,
        splat: vec![[255, 0, 0, 0]; (side * side) as usize],
        normals: vec![[0, 0]; (side * side) as usize],
        occlusion: vec![255; (side * side) as usize],
        layers: viso_game::level::GROUND_LAYERS,
        sun: None,
    };
    let cell = Arc::new(StaticCell {
        terrain: vec![tile.clone()],
        ..StaticCell::default()
    });
    game.world().load_static(Some((0, 0)), cell);
    game.step(60);
    let hero = spawned(&game)[4];
    let p = at(&game, hero);
    let ground = tile.height_at(p[0], p[2]).expect("over the tile");
    assert!(
        (p[1] - 0.9 - ground).abs() < 0.05,
        "on the terrain at {ground}: {p:?}"
    );
    let shape = QueryShape::Ray {
        from: [3.0, 10.0, 3.0],
        dir: [0.0, -1.0, 0.0],
        max: 20.0,
    };
    let hit = game
        .world()
        .physics_query(shape)
        .expect("a query")
        .pop()
        .expect("a hit");
    assert!(
        (hit.point[1] - tile.height_at(3.0, 3.0).unwrap()).abs() < 1e-3,
        "{hit:?}"
    );
    assert!(game.world().unload_static(Some((0, 0))));
    game.step(60);
    let y = at(&game, hero)[1];
    assert!((y - 0.9).abs() < 0.05, "back on the floor: {y}");
}

#[test]
fn the_plugin_installs_the_server() {
    let origin = Origin {
        package: "app".to_owned(),
        module: vec!["main".to_owned()],
        language: None,
        ..Default::default()
    };
    let compiled = compile_file_in(SCENE, &origin, viso_game::natives());
    let module = Rc::new(compiled.behavior.bytecode().expect("bytecode"));
    let mut vm = Vm::new(module, Budget::default());
    vm.link(&viso_game::natives(), &[]).expect("link");
    let mut game = Scheduler::new(vm).expect("a game");
    game.add_plugin(RigidPhysics).expect("added");
    assert_eq!(game.world().physics().0, "rigid");
    game.step(10);
    let _ = Rigid::new().name();
}

const BUMP: &str = r#"
import viso::game::{Startup, GameStart, Bundle, FixedUpdate, FixedFrame, CollisionListener, CollisionEvent, EntityId};
import viso::math::Vec3F32;

system Setup implements Startup + FixedUpdate + CollisionListener {
    state touched = 0;
    state ids: List<EntityId> = [];

    action startup(cx: GameStart) {
        cx.spawn(Bundle::block(Vec3F32::new(40.0f32, 1.0f32, 40.0f32)).at(Vec3F32::new(0.0f32, -0.5f32, 0.0f32)));
        ids.push(cx.spawn(Bundle::player().at(Vec3F32::new(0.0f32, 0.9f32, 0.0f32))));
        ids.push(cx.spawn(Bundle::player().at(Vec3F32::new(3.0f32, 0.9f32, 0.0f32))));
    }

    action fixed_update(frame: FixedFrame) {
        frame.physics.walk(ids[0], 3.0f32, 0.0f32);
    }

    action collision(event: CollisionEvent) {
        if event.first == ids[0] && event.second == ids[1] {
            touched += 1;
        }
    }
}
"#;

#[test]
fn two_characters_meet_once_and_do_not_pass() {
    let origin = Origin {
        package: "app".to_owned(),
        module: vec!["main".to_owned()],
        language: None,
        ..Default::default()
    };
    let compiled = compile_file_in(BUMP, &origin, viso_game::natives());
    let errors: Vec<_> = compiled.errors().collect();
    assert!(errors.is_empty(), "{errors:#?}");
    let module = Rc::new(compiled.behavior.bytecode().expect("bytecode"));
    let mut vm = Vm::new(module, Budget::default());
    vm.link(&viso_game::natives(), &[]).expect("link");
    let mut game = Scheduler::with_physics(vm, 1, Box::new(Rigid::new())).expect("a game");
    game.step(120);
    let ids = spawned(&game);
    assert_eq!(state(&game, "touched").as_int(), Some(1));
    // Pressed together, side by side, neither through the other.
    let (a, b) = (at(&game, ids[0])[0], at(&game, ids[1])[0]);
    assert!(a < b, "{a} {b}");
}

#[test]
fn a_rebase_moves_every_body_and_the_run_goes_on_as_it_would_have() {
    let mut plain = game_in(Some(32.0));
    let mut moved = game_in(Some(32.0));
    plain.step(45);
    moved.step(45);
    // Between ticks, past the stack's fall and the push, before the walk.
    moved.world().rebase((2, -1)).expect("a rebase");
    plain.step(155);
    moved.step(155);
    let origin = moved.world().origin().to_array();
    assert_eq!(origin, [64.0, 0.0, -32.0]);
    for (&a, &b) in spawned(&plain).iter().zip(&spawned(&moved)) {
        let (a, b) = (at(&plain, a), at(&moved, b));
        for k in 0..3 {
            assert!(
                (a[k] - (b[k] + origin[k])).abs() < 1e-3,
                "{a:?} against {b:?}"
            );
        }
    }
    // The contacts went on: none began again.
    assert_eq!(state(&moved, "touched").as_int(), Some(1));
}

#[test]
fn a_state_cut_to_some_entities_keeps_their_bodies_alone() {
    let mut game = game();
    game.step(45);
    let ids = spawned(&game);
    let snapshot = game.snapshot();
    let state = snapshot.physics().expect("a rigid state");
    let engine = Rigid::new();
    // Keeping every entity keeps the state as it was.
    let all = engine.only(&state, &|_| true).expect("a cut");
    assert_eq!(all[..], state[..]);
    // The pushed crate alone: the others' bodies go.
    let one = engine.only(&state, &|id| id == ids[3]).expect("a cut");
    assert!(one.len() < state.len(), "{} of {}", one.len(), state.len());
    assert_eq!(engine.only(&one, &|_| true).expect("a cut"), one);
    let mut client = Rigid::new();
    client.load(&one).expect("the cut state loads");
}
