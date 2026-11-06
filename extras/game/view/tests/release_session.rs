//! A release view's game: the module shipped without bytecode and the
//! systems compiled to Rust beside it, which the game session installs in
//! the VM of each side of the simulation thread it runs on.

use std::rc::Rc;

use viso_behavior::Module;
use viso_dsl::frontend::{Origin, compile_file_for};
use viso_dsl::hir::{Determinism, TargetProfile};

#[rustfmt::skip]
#[path = "../../sim/tests/native/crowd.rs"]
mod crowd;

/// A crowd of 128 agents a single system steps every tick.
const CROWD: &str = include_str!("../../sim/tests/native/crowd.vs");

fn compiled(source: &str) -> Rc<Module> {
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

/// What a release view starts: its module without bytecode and the module
/// compiled to Rust, which the game session installs in its own VM; without
/// that code the shipped systems have nothing to run.
#[test]
fn a_release_game_session_runs_the_shipped_module_on_its_native_code() {
    use viso_game_view::GameSession;

    let module = compiled(CROWD);
    let shipped: &'static [u8] = Vec::leak(module.compiled().encode());
    let shipped = Rc::new(Module::decode_static(shipped).expect("the compiled module loads"));
    let mut bytecode = GameSession::start(module, None).expect("starts");
    let mut native = GameSession::start(shipped.clone(), Some(&crowd::NATIVE)).expect("starts");
    assert!(
        native.on_thread(),
        "a release session runs on its own thread"
    );
    let step = |game: &mut GameSession| {
        game.with(|game| {
            game.step(1);
            game.snapshot().hash()
        })
    };
    for tick in 0..60 {
        assert_eq!(step(&mut bytecode), step(&mut native), "tick {tick}");
    }
    assert!(native.with(|game| game.take_faults()).is_empty());

    let ran = GameSession::start(shipped, None).map(|mut game| {
        game.with(|game| {
            game.step(1);
            game.take_faults()
        })
    });
    assert!(
        !matches!(ran, Ok(faults) if faults.is_empty()),
        "no code to run"
    );
}
