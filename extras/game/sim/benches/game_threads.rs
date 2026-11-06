//! What splitting a game across threads costs each tick: the simulation
//! side's `publish` (the revision shared, the states encoded again only for
//! systems whose states changed, the commands encoded) against the tick
//! itself, and the presentation side's `show` of the published tick. The
//! states' gate is 5% of the tick.
//!
//! Run release (`cargo bench -p viso-game --bench game_threads`).

use std::rc::Rc;
use std::time::{Duration, Instant};

use criterion::{Criterion, criterion_group, criterion_main};
use viso_behavior::{Budget, Module, Vm};
use viso_dsl::frontend::{Origin, compile_file_for};
use viso_dsl::hir::{Determinism, TargetProfile};
use viso_game::{Publishing, Scheduler};

fn module(source: &str) -> Rc<Module> {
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
    Rc::new(compiled.behavior.bytecode().expect("verified bytecode"))
}

fn vm(module: &Rc<Module>) -> Vm {
    let budget = Budget {
        instructions: 1 << 40,
        memory: 1 << 32,
        depth: 256,
        native_calls: u32::MAX,
    };
    let mut vm = Vm::new(module.clone(), budget);
    vm.link(&viso_game::natives(), &[]).expect("link");
    vm
}

fn threads(c: &mut Criterion) {
    let games = [
        ("crowd", include_str!("../tests/native/crowd.vs")),
        ("colony", include_str!("../tests/native/colony.vs")),
        ("herd_query", include_str!("../tests/native/herd_query.vs")),
    ];
    let mut group = c.benchmark_group("game_threads");
    group.sample_size(20);
    for (name, source) in games {
        let module = module(source);
        let mut sim = {
            let mut vm = vm(&module);
            vm.services_mut().insert(Publishing);
            Scheduler::with_seed(vm, 9).expect("starts")
        };
        let mut presenter = Scheduler::presenter(vm(&module)).expect("a presenter");
        sim.step(30);
        presenter.show(&sim.publish());
        group.bench_function(format!("{name}/tick"), |b| b.iter(|| sim.step(1)));
        group.bench_function(format!("{name}/publish"), |b| {
            b.iter_custom(|n| {
                let mut spent = Duration::ZERO;
                for _ in 0..n {
                    sim.step(1);
                    let at = Instant::now();
                    let published = sim.publish();
                    spent += at.elapsed();
                    drop(published);
                }
                spent
            })
        });
        group.bench_function(format!("{name}/show"), |b| {
            b.iter_custom(|n| {
                let mut spent = Duration::ZERO;
                for _ in 0..n {
                    sim.step(1);
                    let published = sim.publish();
                    let at = Instant::now();
                    presenter.show(&published);
                    spent += at.elapsed();
                }
                spent
            })
        });
    }
    group.finish();
}

criterion_group!(benches, threads);
criterion_main!(benches);
