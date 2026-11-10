//! The weather kit as a plugin: a game sets rain that eases in over the
//! seconds it asks and a wind, reads them back, and the stage lets the
//! rain fall round the camera and thickens the fog; a cycling weather
//! turns by its seed the same every run, and saves with the world.

use std::rc::Rc;

use viso_behavior::{Budget, Value, Vm};
use viso_dsl::frontend::{Origin, compile_file_in};
use viso_game::Scheduler;
use viso_game::kit::Atmosphere;
use viso_game::storage::Resource;
use viso_game::weather::{Weather, WeatherKit};

const GAME: &str = r#"
import viso::game::{Startup, GameStart, FixedUpdate, FixedFrame, Bundle};
import viso::game::weather::{set_weather, set_wind, cycle, rain, wind};
import viso::math::Vec3F32;

export system Sky implements Startup + FixedUpdate {
    state cycling = false;
    state ticks = 0;
    state wet = 0.0f32;
    state blow = 0.0f32;

    action startup(cx: GameStart) {
        cx.spawn(Bundle::block(Vec3F32::new(40.0f32, 1.0f32, 40.0f32)).at(Vec3F32::new(0.0f32, -0.5f32, 0.0f32)));
        if cycling {
            cycle(cx.world, 11, 2.0f32);
        } else {
            set_weather(cx.world, 0.8f32, 0.0f32, 0.5f32, 2.0f32);
            set_wind(cx.world, Vec3F32::new(3.0f32, 0.0f32, 0.0f32), 0.0f32);
        }
    }

    action fixed_update(frame: FixedFrame) {
        ticks += 1;
        wet = rain(frame.world);
        blow = wind(frame.world).x;
    }
}
"#;

fn game(cycling: bool) -> Scheduler {
    let origin = Origin {
        package: "app".to_owned(),
        module: vec!["main".to_owned()],
        language: None,
        ..Default::default()
    };
    let source = GAME.replace(
        "state cycling = false;",
        &format!("state cycling = {cycling};"),
    );
    let natives = viso_game::natives_with(&[&WeatherKit]).expect("the weather library");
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
    Scheduler::with_plugins(
        vm,
        viso_game::DEFAULT_SEED,
        [Box::new(WeatherKit) as Box<dyn viso_game::Plugin>],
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

fn float(v: Value) -> f32 {
    match v {
        Value::Float(f) => f as f32,
        other => panic!("{other:?}"),
    }
}

#[test]
fn rain_eases_in_over_its_seconds_and_falls_round_the_camera() {
    let mut game = game(false);
    game.step(60);
    let half = float(state(&game, "wet"));
    assert!((half - 0.4).abs() < 0.02, "half way: {half}");
    game.step(70);
    let full = float(state(&game, "wet"));
    assert!((full - 0.8).abs() < 1e-4, "{full}");
    assert_eq!(float(state(&game, "blow")), 3.0, "the wind at once");
    // A few frames: drops fall round the camera, and the air is greyer and
    // thicker than a clear day's.
    for _ in 0..10 {
        game.frame(1.0 / 60.0);
    }
    let stage = game.stage();
    assert!(stage.particles() > 50, "{} drops", stage.particles());
    let eye = stage.view().eye;
    assert!(stage.sprites().all(|s| (s.position.x - eye.x).abs() < 20.0));
    let air = stage.atmosphere().expect("the weather's air");
    assert!(air.density > Atmosphere::CLEAR.density * 3.0, "{air:?}");
    assert_ne!(air.sky, Atmosphere::CLEAR.sky);
}

#[test]
fn a_cycling_weather_turns_the_same_every_run_and_saves_with_the_world() {
    let run = || {
        let mut game = game(true);
        game.step(600);
        let w = *game
            .world()
            .store()
            .resource::<Weather>()
            .expect("the weather");
        (w, game.snapshot().hash())
    };
    let (a, hash) = run();
    assert_eq!(run(), (a, hash));
    assert!(a.cycle.is_some() && a.next > 0, "{a:?}");
    // Its bytes give it back.
    let mut bytes = Vec::new();
    assert!(a.save(&mut bytes));
    assert_eq!(Weather::load(&bytes), Some(a));
    // Over ten seconds of two-second changes, it changed.
    let mut game = game(true);
    let mut seen = Vec::new();
    for _ in 0..10 {
        game.step(60);
        seen.push(game.world().store().resource::<Weather>().unwrap().to);
    }
    seen.dedup();
    assert!(seen.len() >= 3, "{seen:?}");
}
