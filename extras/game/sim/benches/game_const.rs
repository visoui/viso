//! A `const` read in a hot loop: one fixed tick of a system reading a
//! constant 1000 times, against the same loop reading a local bound once.
//! `literal` is a number, `arith` arithmetic over numbers, `native` a
//! value built by `@const` natives.
//!
//! Run release (`cargo bench -p viso-game --bench game_const`).

use std::rc::Rc;

use criterion::{Criterion, criterion_group, criterion_main};
use viso_behavior::{Budget, Vm};
use viso_dsl::frontend::{Origin, compile_file_for};
use viso_dsl::hir::TargetProfile;
use viso_game::Scheduler;

fn game(decl: &str, ty: &str, hoist: bool) -> Scheduler {
    let body = if hoist {
        "let c = C; for i in 0..1000 { let v = c; n += 1 }"
    } else {
        "for i in 0..1000 { let v = C; n += 1 }"
    };
    let source = format!(
        r#"
import viso::game::{{FixedUpdate, FixedFrame, SpawnDesc}};

const C: {ty} = {decl};

system Read implements FixedUpdate {{
    state n = 0;
    action fixed_update(frame: FixedFrame) {{ {body} }}
}}
"#
    );
    let origin = Origin {
        package: "app".to_owned(),
        module: vec!["main".to_owned()],
        language: None,
        ..Default::default()
    };
    let compiled = compile_file_for(
        &source,
        &origin,
        viso_game::natives(),
        TargetProfile::default(),
    );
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
    Scheduler::new(vm).expect("a started game")
}

fn read(c: &mut Criterion) {
    let mut group = c.benchmark_group("game_const");
    for (name, ty, decl) in [
        ("literal", "F64", "1.5"),
        ("arith", "F64", "1.5 * 2.0 + 0.25 * 4.0 - 1.0"),
        ("native", "SpawnDesc", "SpawnDesc::player()"),
    ] {
        for (mode, hoist) in [("read", false), ("local", true)] {
            let mut game = game(decl, ty, hoist);
            game.step(1);
            assert!(game.faults().is_empty(), "{:#?}", game.faults());
            group.bench_function(format!("{name}/{mode}"), |b| b.iter(|| game.step(1)));
        }
    }
    group.finish();
}

criterion_group!(benches, read);
criterion_main!(benches);
