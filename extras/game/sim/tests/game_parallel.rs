//! `.vs` systems' fixed hooks run in batches on the workers: hooks whose
//! access sets do not meet run at once, each over a fork of the world, and
//! the game comes out as it does on one thread — the world, the states, the
//! faults — however many threads run it.

use std::rc::Rc;

use viso_behavior::{Budget, Module, Vm};
use viso_dsl::frontend::{Origin, compile_file_for};
use viso_dsl::hir::TargetProfile;
use viso_game::Scheduler;

const SOURCE: &str = r#"
import viso::game::{Startup, GameStart, FixedUpdate, FixedFrame}

@derive(Component)
record A { x: F32 }

@derive(Component)
record B { x: F32; n: I64 }

@derive(Component)
record C { x: F32 }

@derive(Component)
record Tally { n: I64 }

@derive(Event)
record Ping { n: I64 }

export system Seed implements Startup {
    action startup(cx: GameStart) {
        for i in 0..3000 {
            let id = cx.world.create()
            cx.world.set(id, A { x: i as F32 })
            if i % 2 == 0 {
                cx.world.set(id, B { x: 0.0f32, n: i })
            }
            if i % 3 == 0 {
                cx.world.set(id, C { x: 1.0f32 })
            }
        }
    }
}

export system MoveA implements FixedUpdate {
    state ticks = 0

    action fixed_update(frame: FixedFrame) {
        ticks += 1
        frame.world.query::<A>().update(|a| A { x: a.x + 1.0f32 })
        frame.world.emit(Ping { n: ticks })
    }
}

export system MoveB implements FixedUpdate {
    state sum = 0

    action fixed_update(frame: FixedFrame) {
        let world = frame.world
        for (id, b) in world.query::<B>() {
            world.set(id, B { x: b.x + 0.5f32, n: b.n + 1 })
            sum += b.n % 7
        }
    }
}

export system MoveC implements FixedUpdate {
    state t = 0

    action fixed_update(frame: FixedFrame) {
        t += 1
        frame.world.query::<C>().update(|c| C { x: c.x * 1.5f32 })
        if frame.tick() % 5 == 3 {
            let xs = [1, 2]
            t += xs[t]
        }
    }
}

export system Count implements FixedUpdate {
    state seen = 0
    state tallied = 0

    action fixed_update(frame: FixedFrame) {
        let world = frame.world
        for p in world.events::<Ping>() {
            seen += p.n
        }
        for (id, a) in world.query::<A>() {
            let n = a.x as I64
            if n % 97 == 0 && !world.has::<Tally>(id) {
                world.set(id, Tally { n: n })
                tallied += 1
            }
        }
    }
}

@every(2)
export system Slow implements FixedUpdate {
    state k = 0

    action fixed_update(frame: FixedFrame) {
        k += frame.tick()
    }
}
"#;

fn module(source: &str) -> Rc<Module> {
    let origin = Origin {
        package: "app".to_owned(),
        module: vec!["main".to_owned()],
        language: None,
        ..Default::default()
    };
    let compiled = compile_file_for(
        source,
        &origin,
        viso_game::natives(),
        TargetProfile::default(),
    );
    let errors: Vec<_> = compiled.errors().collect();
    assert!(errors.is_empty(), "{errors:#?}");
    Rc::new(compiled.behavior.bytecode().expect("verified bytecode"))
}

/// Each tick's snapshot hash and the hooks it ran beside, then every fault
/// as its system, tick and code.
type Run = (Vec<(u64, u64)>, Vec<(usize, u64, &'static str)>);

/// `source` run `ticks` ticks on `threads` threads.
fn run(source: &str, threads: usize, ticks: usize) -> Run {
    let budget = Budget {
        native_calls: 1 << 20,
        ..Budget::default()
    };
    let mut vm = Vm::new(module(source), budget);
    vm.link(&viso_game::natives(), &[]).expect("link");
    let mut game = Scheduler::new(vm).expect("start");
    game.set_threads(threads);
    let hashes = (0..ticks)
        .map(|_| {
            game.step(1);
            (game.snapshot().hash(), game.counters().hooks_beside)
        })
        .collect();
    let faults = game
        .faults()
        .iter()
        .map(|f| (f.system, f.tick, f.code))
        .collect();
    (hashes, faults)
}

#[test]
fn hooks_run_beside_come_out_as_they_do_one_after_another() {
    let (serial, faults) = run(SOURCE, 1, 12);
    assert!(
        serial.iter().all(|&(_, beside)| beside == 0),
        "one thread runs them here"
    );
    assert!(!faults.is_empty(), "MoveC faults");
    let hashes = |r: &[(u64, u64)]| r.iter().map(|&(h, _)| h).collect::<Vec<_>>();
    for threads in [2, 4] {
        let (run, run_faults) = run(SOURCE, threads, 12);
        assert_eq!(hashes(&run), hashes(&serial), "{threads} threads");
        assert_eq!(run_faults, faults, "{threads} threads");
        // MoveA, MoveB and MoveC at once, with Slow on the ticks it runs,
        // then Count alone: it reads what MoveA writes.
        assert_eq!(run[0].1, 4, "{run:?}");
        assert!(run.iter().all(|&(_, b)| b >= 3), "{run:?}");
    }
}

/// A hook whose `update` has the pages to spread over the workers runs
/// alone once it has: its pages on all of them, the others batched.
#[test]
fn a_hook_spreading_its_update_leaves_the_batches() {
    let source = SOURCE.replace("0..3000", "0..10000");
    let (serial, faults) = run(&source, 1, 6);
    let (run, run_faults) = run(&source, 4, 6);
    let hashes = |r: &[(u64, u64)]| r.iter().map(|&(h, _)| h).collect::<Vec<_>>();
    assert_eq!(hashes(&run), hashes(&serial));
    assert_eq!(run_faults, faults);
    // Every hook but Count batched on the first tick; then the updates with
    // the pages to spread, MoveA's and MoveC's, run alone.
    assert_eq!(run[0].1, 4, "{run:?}");
    assert!(run[2..].iter().all(|&(_, b)| b < 3), "{run:?}");
}

/// Each tick's counters and the systems its profile timed, `source` run
/// `ticks` ticks on `threads` threads, profiled.
fn counted(source: &str, threads: usize, ticks: usize) -> Vec<(String, Vec<String>)> {
    let budget = Budget {
        native_calls: 1 << 20,
        ..Budget::default()
    };
    let mut vm = Vm::new(module(source), budget);
    vm.link(&viso_game::natives(), &[]).expect("link");
    let mut game = Scheduler::new(vm).expect("start");
    game.set_threads(threads);
    game.set_profiling(true);
    (0..ticks)
        .map(|_| {
            game.step(1);
            let c = game.counters();
            let counts = format!(
                "fuel {} written {} tables {} moves {} dropped {}",
                c.tick_fuel, c.pages.written, c.tables, c.region_moves, c.contacts_dropped
            );
            let mut systems: Vec<String> = game.system_us().into_iter().map(|(n, _)| n).collect();
            systems.sort();
            (counts, systems)
        })
        .collect()
}

#[test]
fn the_counters_and_the_profile_are_the_same_on_any_number_of_threads() {
    let serial = counted(SOURCE, 1, 8);
    for threads in [2, 4] {
        assert_eq!(counted(SOURCE, threads, 8), serial, "{threads} threads");
    }
}

/// `ReadA` reads what `WriteA` writes and `ReadC` what `WriteC` writes, in
/// the order `WriteA`, `ReadA`, `WriteC`, `ReadC`: a batch takes `WriteC`
/// past `ReadA` and a second takes `ReadA` and `ReadC`.
const PASSING: &str = r#"
import viso::game::{Startup, GameStart, FixedUpdate, FixedFrame}

@derive(Component)
record A { x: F32 }

@derive(Component)
record C { x: F32 }

@derive(Component)
record SeenA { n: I64 }

@derive(Component)
record SeenC { n: I64 }

export system Seed implements Startup {
    action startup(cx: GameStart) {
        for i in 0..200 {
            let id = cx.world.create()
            cx.world.set(id, A { x: i as F32 })
            cx.world.set(id, C { x: i as F32 })
            cx.world.set(id, SeenA { n: 0 })
            cx.world.set(id, SeenC { n: 0 })
        }
    }
}

export system WriteA implements FixedUpdate {
    action fixed_update(frame: FixedFrame) {
        frame.world.query::<A>().update(|a| A { x: a.x + 1.0f32 })
    }
}

export system ReadA implements FixedUpdate {
    state t = 0

    action fixed_update(frame: FixedFrame) {
        t += 1
        for (id, (a, s)) in frame.world.query::<(A, SeenA)>() {
            frame.world.set(id, SeenA { n: s.n + (a.x as I64) % 3 })
        }
        if t % 4 == 1 {
            let xs = [1, 2]
            t += xs[t]
        }
    }
}

export system WriteC implements FixedUpdate {
    state t = 0

    action fixed_update(frame: FixedFrame) {
        t += 1
        frame.world.query::<C>().update(|c| C { x: c.x * 0.5f32 + 1.0f32 })
        if t % 4 == 1 {
            let xs = [1, 2]
            t += xs[t + 1]
        }
    }
}

export system ReadC implements FixedUpdate {
    action fixed_update(frame: FixedFrame) {
        for (id, (c, s)) in frame.world.query::<(C, SeenC)>() {
            frame.world.set(id, SeenC { n: s.n + (c.x as I64) % 5 })
        }
    }
}
"#;

#[test]
fn a_batch_takes_a_hook_past_one_it_does_not_meet() {
    let (serial, faults) = run(PASSING, 1, 9);
    assert!(faults.len() >= 4, "both fault: {faults:?}");
    let hashes = |r: &[(u64, u64)]| r.iter().map(|&(h, _)| h).collect::<Vec<_>>();
    for threads in [2, 4] {
        let (run, run_faults) = run(PASSING, threads, 9);
        assert_eq!(hashes(&run), hashes(&serial), "{threads} threads");
        assert_eq!(run_faults, faults, "{threads} threads");
        // `WriteA` with `WriteC`, then `ReadA` with `ReadC`.
        assert!(run.iter().all(|&(_, b)| b == 4), "{run:?}");
    }
}
