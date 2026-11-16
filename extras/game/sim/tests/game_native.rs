//! Release native lowering of System IR: a game's systems lowered
//! from bytecode to Rust, compiled with this test, and run by the same
//! scheduler. The lowered modules are checked in (`native/*.rs`, from
//! `native/*.vs`) and must be what the lowering writes today (`BLESS=1`
//! rewrites them); the differential tests then run one input tape under
//! bytecode and under the compiled code and compare every tick's snapshot
//! hash and every fault. `benches/game_native.rs` times both.

use std::rc::Rc;

use viso_behavior::aot::{NativeCode, Typing, lower_systems, lower_systems_as};
use viso_behavior::{Budget, Module, Vm};
use viso_dsl::frontend::{Origin, compile_file_for};
use viso_dsl::hir::{Determinism, TargetProfile};
use viso_game::{InputTape, Scheduler};

#[rustfmt::skip]
#[path = "native/colony.rs"]
mod colony;
#[rustfmt::skip]
#[path = "native/colony_values.rs"]
mod colony_values;
#[rustfmt::skip]
#[path = "native/crowd.rs"]
mod crowd;
#[rustfmt::skip]
#[path = "native/crowd_values.rs"]
mod crowd_values;
#[rustfmt::skip]
#[path = "native/herd.rs"]
#[allow(dead_code)]
mod herd;
#[rustfmt::skip]
#[path = "native/herd_for.rs"]
mod herd_for;
#[rustfmt::skip]
#[path = "native/herd_query.rs"]
mod herd_query;
#[rustfmt::skip]
#[path = "native/herd_wrap.rs"]
mod herd_wrap;
#[rustfmt::skip]
#[path = "native/herd_cursor.rs"]
#[allow(dead_code)]
mod herd_cursor;
#[rustfmt::skip]
#[path = "native/spin_query.rs"]
mod spin_query;

/// A game of seven systems exercising the instruction set: integer and float
/// arithmetic, casts, records and enums with matches, lists, field and
/// element writes, closures, strings, natives, world commands, collisions,
/// a fault every 97 ticks, and a crowd of 32 agents updated every tick.
pub const COLONY: &str = include_str!("native/colony.vs");

fn origin() -> Origin {
    Origin {
        package: "app".to_owned(),
        module: vec!["main".to_owned()],
        language: None,
        ..Default::default()
    }
}

/// A crowd of 128 agents a single system steps every tick: bytecode-bound.
pub const CROWD: &str = include_str!("native/crowd.vs");

/// 100k entities a system moves by their velocity every tick, through
/// component reads and writes: what `benches/game_ecs.rs` times.
pub const HERD: &str = include_str!("native/herd.vs");

/// The herd moved by `query.update`, its closure a column kernel.
pub const HERD_QUERY: &str = include_str!("native/herd_query.vs");

/// The herd moved by a `for` over the query that sets each row's `Pos`:
/// lowered as the query's update.
pub const HERD_FOR: &str = include_str!("native/herd_for.vs");

/// The herd moved by a `for` whose body branches and calls: a kernel selecting
/// between the arms.
pub const HERD_WRAP: &str = include_str!("native/herd_wrap.vs");

/// The herd moved by a `for` that may `break`, which no kernel runs: a cursor
/// over the query's columns.
pub const HERD_CURSOR: &str = include_str!("native/herd_cursor.vs");

/// Column kernels over every kind of lane: vectors, a capture, selects,
/// integer arithmetic that overflows after a dozen ticks, casts and math.
pub const SPIN_QUERY: &str = include_str!("native/spin_query.vs");

pub fn colony() -> Rc<Module> {
    compiled(COLONY)
}

fn compiled(source: &str) -> Rc<Module> {
    let profile = TargetProfile {
        determinism: Determinism::CrossPlatform,
        ..TargetProfile::default()
    };
    let compiled = compile_file_for(source, &origin(), viso_game::natives(), profile);
    let errors: Vec<_> = compiled.errors().collect();
    assert!(errors.is_empty(), "{errors:#?}");
    Rc::new(compiled.behavior.bytecode().expect("verified bytecode"))
}

fn tape() -> InputTape {
    InputTape::parse(
        "5..200: axis move = (1, 0)\n30: tap jump\n120: tap jump\n200..260: axis move = (-1, 1)",
        9,
        60,
    )
    .expect("a tape")
}

fn game(module: &Rc<Module>, native: Option<&'static NativeCode>) -> Scheduler {
    let mut vm = Vm::new(module.clone(), Budget::default());
    vm.link(&viso_game::natives(), &[]).expect("link");
    if let Some(code) = native {
        let chunks = vm.install_native(code).expect("the lowered build");
        assert!(chunks > 10, "{chunks} chunks");
    }
    let mut game = Scheduler::with_seed(vm, 9).expect("a started game");
    game.play(tape()).expect("plays");
    game
}

#[test]
fn the_checked_in_lowerings_are_current() {
    for (name, source) in [
        ("colony", COLONY),
        ("crowd", CROWD),
        ("herd", HERD),
        ("herd_for", HERD_FOR),
        ("herd_query", HERD_QUERY),
        ("herd_wrap", HERD_WRAP),
        ("herd_cursor", HERD_CURSOR),
        ("spin_query", SPIN_QUERY),
    ] {
        let lowered = lower_systems(&compiled(source), "viso_behavior");
        let again = lower_systems(&compiled(source), "viso_behavior");
        assert_eq!(lowered, again, "deterministic");
        check_in(name, lowered);
    }
    // The colony and the crowd with every register a `Value`, which the
    // typed lowering must match.
    check_in(
        "colony_values",
        lower_systems_as(&colony(), "viso_behavior", Typing::Values),
    );
    check_in(
        "crowd_values",
        lower_systems_as(&compiled(CROWD), "viso_behavior", Typing::Values),
    );
}

/// Checks `lowered` against `native/{name}.rs`, or writes it there under
/// `BLESS=1`.
fn check_in(name: &str, lowered: String) {
    let path = format!("{}/tests/native/{name}.rs", env!("CARGO_MANIFEST_DIR"));
    if std::env::var_os("BLESS").is_some() {
        std::fs::write(&path, &lowered).expect("writes the lowering");
        return;
    }
    let checked_in = std::fs::read_to_string(&path).expect("reads the lowering");
    assert!(
        checked_in == lowered,
        "tests/native/{name}.rs is stale: rerun with BLESS=1"
    );
}

/// The colony's two lowerings: typed registers, and every register a `Value`.
const COLONY_BUILDS: [&NativeCode; 2] = [&colony::NATIVE, &colony_values::NATIVE];

#[test]
fn a_query_update_runs_its_kernel_the_same_from_the_lowered_build() {
    let module = compiled(HERD_QUERY);
    let start = |native: bool| {
        let budget = Budget {
            native_calls: u32::MAX,
            instructions: 1 << 32,
            ..Budget::default()
        };
        let mut vm = Vm::new(module.clone(), budget);
        vm.link(&viso_game::natives(), &[]).expect("link");
        if native {
            vm.install_native(&herd_query::NATIVE)
                .expect("the lowered build");
        }
        Scheduler::with_seed(vm, 1).expect("a started game")
    };
    let (mut bytecode, mut native) = (start(false), start(true));
    for tick in 0..3 {
        bytecode.step(1);
        native.step(1);
        assert_eq!(
            bytecode.snapshot().hash(),
            native.snapshot().hash(),
            "tick {tick}"
        );
    }
    assert!(bytecode.faults().is_empty() && native.faults().is_empty());
}

#[test]
fn a_row_loop_runs_as_its_querys_update_from_both_builds() {
    let start = |source: &str, native: Option<&'static viso_behavior::aot::NativeCode>| {
        let module = compiled(source);
        let budget = Budget {
            native_calls: u32::MAX,
            instructions: 1 << 32,
            ..Budget::default()
        };
        let mut vm = Vm::new(module, budget);
        vm.link(&viso_game::natives(), &[]).expect("link");
        if let Some(native) = native {
            vm.install_native(native).expect("the lowered build");
        }
        Scheduler::with_seed(vm, 1).expect("a started game")
    };
    // The loop's body became the one kernel, as `update`'s closure does.
    assert_eq!(compiled(HERD_FOR).kernels().len(), 1);
    assert_eq!(herd_for::NATIVE.kernels.len(), 1);
    let mut games = [
        start(HERD_FOR, None),
        start(HERD_FOR, Some(&herd_for::NATIVE)),
        start(HERD_QUERY, None),
    ];
    for tick in 0..3 {
        let hashes: Vec<_> = games
            .iter_mut()
            .map(|g| {
                g.step(1);
                g.snapshot().hash()
            })
            .collect();
        assert!(hashes.iter().all(|h| *h == hashes[0]), "tick {tick}");
    }
    assert!(games.iter().all(|g| g.faults().is_empty()));
}

#[test]
fn a_branching_row_loop_runs_as_one_kernel_from_both_builds() {
    let start = |source: &str, native: Option<&'static viso_behavior::aot::NativeCode>| {
        let budget = Budget {
            native_calls: u32::MAX,
            instructions: 1 << 32,
            ..Budget::default()
        };
        let mut vm = Vm::new(compiled(source), budget);
        vm.link(&viso_game::natives(), &[]).expect("link");
        if let Some(native) = native {
            vm.install_native(native).expect("the lowered build");
        }
        Scheduler::with_seed(vm, 1).expect("a started game")
    };
    // The arms and the function they call are one kernel's selects.
    assert_eq!(compiled(HERD_WRAP).kernels().len(), 1);
    assert_eq!(herd_wrap::NATIVE.kernels.len(), 1);
    // A loop that may `break` is a cursor's.
    assert!(compiled(HERD_CURSOR).kernels().is_empty());
    // The same loop as a cursor's: the id read beside the `set`s.
    let looped = HERD_WRAP.replace(
        "let x = p.x + v.x",
        "let x = p.x + v.x\n            let same = id == id",
    );
    assert!(compiled(&looped).kernels().is_empty());
    // An `else if` chain setting the one record in every arm.
    let chained = HERD_WRAP.replace(
        "} else {\n                frame.world.set(id, Pos { x: x, y: p.y + v.y })",
        "} else if x < 99990.0f32 {\n                frame.world.set(id, Pos { x: x, y: p.y + v.y })\n            } else {\n                frame.world.set(id, Pos { x: x, y: p.y })",
    );
    assert_ne!(chained, HERD_WRAP);
    assert_eq!(compiled(&chained).kernels().len(), 1);
    let chained_loop = chained.replace(
        "let x = p.x + v.x",
        "let x = p.x + v.x\n            let same = id == id",
    );
    // Arms setting different records: each keeps the row's other.
    let uneven = HERD_WRAP.replace(
        "frame.world.set(id, Pos { x: x, y: p.y + v.y })",
        "frame.world.set(id, Vel { x: v.x, y: 0.0f32 })",
    );
    assert_ne!(uneven, HERD_WRAP);
    assert_eq!(compiled(&uneven).kernels().len(), 1);
    let mut games = [
        start(HERD_WRAP, None),
        start(HERD_WRAP, Some(&herd_wrap::NATIVE)),
        start(&looped, None),
    ];
    // Arms that may fault: their operations take the arm's condition, so only
    // the rows taking the arm compute them.
    let wrapped = |body: &str| HERD_WRAP.replace("    x - 200000.0f32\n", &format!("    {body}\n"));
    let modulo = wrapped("((x as I32) % 1000) as F32");
    assert_ne!(modulo, HERD_WRAP);
    assert_eq!(compiled(&modulo).kernels().len(), 1);
    let modulo_loop = modulo.replace(
        "let x = p.x + v.x",
        "let x = p.x + v.x\n            let same = id == id",
    );
    // Dividing by zero in an arm no row takes faults nowhere.
    let never =
        wrapped("((x as I32) / 0) as F32").replace("x > 100000.0f32", "x > 1000000000.0f32");
    assert_eq!(compiled(&never).kernels().len(), 1);
    // A nested arm, under both conditions.
    let nested = HERD_WRAP.replace(
        "frame.world.set(id, Pos { x: wrap(x), y: p.y + v.y })",
        "if p.y > 1000000000.0f32 {\n                    frame.world.set(id, Pos { x: ((x as I32) / 0) as F32, y: p.y })\n                } else {\n                    frame.world.set(id, Pos { x: wrap(x), y: (((p.y as I32) * 3) % 7) as F32 })\n                }",
    );
    assert_ne!(nested, HERD_WRAP);
    assert_eq!(compiled(&nested).kernels().len(), 1);
    let nested_loop = nested.replace(
        "let x = p.x + v.x",
        "let x = p.x + v.x\n            let same = id == id",
    );
    let looping = |source: &str| {
        source.replace(
            "let x = p.x + v.x",
            "let x = p.x + v.x\n            let same = id == id",
        )
    };
    // An `if` with no `else`: the other rows keep their record.
    let lone = HERD_WRAP.replace(
        "} else {\n                frame.world.set(id, Pos { x: x, y: p.y + v.y })\n            }",
        "}",
    );
    assert_ne!(lone, HERD_WRAP);
    assert_eq!(compiled(&lone).kernels().len(), 1);
    // `if c { continue }`: the rest of the body is its `else`.
    let skipping = HERD_WRAP.replace(
        "if x > 100000.0f32 {\n                frame.world.set(id, Pos { x: wrap(x), y: p.y + v.y })\n            } else {\n                frame.world.set(id, Pos { x: x, y: p.y + v.y })\n            }",
        "if x > 99000.0f32 {\n                continue\n            }\n            frame.world.set(id, Pos { x: x, y: p.y + v.y })",
    );
    assert_ne!(skipping, HERD_WRAP);
    assert_eq!(compiled(&skipping).kernels().len(), 1);
    // A transcendental in an arm: `libm`'s, as the native's.
    let sine = wrapped("(viso::math::sin(x as F64) * 1000.0) as F32");
    assert_eq!(compiled(&sine).kernels().len(), 1);
    let mut guarded = [
        [start(&modulo, None), start(&modulo_loop, None)],
        [start(&nested, None), start(&nested_loop, None)],
        [start(&lone, None), start(&looping(&lone), None)],
        [start(&skipping, None), start(&looping(&skipping), None)],
        [start(&sine, None), start(&looping(&sine), None)],
        [start(&uneven, None), start(&looping(&uneven), None)],
    ];
    let mut never = start(&never, None);
    for tick in 0..4 {
        for pair in &mut guarded {
            let hashes: Vec<_> = pair
                .iter_mut()
                .map(|g| {
                    g.step(1);
                    g.snapshot().hash()
                })
                .collect();
            assert_eq!(hashes[0], hashes[1], "tick {tick}");
        }
        never.step(1);
    }
    assert!(guarded.iter().flatten().all(|g| g.faults().is_empty()));
    assert!(never.faults().is_empty(), "{:?}", never.faults());
    // An arm a row takes faults as the loop does, on the same tick.
    let taken = wrapped("((x as I32) / 0) as F32");
    assert_eq!(compiled(&taken).kernels().len(), 1);
    let taken_loop = taken.replace(
        "let x = p.x + v.x",
        "let x = p.x + v.x\n            let same = id == id",
    );
    let mut pair = [start(&taken, None), start(&taken_loop, None)];
    for tick in 0..4 {
        let faulted: Vec<bool> = pair
            .iter_mut()
            .map(|g| {
                g.step(1);
                !g.take_faults().is_empty()
            })
            .collect();
        assert_eq!(faulted[0], faulted[1], "tick {tick}");
        assert_eq!(faulted[0], tick >= 1, "tick {tick}");
        assert_eq!(
            pair[0].snapshot().hash(),
            pair[1].snapshot().hash(),
            "tick {tick}"
        );
    }
    let mut chains = [start(&chained, None), start(&chained_loop, None)];
    // Rows pass the wrap from the second tick.
    for tick in 0..4 {
        for group in [&mut games[..], &mut chains[..]] {
            let hashes: Vec<_> = group
                .iter_mut()
                .map(|g| {
                    g.step(1);
                    g.snapshot().hash()
                })
                .collect();
            assert!(hashes.iter().all(|h| *h == hashes[0]), "tick {tick}");
        }
    }
    assert!(games.iter().chain(&chains).all(|g| g.faults().is_empty()));
}

#[test]
fn every_lane_kind_and_a_kernel_fault_match_from_the_lowered_build() {
    assert_eq!(spin_query::NATIVE.kernels.len(), 2);
    let module = compiled(SPIN_QUERY);
    let start = |native: bool| {
        let budget = Budget {
            native_calls: u32::MAX,
            instructions: 1 << 32,
            ..Budget::default()
        };
        let mut vm = Vm::new(module.clone(), budget);
        vm.link(&viso_game::natives(), &[]).expect("link");
        if native {
            vm.install_native(&spin_query::NATIVE)
                .expect("the lowered build");
        }
        Scheduler::with_seed(vm, 1).expect("a started game")
    };
    let (mut bytecode, mut native) = (start(false), start(true));
    let mut faulted = 0;
    for tick in 0..20 {
        bytecode.step(1);
        native.step(1);
        assert_eq!(
            bytecode.snapshot().hash(),
            native.snapshot().hash(),
            "tick {tick}"
        );
        let (a, b) = (bytecode.take_faults(), native.take_faults());
        assert_eq!(format!("{a:?}"), format!("{b:?}"), "tick {tick}");
        faulted += a.len();
    }
    // The doubling `n` overflows on the later ticks, in the same row.
    assert!(faulted > 0);
}

#[test]
fn an_updates_pages_run_side_by_side_to_the_same_rows_and_faults() {
    // Enough rows for the pages to split into jobs; the doubling `n`
    // overflows in many pages at once, the first in row order reported.
    let source = SPIN_QUERY.replace("0..1000", "0..20000");
    let module = compiled(&source);
    let start = |threads: usize| {
        let budget = Budget {
            native_calls: u32::MAX,
            instructions: 1 << 32,
            ..Budget::default()
        };
        let mut vm = Vm::new(module.clone(), budget);
        vm.link(&viso_game::natives(), &[]).expect("link");
        let mut game = Scheduler::with_seed(vm, 1).expect("a started game");
        game.set_threads(threads);
        game
    };
    let mut games = [start(1), start(4), start(3)];
    let mut faulted = 0;
    for tick in 0..20 {
        let mut seen = Vec::new();
        for g in &mut games {
            g.step(1);
            seen.push((g.snapshot().hash(), format!("{:?}", g.take_faults())));
        }
        assert!(seen.iter().all(|s| *s == seen[0]), "tick {tick}: {seen:#?}");
        faulted += usize::from(seen[0].1 != "[]");
    }
    assert!(faulted > 0);
}

#[test]
fn a_bytecode_bound_crowd_matches_too() {
    for code in [&crowd::NATIVE, &crowd_values::NATIVE] {
        crowd_matches(code);
    }
}

fn crowd_matches(code: &'static NativeCode) {
    let module = compiled(CROWD);
    let start = |native: Option<&'static NativeCode>| {
        let mut vm = Vm::new(module.clone(), Budget::default());
        vm.link(&viso_game::natives(), &[]).expect("link");
        if let Some(code) = native {
            vm.install_native(code).expect("the lowered build");
        }
        Scheduler::with_seed(vm, 1).expect("a started game")
    };
    let (mut bytecode, mut native) = (start(None), start(Some(code)));
    for tick in 0..120 {
        bytecode.step(1);
        native.step(1);
        assert_eq!(
            bytecode.snapshot().hash(),
            native.snapshot().hash(),
            "tick {tick}"
        );
    }
    assert!(bytecode.faults().is_empty() && native.faults().is_empty());
}

#[test]
fn bytecode_and_native_code_reach_the_same_snapshot_hashes() {
    for code in COLONY_BUILDS {
        same_snapshot_hashes(code);
    }
}

fn same_snapshot_hashes(code: &'static NativeCode) {
    let module = colony();
    let mut bytecode = game(&module, None);
    let mut native = game(&module, Some(code));
    let hook = module.systems()[0].hooks[0].1;
    assert!(native.vm().is_native(hook) && !bytecode.vm().is_native(hook));
    let mut faults = 0;
    for tick in 0..400 {
        bytecode.step(1);
        native.step(1);
        assert_eq!(
            bytecode.snapshot().hash(),
            native.snapshot().hash(),
            "tick {tick}"
        );
        let (a, b) = (bytecode.take_faults(), native.take_faults());
        assert_eq!(a.len(), b.len(), "tick {tick}");
        faults += a.len();
        for (a, b) in a.iter().zip(&b) {
            assert_eq!(
                (a.system, a.tick, a.code, a.fault.kind, &a.fault.message),
                (b.system, b.tick, b.code, b.fault.kind, &b.fault.message),
                "tick {tick}"
            );
            assert_eq!(a.fault.at, b.fault.at, "tick {tick}");
        }
    }
    assert_eq!(faults, 4, "the Ledger's fault every 97 ticks");
    assert_eq!(bytecode.delivered_commands(), native.delivered_commands());
    assert!(native.delivered_commands() > 0);
}

#[test]
fn native_code_spends_the_budget_as_bytecode_does() {
    let module = colony();
    for (code, instructions) in COLONY_BUILDS
        .into_iter()
        .flat_map(|code| [50, 400, 3_000].map(|n| (code, n)))
    {
        let budget = Budget {
            instructions,
            ..Budget::default()
        };
        let run = |native: Option<&'static NativeCode>| {
            let mut game = game(&module, native);
            game.set_budget(budget);
            let mut trace = Vec::new();
            for _ in 0..60 {
                game.step(1);
                let faults = game.take_faults();
                trace.push((
                    game.snapshot().hash(),
                    faults
                        .iter()
                        .map(|f| (f.system, f.code, f.fault.at))
                        .collect::<Vec<_>>(),
                ));
            }
            trace
        };
        assert_eq!(
            run(None),
            run(Some(code)),
            "{instructions} instructions a tick"
        );
    }
}

#[test]
fn code_lowered_from_another_build_is_refused() {
    let other = lower_systems(&colony(), "viso_behavior");
    assert!(other.contains("pub static NATIVE"));
    let profile = TargetProfile::default();
    let compiled = compile_file_for(COLONY, &origin(), viso_game::natives(), profile);
    let same_binary = Rc::new(compiled.behavior.bytecode().expect("verified"));
    let mut vm = Vm::new(same_binary, Budget::default());
    let error = vm
        .install_native(&colony::NATIVE)
        .expect_err("another build");
    assert_ne!(error.expected, error.found);
}
