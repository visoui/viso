//! Building scenes: a `.vs` start building a scene of `n` static boxes one
//! call at a time, and compiling a module whose scene constants each
//! include the one before twice, ten deep.
//!
//! Run release (`cargo bench -p viso-game --bench game_scene`).

use std::rc::Rc;
use std::time::Instant;

use viso_behavior::{Budget, Vm};
use viso_dsl::frontend::{Origin, compile_file_in};
use viso_game::Scheduler;

fn origin() -> Origin {
    Origin {
        package: "app".to_owned(),
        module: vec!["main".to_owned()],
        language: None,
        ..Default::default()
    }
}

/// A start building `n` boxes into one scene and spawning it.
fn built(n: u32) -> String {
    format!(
        r#"
import viso::game::{{Startup, GameStart}};
import viso::game::scene::Scene;
import viso::math::Vec3F32;

system Setup implements Startup {{
    state spawned = 0;
    action startup(cx: GameStart) {{
        let mut s = Scene::new();
        for i in 0..{n} {{
            let x = (i % 100) as F32;
            let z = (i / 100) as F32;
            s = s.static_box(Vec3F32::new(x, 0.5f32, z), Vec3F32::new(0.5f32, 0.5f32, 0.5f32));
        }}
        spawned = cx.spawn_scene(s);
    }}
}}
"#
    )
}

/// Ten scene constants, each the one before twice and a box.
fn nested(depth: u32) -> String {
    let mut source = String::from(
        "import viso::game::scene::Scene;\nimport viso::math::Vec3F32;\n\
         const C0: Scene = Scene::new()\
         .static_box(Vec3F32::new(0.0f32, 0.5f32, 0.0f32), Vec3F32::new(0.5f32, 0.5f32, 0.5f32));\n",
    );
    for i in 1..=depth {
        source.push_str(&format!(
            "const C{i}: Scene = Scene::new().include(C{p}).include(C{p})\
             .static_box(Vec3F32::new({i}.0f32, 0.5f32, 0.0f32), Vec3F32::new(0.5f32, 0.5f32, 0.5f32));\n",
            p = i - 1
        ));
    }
    source.push_str(
        "import viso::game::{Startup, GameStart};\n\
         system Setup implements Startup { action startup(cx: GameStart) {} }\n",
    );
    source
}

fn start(source: &str) -> f64 {
    let compiled = compile_file_in(source, &origin(), viso_game::natives());
    let errors: Vec<_> = compiled.errors().collect();
    assert!(errors.is_empty(), "{errors:#?}");
    let module = compiled.behavior.bytecode().expect("bytecode");
    let budget = Budget {
        instructions: 1 << 40,
        memory: 1 << 32,
        native_calls: u32::MAX,
        ..Budget::default()
    };
    let mut vm = Vm::new(Rc::new(module), budget);
    vm.link(&viso_game::natives(), &[]).expect("link");
    let at = Instant::now();
    let game = Scheduler::new(vm).expect("a game");
    let ms = at.elapsed().as_secs_f64() * 1e3;
    assert!(game.faults().is_empty(), "{:#?}", game.faults());
    ms
}

fn main() {
    for n in [1000, 4000, 16000] {
        let ms = (0..3).map(|_| start(&built(n))).fold(f64::MAX, f64::min);
        println!("start building {n:>5} boxes: {ms:8.2} ms");
    }
    for depth in [6, 8, 10] {
        let source = nested(depth);
        let ms = (0..3)
            .map(|_| {
                let at = Instant::now();
                let compiled = compile_file_in(&source, &origin(), viso_game::natives());
                assert!(compiled.errors().next().is_none());
                at.elapsed().as_secs_f64() * 1e3
            })
            .fold(f64::MAX, f64::min);
        println!("compile {depth:>2} nested scene constants: {ms:8.2} ms");
    }
}
