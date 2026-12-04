//! The simulation thread: a game run on a thread of its own and shown on
//! this one reaches the world, states, hashes, `FrameUpdate` results and
//! stage an inline game reaches on the same frames and input, through a
//! reload too; a busy simulation leaves frames late, holding the latest
//! pose.
//!
//! Native only: a web page runs its game on the page's one thread.
#![cfg(not(target_family = "wasm"))]

use std::rc::Rc;
use std::sync::{Arc, mpsc};

use viso_behavior::input::Key;
use viso_behavior::{Budget, Module, Value, Vm};
use viso_dsl::frontend::{Origin, compile_file_for};
use viso_dsl::hir::{Determinism, TargetProfile};
use viso_game::{LATE_ALPHA, MakeVm, Scheduler, SimThread};

const GAME: &str = r#"
import viso::game::quick::{QuickGame, QuickStart, QuickFrame};
import viso::game::{EntityId, Bundle, GameTag, FixedUpdate, FixedFrame, FrameUpdate, RenderFrame};
import viso::input::InputAxis;
import viso::game::kit::{Prefab, Particle, Sfx};
import viso::math::Vec3F32;

@derive(Component)
record Spin { a: F32 }

export system Arena implements QuickGame {
    state hero: Option<EntityId> = Option::None;
    state ticks = 0;

    action start(cx: QuickStart) {
        let h = cx.spawn(Bundle::prefab(Prefab::hero).at(Vec3F32::new(0.0f32, 0.9f32, 0.0f32)).tag(GameTag::player));
        hero = Option::Some(h);
        let m = cx.spawn(Bundle::prefab(Prefab::monster).at(Vec3F32::new(6.0f32, 0.8f32, 0.0f32)));
        cx.kit.chase(m, GameTag::player, 20.0, 3.0);
        cx.kit.sound(Sfx::powerup);
    }

    action fixed(frame: QuickFrame) {
        ticks += 1;
        if ticks % 10 == 0 {
            frame.kit.burst(Particle::confetti, Vec3F32::new(0.0f32, 1.0f32, 0.0f32), 8);
            frame.kit.sound(Sfx::coin);
        }
        match hero {
            Option::Some(id) => frame.physics.walk(id, frame.input.axis(InputAxis::move_x) * 6.0, 0.0),
            Option::None => {},
        }
    }
}

export system Hud implements FixedUpdate + FrameUpdate {
    state moved = 0.0;
    state spun = 0;
    @local state shown = 0.0;
    @local state frames = 0;

    action fixed_update(frame: FixedFrame) {
        moved += frame.input.axis(InputAxis::move_x);
        if spun == 0 {
            let id = frame.world.create()
            frame.world.set(id, Spin { a: 0.0f32 })
        }
        spun += 1;
        frame.world.query::<Spin>().update(|s| Spin { a: s.a + 0.5f32 })
    }

    action frame_update(frame: RenderFrame) {
        shown = moved * 1000.0 + (spun as F64);
        frames += 1;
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

/// The module's encoding, which crosses threads; each side decodes its own.
fn module_bytes(source: &str) -> Arc<[u8]> {
    let profile = TargetProfile {
        tick_rate: 30,
        determinism: Determinism::CrossPlatform,
        ..TargetProfile::default()
    };
    let compiled = compile_file_for(source, &origin(), viso_game::natives(), profile);
    let errors: Vec<_> = compiled.errors().collect();
    assert!(errors.is_empty(), "{errors:#?}");
    Arc::from(compiled.behavior.bytecode().expect("bytecode").encode())
}

fn vm_of(bytes: &[u8]) -> Result<Vm, String> {
    let module = Module::decode(bytes).map_err(|e| e.to_string())?;
    let budget = Budget {
        native_calls: 1 << 16,
        ..Budget::default()
    };
    let mut vm = Vm::new(Rc::new(module), budget);
    vm.link(&viso_game::natives(), &[])
        .map_err(|e| format!("{e:?}"))?;
    Ok(vm)
}

fn maker(bytes: Arc<[u8]>) -> MakeVm {
    Arc::new(move || vm_of(&bytes))
}

fn inline(bytes: &[u8]) -> Scheduler {
    Scheduler::with_seed(vm_of(bytes).expect("vm"), 7).expect("starts")
}

fn threaded(bytes: &Arc<[u8]>) -> SimThread {
    SimThread::spawn(maker(bytes.clone()), |vm| {
        Scheduler::with_seed(vm, 7).map_err(|f| f.fault.to_string())
    })
    .expect("starts")
}

/// State `name` of system `system`.
fn state(game: &Scheduler, system: &str, name: &str) -> Value {
    let module = game.vm().module();
    let index = module
        .systems()
        .iter()
        .position(|s| module.components()[s.component as usize].name.as_ref() == system)
        .unwrap_or_else(|| panic!("no system {system}"));
    let slot = module
        .layout(module.systems()[index].component)
        .state(name)
        .unwrap_or_else(|| panic!("no state {name}"));
    game.instance(index).states()[slot].clone()
}

/// What a frame shows, compared between the two: the world, every state,
/// the stage's sounds and particles, the positions at the frame's alpha.
fn shown(game: &Scheduler, alpha: f32) -> String {
    let mut bodies = Vec::new();
    game.world().extract(alpha, &mut bodies);
    let positions: Vec<_> = bodies
        .iter()
        .map(|b| b.position.to_array().map(f32::to_bits))
        .collect();
    let stage = game.stage();
    format!(
        "tick {} store {:#x} hero {:?} ticks {:?} moved {:?} spun {:?} shown {:?} frames {:?} cues {:?} particles {} bodies {positions:?}",
        game.clock().tick(),
        game.world().store().hash(),
        state(game, "Arena", "hero"),
        state(game, "Arena", "ticks"),
        state(game, "Hud", "moved"),
        state(game, "Hud", "spun"),
        state(game, "Hud", "shown"),
        state(game, "Hud", "frames"),
        stage.cues().iter().map(|c| c.sound).collect::<Vec<_>>(),
        stage.particles(),
    )
}

/// Frames of uneven length, some owing no tick and some several, with the
/// move key held through the middle.
fn frames() -> impl Iterator<Item = (usize, f64, Option<bool>)> {
    let dts = [
        1.0 / 30.0,
        1.0 / 60.0,
        1.0 / 60.0,
        0.1,
        1.0 / 30.0,
        0.0,
        0.05,
    ];
    (0..60).map(move |i| {
        let key = match i {
            10 => Some(true),
            35 => Some(false),
            _ => None,
        };
        (i, dts[i % dts.len()], key)
    })
}

#[test]
fn a_threaded_game_shows_what_the_inline_game_does_frame_for_frame() {
    let bytes = module_bytes(GAME);
    let (mut a, mut b) = (inline(&bytes), threaded(&bytes));
    b.catch_up();
    assert_eq!(shown(&a, 1.0), shown(b.presenter(), 1.0), "the start");
    for (i, dt, key) in frames() {
        if let Some(down) = key {
            a.key(Key::D, down);
            b.key(Key::D, down);
        }
        let ticks = a.frame(dt);
        assert_eq!(b.frame_caught_up(dt), ticks, "frame {i}");
        let alpha = a.clock().alpha();
        assert_eq!(shown(&a, alpha), shown(b.presenter(), alpha), "frame {i}");
        a.stage_mut().drain_cues().for_each(drop);
        b.presenter_mut().stage_mut().drain_cues().for_each(drop);
    }
    let hash = a.snapshot().hash();
    assert_eq!(b.with(|game| game.snapshot().hash()), hash);
    assert!(a.take_faults().is_empty() && b.take_faults().is_empty());
    // It moved, spun and counted.
    assert!(matches!(state(&a, "Hud", "moved"), Value::Float(m) if m > 10.0));
    assert_eq!(b.counters().late_frames, 0);
}

#[test]
fn a_busy_simulation_leaves_the_frame_late_on_the_latest_pose() {
    let bytes = module_bytes(GAME);
    let mut game = threaded(&bytes);
    game.frame_caught_up(1.0 / 30.0);
    let (go, wait) = mpsc::channel::<()>();
    game.run(move |_| {
        let _ = wait.recv();
    });
    // The frame shows the tick before the clock's: tick 1, published.
    assert_eq!(game.frame(1.0 / 30.0), 1);
    assert_eq!((game.shown_tick(), game.counters().late_frames), (1, 0));
    // Tick 2 waits behind the busy simulation: the next frame is late.
    assert_eq!(game.frame(1.0 / 30.0), 1);
    assert_eq!((game.shown_tick(), game.counters().late_frames), (1, 1));
    let frames = state(game.presenter(), "Hud", "frames");
    assert_eq!(frames, Value::Int(3), "the FrameUpdate ran without waiting");
    go.send(()).unwrap();
    game.catch_up();
    assert_eq!(game.shown_tick(), 3);
    const { assert!(LATE_ALPHA < 1.0) };
}

#[test]
fn a_frame_shows_one_tick_behind_the_clock() {
    let bytes = module_bytes(GAME);
    let (mut a, mut b) = (inline(&bytes), threaded(&bytes));
    // The inline game's world after each tick, the key held from tick 5.
    let mut hashes = vec![a.world().store().hash()];
    for tick in 0..40 {
        if tick == 5 {
            a.key(Key::D, true);
        }
        a.step(1);
        hashes.push(a.world().store().hash());
    }
    let mut pressed = false;
    // Frames owing a tick at most: one owing several waits for the
    // simulation to run them, and shows late meanwhile.
    let dts = [1.0 / 30.0, 1.0 / 60.0, 1.0 / 60.0, 0.0];
    for (i, dt) in (0..40).map(|i| (i, dts[i % dts.len()])) {
        // The key goes down in the frame that sends tick 5.
        if !pressed && b.clock().tick() >= 5 {
            b.key(Key::D, true);
            pressed = true;
        }
        b.settle();
        b.frame(dt);
        let tick = b.clock().tick();
        if tick == 0 {
            continue;
        }
        assert_eq!(b.shown_tick(), tick - 1, "frame {i}");
        assert_eq!(
            b.presenter().world().store().hash(),
            hashes[tick as usize - 1],
            "frame {i}"
        );
    }
    assert_eq!(b.counters().late_frames, 0);
}

#[test]
fn a_reload_reaches_both_threads_and_the_games_stay_equal() {
    let bytes = module_bytes(GAME);
    let next = module_bytes(&GAME.replace("Spin { a: s.a + 0.5f32 }", "Spin { a: s.a + 2.0f32 }"));
    let (mut a, mut b) = (inline(&bytes), threaded(&bytes));
    for _ in 0..10 {
        a.frame(1.0 / 30.0);
        b.frame_caught_up(1.0 / 30.0);
    }
    a.reload(vm_of(&next).expect("vm")).expect("reloads");
    b.reload(maker(next.clone()));
    b.catch_up();
    assert!(b.take_reload_errors().is_empty());
    for i in 0..10 {
        a.frame(1.0 / 30.0);
        b.frame_caught_up(1.0 / 30.0);
        let alpha = a.clock().alpha();
        assert_eq!(
            shown(&a, alpha),
            shown(b.presenter(), alpha),
            "frame {i} after"
        );
    }
    assert_eq!(b.with(|game| game.snapshot().hash()), a.snapshot().hash());
    assert_eq!(
        state(b.presenter(), "Hud", "frames"),
        Value::Int(20),
        "`@local` kept"
    );
}

#[test]
fn a_fault_on_the_simulation_thread_reaches_the_main_thread() {
    let source = GAME.replace(
        "spun += 1;",
        "spun += 1;\n        if spun == 3 { let xs: List<I64> = []; spun += xs[5]; }",
    );
    let bytes = module_bytes(&source);
    let mut game = threaded(&bytes);
    for _ in 0..5 {
        game.frame_caught_up(1.0 / 30.0);
    }
    // Undone, the hook faults again each tick from then on.
    let faults = game.take_faults();
    assert_eq!(faults.len(), 3, "{faults:#?}");
    assert_eq!(faults.iter().map(|f| f.tick).collect::<Vec<_>>(), [2, 3, 4]);
    assert!(faults[0].fault.message.contains("out of bounds"));
}

#[test]
fn a_simulation_that_falls_behind_gets_two_ticks_and_the_clock_drops_the_rest() {
    let bytes = module_bytes(GAME);
    let mut game = threaded(&bytes);
    game.frame_caught_up(1.0 / 30.0);
    let (go, wait) = mpsc::channel::<()>();
    game.run(move |_| {
        let _ = wait.recv();
    });
    let sent: u32 = (0..10).map(|_| game.frame(1.0 / 30.0)).sum();
    assert_eq!(
        sent,
        viso_game::MAX_IN_FLIGHT as u32,
        "no more than in flight"
    );
    assert_eq!(game.clock().tick(), 1 + viso_game::MAX_IN_FLIGHT);
    assert_eq!(game.clock().overrun_ticks(), 10 - viso_game::MAX_IN_FLIGHT);
    go.send(()).unwrap();
    game.catch_up();
    assert_eq!(game.shown_tick(), 1 + viso_game::MAX_IN_FLIGHT);
    // Caught up, it gets every tick owed again.
    assert_eq!(game.frame(1.0 / 30.0), 1);
}

#[test]
fn a_stop_overtakes_what_is_queued() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, Instant};
    let bytes = module_bytes(GAME);
    let mut game = threaded(&bytes);
    let (go, wait) = mpsc::channel::<()>();
    let (started, running) = mpsc::channel::<()>();
    game.run(move |_| {
        started.send(()).unwrap();
        let _ = wait.recv();
    });
    // A stop before the sim thread takes the first message would skip it too.
    running.recv().unwrap();
    let ran = Arc::new(AtomicUsize::new(0));
    for _ in 0..50 {
        let ran = Arc::clone(&ran);
        game.run(move |_| {
            std::thread::sleep(Duration::from_millis(20));
            ran.fetch_add(1, Ordering::Relaxed);
        });
    }
    let stopping = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(50));
        go.send(()).unwrap();
    });
    let at = Instant::now();
    game.stop();
    stopping.join().unwrap();
    assert!(
        at.elapsed() < Duration::from_millis(500),
        "{:?}",
        at.elapsed()
    );
    assert_eq!(ran.load(Ordering::Relaxed), 0, "nothing queued ran");
}

#[test]
fn a_profile_begun_again_takes_none_of_the_last_ones_ticks() {
    let bytes = module_bytes(GAME);
    let mut game = threaded(&bytes);
    game.set_profiling(true);
    game.frame_caught_up(1.0 / 30.0);
    assert!(!game.take_profile().ticks.is_empty());
    // Ticks profiled and sent back, not yet received, as the profile stops
    // and begins again.
    for _ in 0..3 {
        game.frame(1.0 / 30.0);
    }
    game.with(|_| ());
    game.set_profiling(false);
    game.set_profiling(true);
    game.frame_caught_up(1.0 / 30.0);
    let profile = game.take_profile();
    assert!(!profile.ticks.is_empty());
    for tick in &profile.ticks {
        for span in &tick.spans {
            assert!((span.name as usize) < profile.names.len(), "{span:?}");
        }
    }
}
