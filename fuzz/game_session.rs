//! The rollback session the `game_packet` target feeds its inputs to, and
//! the seeds of its corpus come from: `game.vs` built for rollback play.

use std::rc::Rc;

use viso_behavior::{Budget, Module, NetModel, Vm};
use viso_dsl::frontend::{Origin, compile_file_for};
use viso_dsl::hir::{Determinism, TargetProfile};
use viso_game::{RollbackSession, Scheduler, SessionConfig};

/// `game.vs`, compiled as a build that sets `[simulation] net = "rollback"`.
pub fn module() -> Rc<Module> {
    let origin = Origin {
        package: "fuzz".to_owned(),
        module: vec!["game".to_owned()],
        ..Default::default()
    };
    let profile = TargetProfile {
        determinism: Determinism::CrossPlatform,
        net: NetModel::Rollback,
        ..TargetProfile::default()
    };
    let compiled = compile_file_for(
        include_str!("game.vs"),
        &origin,
        viso_game::natives(),
        profile,
    );
    let errors: Vec<_> = compiled.errors().collect();
    assert!(errors.is_empty(), "{errors:#?}");
    Rc::new(compiled.behavior.bytecode().expect("verified bytecode"))
}

/// Player `local`'s peer of a two-player session over `module`, seeded 1.
pub fn session(module: &Rc<Module>, local: u32) -> RollbackSession {
    let mut vm = Vm::new(module.clone(), Budget::default());
    vm.link(&viso_game::natives(), &[]).expect("link");
    let game = Scheduler::with_seed(vm, 1).expect("a started game");
    RollbackSession::new(game, SessionConfig::new(2, local)).expect("a session")
}
