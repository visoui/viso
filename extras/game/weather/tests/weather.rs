//! The weather kit as a plugin: a game sets rain that eases in over the
//! seconds it asks and a wind, reads them back, and the kit writes the
//! stage's air inputs, so the rain falls round the camera and the fog
//! thickens; a game without the kit that writes the same inputs gets the
//! same air; a cycling weather turns by its seed the same every run, and
//! saves with the world.

use std::rc::Rc;

use viso_behavior::{Budget, Value, Vm};
use viso_dsl::frontend::{Origin, compile_file_in};
use viso_game::Scheduler;
use viso_game::kit::Atmosphere;
use viso_game::storage::Resource;
use viso_game_weather::{Sky, Weather, WeatherKit, air};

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

const PLAIN: &str = r#"
import viso::game::{Startup, GameStart, FrameUpdate, RenderFrame, Bundle};
import viso::game::kit::{Atmosphere, Precipitation};
import viso::math::Vec3F32;

export system Air implements Startup + FrameUpdate {
    action startup(cx: GameStart) {
        cx.spawn(Bundle::block(Vec3F32::new(40.0f32, 1.0f32, 40.0f32)).at(Vec3F32::new(0.0f32, -0.5f32, 0.0f32)));
    }

    action frame_update(frame: RenderFrame) {
        frame.kit.atmosphere(AIR);
        frame.kit.precipitation(Precipitation::rain(0.8f32));
        frame.kit.wind(Vec3F32::new(3.0f32, 0.0f32, 0.0f32));
    }
}
"#;

fn origin() -> Origin {
    Origin {
        package: "app".to_owned(),
        module: vec!["main".to_owned()],
        language: None,
        ..Default::default()
    }
}

/// A game of `source` against `natives`, with `plugins`.
fn start(
    source: &str,
    natives: std::sync::Arc<viso_behavior::native::Natives>,
    plugins: Vec<Box<dyn viso_game::Plugin>>,
) -> Scheduler {
    let compiled = compile_file_in(source, &origin(), natives.clone());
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
    Scheduler::with_plugins(vm, viso_game::DEFAULT_SEED, plugins).expect("a game")
}

fn game(cycling: bool) -> Scheduler {
    let source = GAME.replace(
        "state cycling = false;",
        &format!("state cycling = {cycling};"),
    );
    let natives = viso_game::natives_with(&[&WeatherKit]).expect("the weather library");
    start(&source, natives, vec![Box::new(WeatherKit)])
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
    assert_eq!(stage.precipitation().rain, 0.8);
    assert_eq!(stage.wind(), [3.0, 0.0, 0.0]);
}

#[test]
fn a_game_without_the_kit_that_writes_the_same_inputs_gets_the_same_air() {
    let mut kit = game(false);
    kit.step(130);
    for _ in 0..10 {
        kit.frame(1.0 / 60.0);
    }
    // The same air, written by the game's own frame hook.
    let want = air(&Sky {
        rain: 0.8,
        snow: 0.0,
        fog: 0.5,
        wind: [3.0, 0.0, 0.0],
    });
    let v = |c: [f32; 3]| format!("Vec3F32::new({:?}f32, {:?}f32, {:?}f32)", c[0], c[1], c[2]);
    let literal = format!(
        "Atmosphere::new({}, {:?}f32, {:?}f32, {})",
        v(want.fog),
        want.density,
        want.start,
        v(want.sky)
    );
    let natives = viso_game::natives();
    let mut plain = start(&PLAIN.replace("AIR", &literal), natives, Vec::new());
    plain.step(130);
    for _ in 0..10 {
        plain.frame(1.0 / 60.0);
    }
    let (a, b) = (kit.stage(), plain.stage());
    assert_eq!(a.atmosphere(), Some(want));
    assert_eq!(b.atmosphere(), a.atmosphere());
    assert_eq!(b.precipitation(), a.precipitation());
    assert_eq!(b.wind(), a.wind());
    assert!(b.particles() > 50, "{} drops", b.particles());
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

#[test]
#[cfg(not(target_family = "wasm"))]
fn the_kit_writes_the_air_on_a_simulation_threads_presentation_side() {
    use viso_game::SimThread;

    let source = GAME.to_owned();
    let make: viso_game::MakeVm = std::sync::Arc::new(move || {
        let natives = viso_game::natives_with(&[&WeatherKit]).map_err(|e| format!("{e:?}"))?;
        let compiled = compile_file_in(&source, &origin(), natives.clone());
        let module = compiled
            .behavior
            .bytecode()
            .map_err(|e| format!("{e:?}"))?
            .with_tick_rate(60)
            .map_err(|e| format!("{e:?}"))?;
        let mut vm = Vm::new(Rc::new(module), Budget::default());
        vm.link(&natives, &[]).map_err(|e| format!("{e:?}"))?;
        Ok(vm)
    });
    let mut sim = SimThread::spawn(make, |vm| {
        Scheduler::with_plugins(vm, viso_game::DEFAULT_SEED, [Box::new(WeatherKit) as _])
            .map_err(|e| e.to_string())
    })
    .expect("a threaded game");
    sim.present_with([Box::new(WeatherKit) as Box<dyn viso_game::Plugin>]);
    for _ in 0..140 {
        sim.frame_caught_up(1.0 / 60.0);
    }
    assert_eq!(sim.shown_tick(), 140, "every tick shown");
    let stage = sim.presenter().stage();
    let air = stage.atmosphere().expect("the weather's air");
    assert!(air.density > Atmosphere::CLEAR.density * 3.0, "{air:?}");
    assert!(
        stage.precipitation().rain > 0.7,
        "{:?}",
        stage.precipitation()
    );
    assert!(stage.particles() > 50, "{} drops", stage.particles());
}
