//! Spawn cost: a start spawning 10,000 Kit prefabs through `cx.spawn`,
//! against the same start building the bundles and spawning none (the VM's
//! share), and 10,000 rows of the same components spawned from Rust.
//!
//! Run release (`cargo bench -p viso-game --bench game_spawn`).

use std::rc::Rc;

use criterion::{BatchSize, Criterion, criterion_group, criterion_main};
use viso_behavior::{Budget, Module, Vm};
use viso_dsl::frontend::{Origin, compile_file_in};
use viso_game::Scheduler;

const COUNT: i64 = 10_000;

fn source(spawn: bool) -> String {
    let spawn = if spawn { "cx.spawn(b);" } else { "" };
    format!(
        r#"
import viso::game::{{Startup, GameStart, Bundle}};
import viso::game::kit::Prefab;
import viso::math::Vec3F32;

export system Level implements Startup {{
    action startup(cx: GameStart) {{
        for i in 0..{COUNT} {{
            let at = Vec3F32::new((i % 100) as F32, 1.0f32, (i / 100) as F32);
            let b = Bundle::prefab(Prefab::villager).at(at);
            {spawn}
        }}
    }}
}}
"#
    )
}

fn module(source: &str) -> Rc<Module> {
    let origin = Origin {
        package: "app".to_owned(),
        module: vec!["main".to_owned()],
        language: None,
        ..Default::default()
    };
    let compiled = compile_file_in(source, &origin, viso_game::natives());
    let errors: Vec<_> = compiled.errors().collect();
    assert!(errors.is_empty(), "{errors:#?}");
    let module = compiled.behavior.bytecode().expect("verified bytecode");
    Rc::new(module.with_tick_rate(60).expect("a tick rate"))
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

fn bench(c: &mut Criterion) {
    let spawning = module(&source(true));
    let building = module(&source(false));
    let game = Scheduler::new(vm(&spawning)).expect("a game");
    assert_eq!(game.world().entities().len(), COUNT as usize);
    drop(game);
    c.bench_function("spawn/prefab_10k", |b| {
        b.iter_batched(
            || vm(&spawning),
            |vm| Scheduler::new(vm).expect("a game"),
            BatchSize::LargeInput,
        )
    });
    c.bench_function("spawn/bundles_only_10k", |b| {
        b.iter_batched(
            || vm(&building),
            |vm| Scheduler::new(vm).expect("a game"),
            BatchSize::LargeInput,
        )
    });
}

criterion_group!(benches, bench);
criterion_main!(benches);
