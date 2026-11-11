//! The tick profiler: on, each tick records its phases, its `.vs` hooks, its
//! Rust systems and their batches, each inside its tick and on the thread it
//! ran on; off, nothing is recorded, and the game reaches the same world
//! either way.

use std::rc::Rc;

use viso_behavior::{Budget, Module, Vm};
use viso_dsl::frontend::{Origin, compile_file_for};
use viso_dsl::hir::TargetProfile;
use viso_game::schedule::{FixedUpdate, Query, Startup};
use viso_game::storage::Commands;
use viso_game::{Rebuild, Scheduler, SpanKind, TickProfile};

const SOURCE: &str = r#"
import viso::game::{FixedUpdate, FixedFrame};

system Count implements FixedUpdate {
    state ticks = 0;

    action fixed_update(frame: FixedFrame) {
        ticks += 1;
    }
}
"#;

fn module() -> Rc<Module> {
    let origin = Origin {
        package: "app".to_owned(),
        module: vec!["main".to_owned()],
        language: None,
        ..Default::default()
    };
    let compiled = compile_file_for(
        SOURCE,
        &origin,
        viso_game::natives(),
        TargetProfile::default(),
    );
    let errors: Vec<_> = compiled.errors().collect();
    assert!(errors.is_empty(), "{errors:#?}");
    Rc::new(compiled.behavior.bytecode().expect("verified bytecode"))
}

viso_game::component! {
    "test::Mover",
    pub struct Mover { pub x: f32 }
}

viso_game::component! {
    "test::Spinner",
    pub struct Spinner { pub a: f32 }
}

fn spawn(cmds: &mut Commands) {
    for i in 0..64 {
        cmds.spawn(Mover { x: i as f32 });
        cmds.spawn(Spinner { a: i as f32 });
    }
}

fn walk(mut q: Query<&mut Mover>) {
    for mut m in q.iter_mut() {
        m.x += 1.0;
    }
}

fn spin(mut q: Query<&mut Spinner>) {
    for mut s in q.iter_mut() {
        s.a = (s.a + 0.5) % 360.0;
    }
}

/// A `.vs` system, and two Rust systems that share nothing and so run side
/// by side on `threads` threads.
fn game(threads: usize) -> Scheduler {
    let mut vm = Vm::new(module(), Budget::default());
    vm.link(&viso_game::natives(), &[]).expect("link");
    let mut game = Scheduler::new(vm).expect("start");
    game.set_threads(threads);
    game.add_systems(Startup, spawn);
    game.add_systems(FixedUpdate, walk);
    game.add_systems(FixedUpdate, spin);
    game.rebuild_world(Rebuild::Fresh).expect("restarts");
    game
}

fn names(profile: &TickProfile, kind: SpanKind) -> Vec<&str> {
    profile.per_name(kind).into_iter().map(|(n, _)| n).collect()
}

#[test]
fn a_profiled_tick_records_its_phases_hooks_systems_and_batches() {
    let mut game = game(3);
    game.set_profiling(true);
    game.step(5);
    let profile = game.take_profile();
    assert_eq!(profile.ticks.len(), 5);
    assert_eq!(
        profile.ticks.iter().map(|t| t.tick).collect::<Vec<_>>(),
        (profile.ticks[0].tick..profile.ticks[0].tick + 5).collect::<Vec<_>>()
    );
    let phases = names(&profile, SpanKind::Phase);
    for phase in ["fixed_update", "propagate", "commands"] {
        assert!(phases.contains(&phase), "{phases:?}");
    }
    assert_eq!(names(&profile, SpanKind::System), ["Count"]);
    // The game's two, and the kit's that turns characters to face their
    // motion.
    let rust = names(&profile, SpanKind::Rust);
    assert_eq!(rust.len(), 3, "{rust:?}");
    assert!(rust.iter().any(|n| n.ends_with("walk")) && rust.iter().any(|n| n.ends_with("spin")));
    assert!(rust.iter().any(|n| n.ends_with("steer::face")), "{rust:?}");
    assert_eq!(names(&profile, SpanKind::Batch).len(), 1);
    for tick in &profile.ticks {
        assert!(tick.nanos > 0);
        for span in &tick.spans {
            assert!(
                span.start + span.nanos <= tick.nanos,
                "{span:?} in a tick of {}",
                tick.nanos
            );
        }
        // Side by side: the batch holds both systems, on the tick's thread
        // or a worker.
        let batch = tick
            .spans
            .iter()
            .find(|s| s.kind == SpanKind::Batch)
            .unwrap();
        // The kit's facing runs after the step, apart from them.
        let name = |s: &viso_game::TickSpan| {
            profile.names[(s.name - profile.first_name) as usize].as_str()
        };
        let side_by_side = |s: &&viso_game::TickSpan| {
            s.kind == SpanKind::Rust && !name(s).ends_with("steer::face")
        };
        for span in tick.spans.iter().filter(side_by_side) {
            assert!(
                span.start >= batch.start && span.start + span.nanos <= batch.start + batch.nanos
            );
            assert!(span.thread < 3);
        }
    }
    // Taken, they are gone; `system_us` still reads the tick after.
    assert!(game.take_profile().ticks.is_empty());
    game.step(1);
    let us = game.system_us();
    assert_eq!(us.len(), 4, "{us:?}");
    assert_eq!(us[0].0, "Count");
}

#[test]
fn off_nothing_is_recorded_and_the_world_is_the_same() {
    let mut plain = game(3);
    let mut profiled = game(3);
    plain.step(3);
    assert!(plain.take_profile().ticks.is_empty() && plain.system_us().is_empty());
    profiled.set_profiling(true);
    profiled.step(3);
    assert_eq!(
        profiled.world().store().hash(),
        plain.world().store().hash()
    );
    profiled.set_profiling(false);
    profiled.step(2);
    plain.step(2);
    assert!(!profiled.profiling() && profiled.take_profile().ticks.is_empty());
    assert_eq!(
        profiled.world().store().hash(),
        plain.world().store().hash()
    );
}

#[test]
fn on_one_thread_no_batch_is_side_by_side() {
    let mut game = game(1);
    game.set_profiling(true);
    game.step(3);
    let profile = game.take_profile();
    assert!(names(&profile, SpanKind::Batch).is_empty());
    assert!(
        profile
            .ticks
            .iter()
            .all(|t| t.spans.iter().all(|s| s.thread == 0))
    );
    assert_eq!(names(&profile, SpanKind::Rust).len(), 3);
}
