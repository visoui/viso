//! Joints as entities on the rigid server: a door hinged to the world swings
//! about its hinge and no further than its limits, a pendulum keeps its
//! length, a weld carries one crate with another, a slider stops at its
//! limit, a motor turns a wheel at its speed, despawning a joint lets its
//! body fall, and a jointed world restores bit for bit.

use std::rc::Rc;

use viso_behavior::{Budget, Value, Vm};
use viso_dsl::frontend::{Origin, compile_file_in};
use viso_game::{EntityId, Scheduler};
use viso_game_rigid::Rigid;

/// A floor, then `SPAWN`; `PUSH` at tick 20, `LATER` from tick 120.
const SCENE: &str = r#"
import viso::game::{Startup, GameStart, Bundle, FixedUpdate, FixedFrame, EntityId};
import viso::game::physics::{Shape, JointKind};
import viso::math::Vec3F32;

system Setup implements Startup + FixedUpdate {
    state ids: List<EntityId> = [];

    action startup(cx: GameStart) {
        cx.spawn(Bundle::block(Vec3F32::new(60.0f32, 1.0f32, 60.0f32)).at(Vec3F32::new(0.0f32, -0.5f32, 0.0f32)));
        let unit = Shape::cuboid(Vec3F32::new(1.0f32, 1.0f32, 1.0f32));
        SPAWN
    }

    action fixed_update(frame: FixedFrame) {
        if frame.tick() == 20 {
            PUSH
        }
        if frame.tick() == 120 {
            LATER
        }
    }
}
"#;

fn v(x: f32, y: f32, z: f32) -> String {
    format!("Vec3F32::new({x:?}f32, {y:?}f32, {z:?}f32)")
}

fn game(spawn: &str, push: &str, later: &str) -> Scheduler {
    let source = SCENE
        .replace("SPAWN", spawn)
        .replace("PUSH", push)
        .replace("LATER", later);
    let origin = Origin {
        package: "app".to_owned(),
        module: vec!["main".to_owned()],
        language: None,
        ..Default::default()
    };
    let compiled = compile_file_in(&source, &origin, viso_game::natives());
    let errors: Vec<_> = compiled.errors().collect();
    assert!(errors.is_empty(), "{errors:#?}");
    let module = compiled.behavior.bytecode().expect("bytecode");
    let module = Rc::new(module.with_tick_rate(60).expect("a tick rate"));
    let mut vm = Vm::new(module, Budget::default());
    vm.link(&viso_game::natives(), &[]).expect("link");
    let game = Scheduler::with_physics(vm, 3, Box::new(Rigid::new())).expect("a game");
    assert!(game.faults().is_empty(), "{:#?}", game.faults());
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

fn distance(a: [f32; 3], b: [f32; 3]) -> f32 {
    (0..3).map(|k| (a[k] - b[k]).powi(2)).sum::<f32>().sqrt()
}

#[test]
fn a_hinged_door_swings_about_its_hinge_within_its_limits() {
    // A door 2 m wide hinged at its left edge, about y, from -10° to 60°.
    let spawn = format!(
        "let door = cx.spawn(Bundle::rigid(Shape::cuboid({})).at({}));
        ids.push(door);
        ids.push(cx.spawn(Bundle::pin(JointKind::hinge, door).at({}).axis({}).limits(-10.0f32, 60.0f32)));",
        v(2.0, 2.0, 0.2),
        v(1.0, 1.5, 0.0),
        v(0.0, 1.5, 0.0),
        v(0.0, 1.0, 0.0),
    );
    // Pushed at its free edge, hard enough to swing it to the limit.
    let push = format!("frame.physics.impulse(ids[0], {});", v(0.0, 0.0, -3.0));
    let mut game = game(&spawn, &push, "");
    let mut widest = f32::MIN;
    for _ in 0..200 {
        game.step(1);
        let p = at(&game, ids(&game)[0]);
        // Held at the hinge: its centre 1 m from it, at the same height.
        assert!((distance(p, [0.0, 1.5, 0.0]) - 1.0).abs() < 0.03, "{p:?}");
        assert!((p[1] - 1.5).abs() < 0.03, "{p:?}");
        // z = -sin(angle): within -10° and 60°.
        let angle = (-p[2]).atan2(p[0]).to_degrees();
        assert!((-12.0..62.0).contains(&angle), "{angle}° {p:?}");
        widest = widest.max(angle);
    }
    assert!(widest > 55.0, "swung to the limit: {widest}°");
}

#[test]
fn a_pendulum_keeps_its_length() {
    let spawn = format!(
        "let bob = cx.spawn(Bundle::rigid(Shape::ball(0.25f32)).at({}));
        ids.push(bob);
        ids.push(cx.spawn(Bundle::pin(JointKind::ball, bob).at({})));",
        v(2.0, 4.0, 0.0),
        v(0.0, 4.0, 0.0),
    );
    let mut game = game(&spawn, "", "");
    let mut lowest = f32::MAX;
    for _ in 0..120 {
        game.step(1);
        let p = at(&game, ids(&game)[0]);
        assert!((distance(p, [0.0, 4.0, 0.0]) - 2.0).abs() < 0.08, "{p:?}");
        lowest = lowest.min(p[1]);
    }
    assert!(lowest < 2.2, "it swung down: {lowest}");
}

#[test]
fn a_weld_carries_one_crate_with_another() {
    let spawn = format!(
        "let a = cx.spawn(Bundle::rigid(unit).at({}));
        let b = cx.spawn(Bundle::rigid(unit).at({}));
        ids.push(a);
        ids.push(b);
        ids.push(cx.spawn(Bundle::joint(JointKind::weld, a, b)));",
        v(0.0, 0.5, 0.0),
        v(0.0, 1.5, 0.0),
    );
    let push = format!("frame.physics.impulse(ids[0], {});", v(4.0, 0.0, 0.0));
    let mut game = game(&spawn, &push, "");
    game.step(90);
    let ids = ids(&game);
    let (a, b) = (at(&game, ids[0]), at(&game, ids[1]));
    assert!(a[0] > 0.15, "pushed: {a:?}");
    // Held together as they were, though the pair tips as it slides.
    assert!((distance(a, b) - 1.0).abs() < 0.02, "{a:?} {b:?}");
    assert!(b[1] > a[1] + 0.95, "{a:?} {b:?}");
}

#[test]
fn a_slider_stops_at_its_limit() {
    let spawn = format!(
        "let c = cx.spawn(Bundle::rigid(unit).at({}));
        ids.push(c);
        ids.push(cx.spawn(Bundle::pin(JointKind::slider, c).axis({}).limits(-0.5f32, 2.0f32)));",
        v(0.0, 3.0, 0.0),
        v(1.0, 0.0, 0.0),
    );
    let push = format!("frame.physics.impulse(ids[0], {});", v(20.0, 0.0, 5.0));
    let mut game = game(&spawn, &push, "");
    game.step(150);
    let p = at(&game, ids(&game)[0]);
    // Held up on its rail, at the far end of it.
    assert!((p[1] - 3.0).abs() < 0.03, "{p:?}");
    assert!(p[2].abs() < 0.03, "{p:?}");
    assert!((p[0] - 2.0).abs() < 0.05, "{p:?}");
}

#[test]
fn a_motor_turns_a_wheel() {
    // 90°/s about x, on an axle held up at its centre.
    let spawn = format!(
        "let wheel = cx.spawn(Bundle::rigid(Shape::cuboid({})).at({}));
        ids.push(wheel);
        ids.push(cx.spawn(Bundle::pin(JointKind::hinge, wheel).at({}).axis({}).motor(90.0f32, 500.0f32)));",
        v(0.2, 1.0, 0.1),
        v(0.0, 2.0, 0.0),
        v(0.0, 2.0, 0.0),
        v(1.0, 0.0, 0.0),
    );
    let mut game = game(&spawn, "", "");
    game.step(60);
    let wheel = ids(&game)[0];
    let spin = game
        .world()
        .store()
        .get::<viso_game::Velocity>(wheel)
        .expect("moving")
        .angular
        .to_array();
    assert!((spin[0] - 90f32.to_radians()).abs() < 0.05, "{spin:?}");
    assert!(spin[1].abs() < 0.01 && spin[2].abs() < 0.01, "{spin:?}");
    assert!((at(&game, wheel)[1] - 2.0).abs() < 0.01);
}

#[test]
fn despawning_a_joint_lets_its_body_fall() {
    let spawn = format!(
        "let c = cx.spawn(Bundle::rigid(unit).at({}));
        ids.push(c);
        ids.push(cx.spawn(Bundle::pin(JointKind::weld, c)));",
        v(0.0, 5.0, 0.0),
    );
    let mut game = game(&spawn, "", "frame.world.despawn(ids[1]);");
    game.step(110);
    let c = ids(&game)[0];
    assert!((at(&game, c)[1] - 5.0).abs() < 0.02, "held up");
    game.step(120);
    assert!((at(&game, c)[1] - 0.5).abs() < 0.05, "fell to the floor");
}

#[test]
fn a_jointed_world_restores_bit_for_bit() {
    let spawn = format!(
        "let door = cx.spawn(Bundle::rigid(Shape::cuboid({})).at({}));
        ids.push(door);
        ids.push(cx.spawn(Bundle::pin(JointKind::hinge, door).at({}).limits(-30.0f32, 30.0f32).spring(2.0f32, 0.3f32)));
        let bob = cx.spawn(Bundle::rigid(Shape::ball(0.25f32)).at({}));
        ids.push(cx.spawn(Bundle::joint(JointKind::distance, door, bob)));",
        v(2.0, 2.0, 0.2),
        v(1.0, 1.5, 0.0),
        v(0.0, 1.5, 0.0),
        v(1.5, 4.0, 0.5),
    );
    let push = format!("frame.physics.impulse(ids[0], {});", v(0.0, 0.0, -10.0));
    let mut game = game(&spawn, &push, "");
    game.step(30);
    let saved = game.snapshot();
    let run = |game: &mut Scheduler| {
        (0..90)
            .map(|_| {
                game.step(1);
                game.snapshot().hash()
            })
            .collect::<Vec<_>>()
    };
    let ahead = run(&mut game);
    assert!(!game.restore(&saved).degraded);
    assert_eq!(run(&mut game), ahead);
    let decoded = viso_game::GameSnapshot::decode(&saved.encode()).expect("decoded");
    let mut other = self::game(&spawn, &push, "");
    assert!(!other.restore(&decoded).degraded);
    assert_eq!(run(&mut other), ahead);
}
