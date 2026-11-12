//! The planar server, the 2D one: bodies move in the plane they start in
//! and turn about `z` alone; one-way colliders stop only what comes down
//! onto their tops, rigid bodies and characters alike; a run repeats bit for
//! bit, through a save.

use std::rc::Rc;
use std::sync::Arc;

use viso_behavior::{Budget, Value, Vm};
use viso_dsl::frontend::{Origin, compile_file_in};
use viso_game::{EntityId, Physics, Scheduler, StaticBox, StaticCell, Transform};
use viso_game_rigid::{PlanarPhysics, Rigid, RigidPhysics};

const DROP: &str = r#"
import viso::game::{Startup, GameStart, Bundle, FixedUpdate, FixedFrame, EntityId}
import viso::game::physics::Shape
import viso::math::Vec3F32

system Setup implements Startup + FixedUpdate {
    state ids: List<EntityId> = []

    action startup(cx: GameStart) {
        let unit = Vec3F32::new(1.0f32, 1.0f32, 1.0f32)
        // Falls onto the one-way ledge from above.
        ids.push(cx.spawn(Bundle::rigid(Shape::cuboid(unit)).at(Vec3F32::new(-1.0f32, 5.0f32, 0.0f32))))
        // Thrown up through it from below.
        ids.push(cx.spawn(Bundle::rigid(Shape::cuboid(unit)).at(Vec3F32::new(1.0f32, 0.5f32, 0.0f32))))
        // Knocked aslant and spun about every axis, far from the ledge.
        ids.push(cx.spawn(Bundle::rigid(Shape::cuboid(unit)).at(Vec3F32::new(8.0f32, 0.5f32, 1.0f32))))
    }

    action fixed_update(frame: FixedFrame) {
        if frame.tick() == 5 {
            frame.physics.impulse(ids[1], Vec3F32::new(0.0f32, 9.0f32, 0.0f32))
            frame.physics.impulse(ids[2], Vec3F32::new(2.0f32, 4.0f32, 3.0f32))
            frame.physics.twist(ids[2], Vec3F32::new(3.0f32, 2.0f32, 4.0f32))
        }
    }
}
"#;

const HOP: &str = include_str!("../../sim/tests/fixtures/hop.vs");

fn vm(source: &str) -> Vm {
    vm_on(source, None)
}

/// The game's VM, its build naming `physics` as `[simulation] physics`.
fn vm_on(source: &str, physics: Option<&str>) -> Vm {
    let origin = Origin {
        package: "app".to_owned(),
        module: vec!["main".to_owned()],
        language: None,
        ..Default::default()
    };
    let compiled = compile_file_in(source, &origin, viso_game::natives());
    let errors: Vec<_> = compiled.errors().collect();
    assert!(errors.is_empty(), "{errors:#?}");
    let module = compiled.behavior.bytecode().expect("bytecode");
    let module = module.with_tick_rate(60).expect("a tick rate");
    let mut vm = Vm::new(Rc::new(module.with_physics(physics)), Budget::default());
    vm.link(&viso_game::natives(), &[]).expect("link");
    vm
}

/// A floor with its top at 0 and a one-way ledge with its top at 2, over
/// `x` from -2 to 2.
fn ledge() -> Arc<StaticCell> {
    Arc::new(StaticCell {
        boxes: vec![
            StaticBox {
                at: [0.0, -0.5, 0.0],
                half: [20.0, 0.5, 2.0],
                one_way: false,
                decor: false,
            },
            StaticBox {
                at: [0.0, 1.75, 0.0],
                half: [2.0, 0.25, 2.0],
                one_way: true,
                decor: false,
            },
        ],
        batches: Vec::new(),
        scatter: Vec::new(),
        terrain: Vec::new(),
        tiles: Vec::new(),
    })
}

fn game(source: &str) -> Scheduler {
    let game = Scheduler::with_physics(vm(source), 7, Box::new(Rigid::planar())).expect("a game");
    game.world().load_static(Some((0, 0)), ledge());
    game
}

fn ids(game: &Scheduler) -> Vec<EntityId> {
    let module = game.vm().module();
    let component = module.component("Setup").expect("system");
    let slot = module.layout(component).state("ids").expect("state");
    let Value::List(ids) = game.instance(0).states()[slot].clone() else {
        panic!("a list")
    };
    ids.iter()
        .map(|v| viso_behavior::native::NativeValue::from_value(v).expect("an id"))
        .collect()
}

fn transform(game: &Scheduler, id: EntityId) -> Transform {
    *game
        .world()
        .store()
        .get::<Transform>(id)
        .expect("a transform")
}

#[test]
fn bodies_land_on_a_one_way_ledge_from_above_and_rise_through_it_from_below() {
    let mut game = game(DROP);
    game.step(30);
    let [falling, thrown, _] = ids(&game)[..] else {
        panic!("three bodies")
    };
    let y = transform(&game, thrown).at.y;
    assert!(y > 2.5, "up through the ledge: {y}");
    game.step(150);
    for id in [falling, thrown] {
        let y = transform(&game, id).at.y;
        assert!((y - 2.5).abs() < 0.05, "on the ledge's top at 2: {y}");
    }
}

#[test]
fn a_body_stays_in_its_plane_and_turns_about_z_alone() {
    let mut game = game(DROP);
    let knocked = ids(&game)[2];
    game.step(20);
    let t = transform(&game, knocked);
    assert!(t.at.x > 8.1, "knocked along x: {}", t.at.x);
    assert_eq!(t.at.z, 1.0, "in the plane it started in");
    assert!(t.rot.z.abs() > 0.01, "spun about z: {:?}", t.rot);
    assert_eq!((t.rot.x, t.rot.y), (0.0, 0.0), "about z alone: {:?}", t.rot);
}

#[test]
fn a_character_jumps_up_through_a_one_way_ledge_and_walks_through_a_one_way_block() {
    let mut game = game(HOP);
    let hero = game.world().entities()[0];
    let state = |game: &Scheduler, name: &str| {
        let module = game.vm().module();
        let component = module.component("Hop").expect("system");
        let slot = module.layout(component).state(name).expect("state");
        game.instance(0).states()[slot].clone()
    };
    game.step(120);
    let Value::Float(top) = state(&game, "top") else {
        panic!("a float")
    };
    assert!(top > 2.9, "up through the ledge: {top}");
    assert_eq!(state(&game, "on_ledge"), Value::bool(true));
    let y = transform(&game, hero).at.y;
    assert!((y - 2.9).abs() < 0.06, "on its top at 2: {y}");
    game.step(150);
    let at = transform(&game, hero).at;
    assert!((at.y - 0.9).abs() < 0.06, "on the floor: {}", at.y);
    assert!(at.x > 6.0, "through the block's side: {}", at.x);
    assert_eq!(at.z, 0.0, "in its plane");
}

#[test]
fn a_planar_run_repeats_through_a_save() {
    let mut a = game(DROP);
    a.step(40);
    let saved = a.snapshot();
    a.step(60);
    let mut b = game(DROP);
    b.restore(&saved);
    b.step(60);
    assert_eq!(a.snapshot().hash(), b.snapshot().hash());
}

#[test]
fn the_planar_plugin_steps_with_the_planar_server() {
    let mut game = Scheduler::new(vm(DROP)).expect("a game");
    game.add_plugin(PlanarPhysics).expect("installed");
    assert_eq!(game.world().physics().0, "planar");
    assert_eq!(Rigid::planar().fork().name(), "planar");
}

/// A build naming its engine steps with it whichever plugins also give
/// one, does not start without it, and its build hash takes the engine.
#[test]
fn a_build_steps_with_the_engine_it_names() {
    let plugins = || -> Vec<Box<dyn viso_game::Plugin>> {
        vec![Box::new(RigidPhysics), Box::new(PlanarPhysics)]
    };
    let rigid = Scheduler::with_plugins(vm_on(DROP, Some("rigid")), 7, plugins()).expect("a game");
    assert_eq!(rigid.world().physics().0, "rigid");
    let planar =
        Scheduler::with_plugins(vm_on(DROP, Some("planar")), 7, plugins()).expect("a game");
    assert_eq!(planar.world().physics().0, "planar");
    assert_ne!(
        rigid.build(),
        planar.build(),
        "the engine is in the build hash"
    );
    let Err(error) = Scheduler::with_plugins(vm_on(DROP, Some("planar")), 7, Vec::new()) else {
        panic!("no plugin gives the planar engine");
    };
    assert_eq!(error.code(), "E9116", "{error}");
    let arcade =
        Scheduler::with_plugins(vm_on(DROP, Some("arcade")), 7, plugins()).expect("a game");
    assert_eq!(arcade.world().physics().0, "arcade");
}

const UPSIDE_DOWN: &str = r#"
import viso::game::{Startup, GameStart, Bundle, FixedUpdate, FixedFrame, EntityId}
import viso::game::physics::Shape
import viso::math::Vec3F32

system Setup implements Startup + FixedUpdate {
    state ids: List<EntityId> = []

    action startup(cx: GameStart) {
        let unit = Vec3F32::new(1.0f32, 1.0f32, 1.0f32)
        // A one-way ledge turned over: its top faces down.
        cx.spawn(Bundle::block(Vec3F32::new(4.0f32, 0.5f32, 4.0f32)).one_way().turn(Vec3F32::new(0.0f32, 0.0f32, 1.0f32), 180.0f32).at(Vec3F32::new(10.0f32, 2.25f32, 0.0f32)))
        // Falls through it from above.
        ids.push(cx.spawn(Bundle::rigid(Shape::cuboid(unit)).at(Vec3F32::new(9.0f32, 5.0f32, 0.0f32))))
        // Thrown up into it from below.
        ids.push(cx.spawn(Bundle::rigid(Shape::cuboid(unit)).at(Vec3F32::new(11.0f32, 0.5f32, 0.0f32))))
    }

    action fixed_update(frame: FixedFrame) {
        if frame.tick() == 5 {
            frame.physics.impulse(ids[1], Vec3F32::new(0.0f32, 9.0f32, 0.0f32))
        }
    }
}
"#;

/// A one-way collider's top is along its body's own up: turned over, it
/// lets what falls from above through and stops what rises into it.
#[test]
fn a_turned_over_one_way_ledge_stops_what_rises_and_lets_through_what_falls() {
    let mut game = game(UPSIDE_DOWN);
    let [falling, thrown] = ids(&game)[..] else {
        panic!("two bodies")
    };
    let mut highest = f32::MIN;
    for _ in 0..180 {
        game.step(1);
        highest = highest.max(transform(&game, thrown).at.y);
    }
    let y = transform(&game, falling).at.y;
    assert!((y - 0.5).abs() < 0.05, "through it onto the floor: {y}");
    assert!(highest < 1.6, "stopped under its face at 2: {highest}");
}
