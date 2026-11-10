//! The race kit as a plugin: a game lays a track of four gates and enters
//! two cars, which patrol round it at different speeds; the faster
//! finishes its two laps first and leads the standings, the slower is a
//! lap or so behind, and a car that cuts across the course gains nothing.

use std::rc::Rc;

use viso_behavior::native::NativeValue;
use viso_behavior::{Budget, Value, Vm};
use viso_dsl::frontend::{Origin, compile_file_in};
use viso_game::race::{Race, Racer};
use viso_game::{EntityId, Scheduler};

const GAME: &str = r#"
import viso::game::{Startup, GameStart, FixedUpdate, FixedFrame, Bundle, EntityId};
import viso::game::race::{track, join, place, lap, standings};
import viso::math::Vec3F32;

export system Derby implements Startup + FixedUpdate {
    state cars: List<EntityId> = [];
    state ticks = 0;
    state leader: List<EntityId> = [];
    state first_place = 0;
    state slow_laps = 0;

    action startup(cx: GameStart) {
        cx.spawn(Bundle::block(Vec3F32::new(120.0f32, 1.0f32, 120.0f32)).at(Vec3F32::new(0.0f32, -0.5f32, 0.0f32)));
        let size = Vec3F32::new(0.8f32, 1.8f32, 0.8f32);
        cars = [
            cx.spawn(Bundle::character(size).at(Vec3F32::new(0.0f32, 0.9f32, 0.0f32))),
            cx.spawn(Bundle::character(size).at(Vec3F32::new(0.0f32, 0.9f32, 1.0f32))),
            cx.spawn(Bundle::character(size).at(Vec3F32::new(1.0f32, 0.9f32, 0.0f32))),
        ];
        track(cx.world, [
            Vec3F32::new(0.0f32, 0.9f32, 0.0f32),
            Vec3F32::new(20.0f32, 0.9f32, 0.0f32),
            Vec3F32::new(20.0f32, 0.9f32, 20.0f32),
            Vec3F32::new(0.0f32, 0.9f32, 20.0f32),
        ], 6.0f32, 2);
        join(cx.world, cars[0]);
        join(cx.world, cars[1]);
        join(cx.world, cars[2]);
    }

    action fixed_update(frame: FixedFrame) {
        ticks += 1;
        if ticks == 1 {
            let round = [
                Vec3F32::new(20.0f32, 0.9f32, 0.0f32),
                Vec3F32::new(20.0f32, 0.9f32, 20.0f32),
                Vec3F32::new(0.0f32, 0.9f32, 20.0f32),
                Vec3F32::new(0.0f32, 0.9f32, 0.0f32),
            ];
            frame.kit.patrol(cars[0], round, 8.0);
            frame.kit.patrol(cars[1], round, 5.0);
            // The third goes back and forth across the start, never round.
            frame.kit.patrol(cars[2], [Vec3F32::new(0.0f32, 0.9f32, 6.0f32), Vec3F32::new(0.0f32, 0.9f32, -6.0f32)], 9.0);
        }
        leader = standings(frame.world);
        first_place = place(frame.world, cars[0]);
        slow_laps = lap(frame.world, cars[1]);
    }
}
"#;

fn game() -> Scheduler {
    let origin = Origin {
        package: "app".to_owned(),
        module: vec!["main".to_owned()],
        language: None,
        ..Default::default()
    };
    let natives = viso_game::natives_with(&[&Race]).expect("the race library");
    let compiled = compile_file_in(GAME, &origin, natives.clone());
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
    Scheduler::with_plugins(
        vm,
        viso_game::DEFAULT_SEED,
        [Box::new(Race) as Box<dyn viso_game::Plugin>],
    )
    .expect("a game with the kit")
}

fn state(game: &Scheduler, name: &str) -> Value {
    let module = game.vm().module();
    let slot = module
        .layout(module.systems()[0].component)
        .state(name)
        .unwrap_or_else(|| panic!("no state {name}"));
    game.instance(0).states()[slot].clone()
}

fn cars(game: &Scheduler) -> Vec<EntityId> {
    match state(game, "cars") {
        Value::List(l) => l
            .iter()
            .map(|v| EntityId::from_value(v).expect("an entity"))
            .collect(),
        other => panic!("{other:?}"),
    }
}

#[test]
fn the_faster_car_finishes_first_and_a_cut_gains_nothing() {
    let mut game = game();
    // 1300 ticks: the fast car's two 80 m laps at 8 m/s take 1200.
    game.step(1300);
    let ids = cars(&game);
    let world = game.world();
    let racer = |k: usize| world.get::<Racer>(ids[k]).expect("a racer");
    let (fast, slow, cutter) = (racer(0), racer(1), racer(2));
    assert!(fast.finished && fast.passed == 8, "{fast:?}");
    assert!(!slow.finished && (5..8).contains(&slow.passed), "{slow:?}");
    // Back and forth over the start, it never reached the second gate.
    assert_eq!(cutter.passed, 0, "{cutter:?}");
    assert_eq!(state(&game, "first_place"), Value::Int(1));
    assert_eq!(state(&game, "slow_laps"), Value::Int(1));
    match state(&game, "leader") {
        Value::List(l) => {
            let order: Vec<EntityId> = l
                .iter()
                .map(|v| EntityId::from_value(v).expect("an entity"))
                .collect();
            assert_eq!(order, [ids[0], ids[1], ids[2]]);
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_race_replays_the_same() {
    let run = || {
        let mut game = game();
        game.step(700);
        game.snapshot().hash()
    };
    assert_eq!(run(), run());
}
