//! Raycast vehicles on the rigid server: a car on its wheels settles on its
//! springs, drives ahead under throttle, turns the way it steers, stops under
//! its brakes, slides on tyres without grip, and replays bit for bit.

use std::rc::Rc;

use viso_behavior::{Budget, Value, Vm};
use viso_dsl::frontend::{Origin, compile_file_in};
use viso_game::{EntityId, Scheduler, Transform, Vehicle};
use viso_game_rigid::Rigid;

/// A floor and a car on `WHEELS`; from tick 60 on, `DRIVE`.
const SCENE: &str = r#"
import viso::game::{Startup, GameStart, Bundle, FixedUpdate, FixedFrame, EntityId};
import viso::game::physics::Shape;
import viso::game::kit::Wheels;
import viso::math::Vec3F32;

system Setup implements Startup + FixedUpdate {
    state ids: List<EntityId> = [];

    action startup(cx: GameStart) {
        cx.spawn(Bundle::block(Vec3F32::new(400.0f32, 1.0f32, 400.0f32)).at(Vec3F32::new(0.0f32, -0.5f32, 0.0f32)));
        let car = cx.spawn(Bundle::rigid(Shape::cuboid(Vec3F32::new(1.8f32, 0.8f32, 4.0f32))).density(200.0f32).at(Vec3F32::new(0.0f32, 1.2f32, 0.0f32)));
        cx.kit.vehicle(car, WHEELS);
        ids.push(car);
    }

    action fixed_update(frame: FixedFrame) {
        let car = ids[0];
        let t = frame.tick();
        if t >= 60 {
            DRIVE
        }
    }
}
"#;

fn game(wheels: &str, drive: &str) -> Scheduler {
    game_of(&SCENE.replace("WHEELS", wheels), drive)
}

fn game_of(scene: &str, drive: &str) -> Scheduler {
    let source = scene.replace("DRIVE", drive);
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

fn car(game: &Scheduler) -> EntityId {
    let module = game.vm().module();
    let component = module.component("Setup").expect("system");
    let slot = module.layout(component).state("ids").expect("state");
    let Value::List(ids) = &game.instance(0).states()[slot] else {
        panic!("a list")
    };
    <EntityId as viso_behavior::native::NativeValue>::from_value(&ids[0]).expect("an id")
}

fn vehicle(game: &Scheduler) -> Vehicle {
    game.world().get::<Vehicle>(car(game)).expect("on wheels")
}

fn at(game: &Scheduler) -> [f32; 3] {
    game.world().position(car(game)).expect("alive").to_array()
}

/// Where its nose points, on the ground.
fn heading(game: &Scheduler) -> [f32; 2] {
    let q = game
        .world()
        .get::<Transform>(car(game))
        .expect("placed")
        .rot;
    let f = q.rotate(viso_math::Vec3::new(0.0, 0.0, -1.0));
    [f.x, f.z]
}

#[test]
fn a_car_settles_on_its_springs_level_and_still() {
    let mut game = game("Wheels::new()", "");
    game.step(180);
    let v = vehicle(&game);
    // A quarter of its weight on each spring: g over its frequency squared.
    let sag = 9.81 / (std::f32::consts::TAU * v.hertz).powi(2);
    let c4 = v.compression;
    for c in [c4.x, c4.y, c4.z, c4.w] {
        assert!((c - sag).abs() < 0.02, "{:?} against {sag}", v.compression);
    }
    assert!(v.speed.abs() < 0.01, "{}", v.speed);
    let h = heading(&game);
    assert!(h[0].abs() < 1e-3 && (h[1] + 1.0).abs() < 1e-3, "{h:?}");
    let [x, _, z] = at(&game);
    assert!(x.abs() < 0.01 && z.abs() < 0.01, "{:?}", at(&game));
}

#[test]
fn throttle_drives_it_ahead_and_the_brakes_stop_it() {
    let mut game = game(
        "Wheels::new().engine(6.0, 10.0)",
        "if t < 240 { frame.kit.drive(car, 1.0f32, 0.0f32); } else { frame.kit.drive(car, -1.0f32, 0.0f32); }",
    );
    game.step(240);
    let v = vehicle(&game);
    // Three seconds at up to 6 m/s², less rolling: well past 12 m/s.
    assert!(v.speed > 12.0 && v.speed < 18.5, "{}", v.speed);
    let [x, _, z] = at(&game);
    assert!(
        z < -15.0 && x.abs() < 0.5,
        "straight ahead: {:?}",
        at(&game)
    );
    // Braking at up to 10 m/s²: stopped within two seconds.
    game.step(120);
    let v = vehicle(&game);
    assert!(v.speed.abs() < 1.0, "{}", v.speed);
    // Then the throttle backs it up.
    game.step(120);
    assert!(vehicle(&game).speed < -2.0, "{}", vehicle(&game).speed);
}

#[test]
fn it_turns_the_way_it_steers() {
    for (steer, side) in [(1.0f32, 1.0f32), (-1.0, -1.0)] {
        let drive = format!("frame.kit.drive(car, 0.5f32, {steer:?}f32);");
        let mut game = game("Wheels::new()", &drive);
        game.step(240);
        let h = heading(&game);
        assert!(h[0] * side > 0.5, "{steer}: heading {h:?}");
        assert!(at(&game)[0] * side > 2.0, "{steer}: {:?}", at(&game));
        // Upright through the turn.
        let up = game
            .world()
            .get::<Transform>(car(&game))
            .unwrap()
            .rot
            .rotate(viso_math::Vec3::new(0.0, 1.0, 0.0));
        assert!(up.y > 0.95, "{up:?}");
    }
}

#[test]
fn tyres_without_grip_slide_on_and_with_grip_hold_the_turn() {
    // Driven ahead, then steered hard: with grip it turns about; on ice
    // from then on, it keeps going the way it went.
    let drive = "if t < 180 { frame.kit.drive(car, 1.0f32, 0.0f32); } else { frame.kit.drive(car, 0.0f32, 1.0f32); }";
    let iced =
        format!("if t == 180 {{ frame.kit.vehicle(car, Wheels::new().grip(0.02)); }} {drive}");
    let mut gripping = game("Wheels::new()", drive);
    let mut ice = game("Wheels::new()", &iced);
    gripping.step(180);
    ice.step(181);
    assert!(vehicle(&ice).speed > 10.0, "{}", vehicle(&ice).speed);
    assert!(vehicle(&ice).grip < 0.1);
    let (g0, i0) = (at(&gripping), at(&ice));
    gripping.step(60);
    ice.step(60);
    let (g1, i1) = (at(&gripping), at(&ice));
    let sideways = |a: [f32; 3], b: [f32; 3]| (b[0] - a[0]).abs();
    let ahead = |a: [f32; 3], b: [f32; 3]| a[2] - b[2];
    assert!(
        sideways(i0, i1) < 1.0 && ahead(i0, i1) > 8.0,
        "on ice: {i0:?} {i1:?}"
    );
    assert!(sideways(g0, g1) > 2.0, "gripping: {g0:?} {g1:?}");
}

#[test]
fn a_driven_car_replays_bit_for_bit() {
    let drive = "frame.kit.drive(car, 1.0f32, if t % 120 < 60 { 0.6f32 } else { -0.6f32 });";
    let mut a = game("Wheels::new().drive(\"all\")", drive);
    a.step(100);
    let saved = a.snapshot();
    a.step(140);
    let (pa, va) = (at(&a), vehicle(&a));
    a.restore(&saved);
    a.step(140);
    assert_eq!(at(&a).map(f32::to_bits), pa.map(f32::to_bits));
    assert_eq!(vehicle(&a), va);
    let mut b = game("Wheels::new().drive(\"all\")", drive);
    b.step(240);
    assert_eq!(at(&b).map(f32::to_bits), pa.map(f32::to_bits));
}

#[test]
#[ignore]
fn how_long_a_tick_of_many_cars_takes() {
    for wheels in [false, true] {
        let mut spawn = String::from(
            "let car = cx.spawn(Bundle::rigid(Shape::cuboid(Vec3F32::new(1.8f32, 0.8f32, 4.0f32))).density(200.0f32).at(Vec3F32::new(0.0f32, 1.2f32, 0.0f32)));
        cx.kit.vehicle(car, Wheels::new());
        ids.push(car);",
        );
        for i in 0..64 {
            let (x, z) = ((i % 8) as f32 * 6.0 - 24.0, (i / 8) as f32 * 10.0 + 20.0);
            spawn += &format!(
                "\n        let c{i} = cx.spawn(Bundle::rigid(Shape::cuboid(Vec3F32::new(1.8f32, 0.8f32, 4.0f32))).density(200.0f32).at(Vec3F32::new({x:?}f32, 1.2f32, {z:?}f32)));"
            );
            if wheels {
                spawn += &format!("\n        cx.kit.vehicle(c{i}, Wheels::new());");
            }
        }
        let source = SCENE.replace(
            "let car = cx.spawn(Bundle::rigid(Shape::cuboid(Vec3F32::new(1.8f32, 0.8f32, 4.0f32))).density(200.0f32).at(Vec3F32::new(0.0f32, 1.2f32, 0.0f32)));
        cx.kit.vehicle(car, WHEELS);
        ids.push(car);",
            &spawn,
        );
        assert!(source.contains("c63"));
        let mut g = game_of(&source, "frame.kit.drive(car, 0.5f32, 0.3f32);");
        g.step(60);
        let t = std::time::Instant::now();
        g.step(600);
        eprintln!("wheels {wheels}: {:?} a tick", t.elapsed() / 600);
    }
}
