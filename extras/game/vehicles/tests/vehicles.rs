//! The vehicles kit as a plugin: a car on the rigid server's wheels, on
//! autopilot round a square road, passes its waypoints lap after lap
//! without leaving the road; on an open road it stops at the end; and the
//! drive replays bit for bit.

use std::rc::Rc;

use viso_behavior::native::NativeValue;
use viso_behavior::{Budget, Value, Vm};
use viso_dsl::frontend::{Origin, compile_file_in};
use viso_game::{EntityId, Scheduler, Vehicle};
use viso_game_rigid::RigidPhysics;
use viso_game_vehicles::{Autopilot, Vehicles};

const GAME: &str = r#"
import viso::game::{Startup, GameStart, FixedUpdate, FixedFrame, Bundle, EntityId};
import viso::game::physics::Shape;
import viso::game::kit::Wheels;
import viso::game::vehicles::{road, autopilot, leg};
import viso::math::Vec3F32;

export system Drive implements Startup + FixedUpdate {
    state ids: List<EntityId> = [];
    state ticks = 0;
    state legs = 0;
    state last = -1;

    action startup(cx: GameStart) {
        cx.spawn(Bundle::block(Vec3F32::new(400.0f32, 1.0f32, 400.0f32)).at(Vec3F32::new(0.0f32, -0.5f32, 0.0f32)));
        let car = cx.spawn(Bundle::rigid(Shape::cuboid(Vec3F32::new(1.8f32, 0.8f32, 4.0f32))).density(200.0f32).at(Vec3F32::new(0.0f32, 1.2f32, 0.0f32)));
        cx.kit.vehicle(car, Wheels::new());
        ids = [car];
    }

    action fixed_update(frame: FixedFrame) {
        ticks += 1;
        if ticks == 30 {
            let r = road(frame.world, [
                Vec3F32::new(0.0f32, 0.0f32, -50.0f32),
                Vec3F32::new(50.0f32, 0.0f32, -50.0f32),
                Vec3F32::new(50.0f32, 0.0f32, 0.0f32),
                Vec3F32::new(0.0f32, 0.0f32, 0.0f32),
            ], LOOPED);
            autopilot(frame.world, ids[0], r, 10.0f32);
        }
        let now = leg(frame.world, ids[0]);
        if now != last {
            legs += 1;
            last = now;
        }
    }
}
"#;

fn game(looped: bool) -> Scheduler {
    let source = GAME.replace("LOOPED", if looped { "true" } else { "false" });
    let origin = Origin {
        package: "app".to_owned(),
        module: vec!["main".to_owned()],
        language: None,
        ..Default::default()
    };
    let natives = viso_game::natives_with(&[&Vehicles]).expect("the vehicles library");
    let compiled = compile_file_in(&source, &origin, natives.clone());
    let errors: Vec<_> = compiled.errors().collect();
    assert!(errors.is_empty(), "{errors:#?}");
    let module = compiled
        .behavior
        .bytecode()
        .expect("bytecode")
        .with_tick_rate(60)
        .expect("a tick rate");
    let mut vm = Vm::new(Rc::new(module), Budget::default());
    vm.link(&natives, &[]).expect("link");
    let game = Scheduler::with_plugins(
        vm,
        3,
        [
            Box::new(RigidPhysics) as Box<dyn viso_game::Plugin>,
            Box::new(Vehicles),
        ],
    )
    .expect("a game with the kit");
    assert!(game.faults().is_empty(), "{:#?}", game.faults());
    game
}

fn state(game: &Scheduler, name: &str) -> Value {
    let module = game.vm().module();
    let slot = module
        .layout(module.systems()[0].component)
        .state(name)
        .unwrap_or_else(|| panic!("no state {name}"));
    game.instance(0).states()[slot].clone()
}

fn car(game: &Scheduler) -> EntityId {
    match state(game, "ids") {
        Value::List(l) => EntityId::from_value(&l[0]).expect("the car"),
        other => panic!("{other:?}"),
    }
}

/// How far the car is from the square's edges.
fn off_road(game: &Scheduler) -> f32 {
    let p = game.world().position(car(game)).unwrap();
    let (x, z) = (p.x, p.z);
    let segment = |ax: f32, az: f32, bx: f32, bz: f32| {
        let (dx, dz) = (bx - ax, bz - az);
        let t = (((x - ax) * dx + (z - az) * dz) / (dx * dx + dz * dz)).clamp(0.0, 1.0);
        ((x - ax - t * dx).powi(2) + (z - az - t * dz).powi(2)).sqrt()
    };
    [
        segment(0.0, -50.0, 50.0, -50.0),
        segment(50.0, -50.0, 50.0, 0.0),
        segment(50.0, 0.0, 0.0, 0.0),
        segment(0.0, 0.0, 0.0, -50.0),
    ]
    .into_iter()
    .fold(f32::MAX, f32::min)
}

#[test]
fn a_car_on_autopilot_laps_a_square_road_and_stays_on_it() {
    let mut game = game(true);
    let mut worst = 0.0f32;
    for _ in 0..90 {
        game.step(20);
        if game.clock().tick() > 300 {
            worst = worst.max(off_road(&game));
        }
    }
    // 30 s at up to 10 m/s round a 200 m loop: a lap at least, every leg.
    let Value::Int(legs) = state(&game, "legs") else {
        panic!("legs")
    };
    assert!(legs >= 6, "{legs} legs");
    assert!(worst < 12.0, "{worst} m off the road");
    let v = game.world().get::<Vehicle>(car(&game)).unwrap();
    assert!(v.speed > 2.0, "{}", v.speed);
}

#[test]
fn on_an_open_road_it_stops_at_the_end() {
    let mut game = game(false);
    game.step(1800);
    let world = game.world();
    let pilot = world.get::<Autopilot>(car(&game)).expect("on autopilot");
    assert!(pilot.arrived);
    let v = world.get::<Vehicle>(car(&game)).unwrap();
    assert!(v.speed.abs() < 0.5, "{}", v.speed);
    let p = world.position(car(&game)).unwrap();
    assert!(p.x.abs() < 6.0 && p.z.abs() < 6.0, "{p:?}");
}

#[test]
fn the_drive_replays_bit_for_bit() {
    let (mut a, mut b) = (game(true), game(true));
    a.step(900);
    b.step(900);
    let (pa, pb) = (
        a.world().position(car(&a)).unwrap(),
        b.world().position(car(&b)).unwrap(),
    );
    assert_eq!(
        pa.to_array().map(f32::to_bits),
        pb.to_array().map(f32::to_bits)
    );
}
