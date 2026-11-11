//! A dedicated server: `cargo run --example dedicated -- game.vs [players]
//! [address]` compiles the `.vs` game headless as a `net = "server"` build
//! and serves it at its tick rate, on `0.0.0.0:27910` unless given.

use std::rc::Rc;
use std::time::{Duration, Instant};

use viso_behavior::{Budget, NetModel, Vm};
use viso_dsl::frontend::{Origin, compile_file_for};
use viso_dsl::hir::{Determinism, TargetProfile};
use viso_game::{Scheduler, ServerConfig, ServerSession};
use viso_game_server::GameServer;

fn main() {
    let mut args = std::env::args().skip(1);
    let Some(path) = args.next() else {
        eprintln!("usage: dedicated <game.vs> [players] [address]");
        std::process::exit(2);
    };
    let players: u32 = args
        .next()
        .map_or(2, |p| p.parse().expect("a player count"));
    let addr = args.next().unwrap_or_else(|| "0.0.0.0:27910".to_owned());
    let source = std::fs::read_to_string(&path).expect("the game's source");
    let origin = Origin {
        package: "app".to_owned(),
        module: vec!["main".to_owned()],
        language: None,
        ..Default::default()
    };
    let profile = TargetProfile {
        determinism: Determinism::CrossPlatform,
        net: NetModel::Server,
        ..TargetProfile::default()
    };
    let compiled = compile_file_for(&source, &origin, viso_game::natives(), profile);
    let errors: Vec<_> = compiled.errors().collect();
    if !errors.is_empty() {
        eprintln!("{errors:#?}");
        std::process::exit(1);
    }
    let module = Rc::new(compiled.behavior.bytecode().expect("verified bytecode"));
    let mut vm = Vm::new(module, Budget::default());
    vm.link(&viso_game::natives(), &[]).expect("link");
    let game = Scheduler::with_seed(vm, 0).expect("a started game");
    let session = ServerSession::new(game, ServerConfig::new(players)).expect("a server");
    let mut server = GameServer::bind(&addr, session).expect("a socket");
    eprintln!(
        "serving {path} for {players} players on {addr} (build {:016x})",
        server.session().game().build()
    );
    let mut report = Instant::now();
    server
        .serve(|s| {
            if report.elapsed() > Duration::from_secs(10) {
                report = Instant::now();
                eprintln!(
                    "tick {} seated {:?} {:?}",
                    s.session().tick(),
                    s.seated().collect::<Vec<_>>(),
                    s.stats()
                );
            }
            false
        })
        .expect("serving");
}
