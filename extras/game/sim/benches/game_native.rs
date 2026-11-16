//! Bytecode against native lowering of System IR: one fixed tick
//! of the differential test's games (`tests/native/*.vs`), each run by the
//! scheduler interpreting its bytecode and running its systems lowered to
//! Rust (`tests/native/*.rs`). `crowd` is bytecode-bound; `colony` spends
//! much of a tick in natives, the world and physics.
//!
//! Run release (`cargo bench -p viso-dsl --bench game_native`); criterion
//! defaults to a release profile. Debug timing is not a perf result.

use std::rc::Rc;

use criterion::{Criterion, criterion_group, criterion_main};
use viso_behavior::aot::NativeCode;
use viso_behavior::{Budget, Vm};
use viso_dsl::frontend::{Origin, compile_file_for};
use viso_dsl::hir::{Determinism, TargetProfile};
use viso_game::Scheduler;

#[rustfmt::skip]
#[path = "../tests/native/colony.rs"]
mod colony;
#[rustfmt::skip]
#[path = "../tests/native/colony_values.rs"]
mod colony_values;
#[rustfmt::skip]
#[path = "../tests/native/crowd.rs"]
mod crowd;
#[rustfmt::skip]
#[path = "../tests/native/crowd_values.rs"]
mod crowd_values;

fn game(source: &str, native: Option<&'static NativeCode>) -> Scheduler {
    let origin = Origin {
        package: "app".to_owned(),
        module: vec!["main".to_owned()],
        language: None,
        ..Default::default()
    };
    let profile = TargetProfile {
        determinism: Determinism::CrossPlatform,
        ..TargetProfile::default()
    };
    let compiled = compile_file_for(source, &origin, viso_game::natives(), profile);
    let errors: Vec<_> = compiled.errors().collect();
    assert!(errors.is_empty(), "{errors:#?}");
    let module = Rc::new(compiled.behavior.bytecode().expect("verified bytecode"));
    let budget = Budget {
        instructions: 1 << 40,
        memory: 1 << 32,
        depth: 256,
        native_calls: u32::MAX,
    };
    let mut vm = Vm::new(module, budget);
    vm.link(&viso_game::natives(), &[]).expect("link");
    if let Some(code) = native {
        vm.install_native(code).expect("the lowered build");
    }
    let mut game = Scheduler::with_seed(vm, 9).expect("a started game");
    game.step(30);
    game
}

fn step(c: &mut Criterion) {
    // Each game's typed lowering and its lowering with every register a
    // `Value`.
    type Builds = [&'static NativeCode; 2];
    let games: [(&str, &str, Builds); 2] = [
        (
            "crowd",
            include_str!("../tests/native/crowd.vs"),
            [&crowd::NATIVE, &crowd_values::NATIVE],
        ),
        (
            "colony",
            include_str!("../tests/native/colony.vs"),
            [&colony::NATIVE, &colony_values::NATIVE],
        ),
    ];
    let mut group = c.benchmark_group("game_native");
    for (name, source, [typed, values]) in games {
        // All run to the same hash, so the timing compares equal work.
        let mut a = game(source, None);
        a.step(100);
        for code in [typed, values] {
            let mut b = game(source, Some(code));
            b.step(100);
            assert_eq!(a.snapshot().hash(), b.snapshot().hash(), "{name}");
        }
        let modes = [
            ("bytecode", None),
            ("values", Some(values)),
            ("native", Some(typed)),
        ];
        for (mode, native) in modes {
            let mut game = game(source, native);
            group.bench_function(format!("{name}/{mode}"), |b| b.iter(|| game.step(1)));
        }
    }
    group.finish();
}

criterion_group!(benches, step);
criterion_main!(benches);
