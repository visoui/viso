//! Systems moving 100k entities a tick through the scheduler: four Rust
//! systems each moving its own quarter in place, on one thread and on four;
//! the same move written as a `.vs` system (`tests/native/herd.vs`:
//! `each::<Vel>()`, `get::<Pos>`, `set`), run as bytecode and as its
//! checked-in Rust lowering; the move through `query.update` and as a
//! `for` over the query (`herd_query.vs`, `herd_for.vs`), both column
//! kernels; and the `.vs` herd and the Rust systems together.
//!
//! Run release (`cargo bench -p viso-game --bench game_ecs`).

use std::rc::Rc;

use criterion::{Criterion, criterion_group, criterion_main};
use viso_behavior::{Budget, Vm};
use viso_dsl::frontend::{Origin, compile_file_for};
use viso_game::Scheduler;
use viso_game::schedule::{FixedUpdate, Query, Startup};
use viso_game::storage::{Commands, Component};

const N: usize = 100_000;

viso_game::component! {
    "bench::Vel",
    /// A velocity every mover reads.
    pub struct Vel { pub x: f32, pub y: f32 }
}

macro_rules! positions {
    ($($name:ident $path:literal),*) => {$(
        viso_game::component! {
            $path,
            /// A quarter's position, which one system writes.
            pub struct $name { pub x: f32, pub y: f32 }
        }
        impl Pos for $name {
            fn new(x: f32, y: f32) -> Self {
                $name { x, y }
            }
            fn add(&mut self, v: &Vel) {
                self.x += v.x;
                self.y += v.y;
            }
        }
    )*};
}

trait Pos: Component + Clone {
    fn new(x: f32, y: f32) -> Self;
    fn add(&mut self, v: &Vel);
}

positions!(Pos0 "bench::Pos0", Pos1 "bench::Pos1", Pos2 "bench::Pos2", Pos3 "bench::Pos3");

fn spawn<P: Pos>(cmds: &mut Commands) {
    for i in 0..N / 4 {
        let f = i as f32;
        cmds.spawn((
            P::new(f, 0.0),
            Vel {
                x: 1.0,
                y: f * 0.001,
            },
        ));
    }
}

fn mover<P: Pos>(mut q: Query<(&mut P, &Vel)>) {
    for (mut p, v) in q.iter_mut() {
        p.add(v);
    }
}

fn origin() -> Origin {
    Origin {
        package: "app".to_owned(),
        module: vec!["main".to_owned()],
        language: None,
        ..Default::default()
    }
}

fn idle() -> Scheduler {
    let source = "import viso::game::{FixedUpdate, FixedFrame};\n\
                  system Idle implements FixedUpdate {\n    action fixed_update(frame: FixedFrame) {}\n}\n";
    let compiled = compile_file_for(source, &origin(), viso_game::natives(), Default::default());
    assert!(compiled.errors().next().is_none());
    let module = Rc::new(compiled.behavior.bytecode().expect("bytecode"));
    let mut vm = Vm::new(module, Budget::default());
    vm.link(&viso_game::natives(), &[]).expect("link");
    Scheduler::new(vm).expect("start")
}

fn add_movers(game: &mut Scheduler) {
    game.add_systems(Startup, spawn::<Pos0>);
    game.add_systems(Startup, spawn::<Pos1>);
    game.add_systems(Startup, spawn::<Pos2>);
    game.add_systems(Startup, spawn::<Pos3>);
    game.add_systems(FixedUpdate, mover::<Pos0>);
    game.add_systems(FixedUpdate, mover::<Pos1>);
    game.add_systems(FixedUpdate, mover::<Pos2>);
    game.add_systems(FixedUpdate, mover::<Pos3>);
    game.rebuild_world(viso_game::Rebuild::Fresh)
        .expect("restarts");
}

fn bench_systems(c: &mut Criterion) {
    for threads in [1, 4] {
        let mut game = idle();
        game.set_threads(threads);
        add_movers(&mut game);
        c.bench_function(
            &format!("ecs_move_100k/4_systems_in_place_{threads}_threads"),
            |b| {
                b.iter(|| game.step(1));
            },
        );
        assert!(game.faults().is_empty(), "{:?}", game.faults());
    }
    // As a threaded host runs it: two revisions held (the one presented and
    // the one before it, for interpolation), so every page the tick writes
    // is copied once.
    for threads in [1, 4] {
        let mut game = idle();
        game.set_threads(threads);
        add_movers(&mut game);
        let mut held = [game.snapshot(), game.snapshot()];
        let mut next = 0;
        c.bench_function(
            &format!("ecs_move_100k/4_systems_two_revisions_held_{threads}_threads"),
            |b| {
                b.iter(|| {
                    game.step(1);
                    game.snapshot_into(&mut held[next]);
                    next ^= 1;
                });
            },
        );
    }
    // As a rollback session runs it: a snapshot per tick into a ring of
    // eight, the prediction window.
    for threads in [1, 4] {
        let mut game = idle();
        game.set_threads(threads);
        add_movers(&mut game);
        let mut ring: Vec<_> = (0..8).map(|_| game.snapshot()).collect();
        let mut next = 0;
        c.bench_function(
            &format!("ecs_move_100k/4_systems_rollback_ring_{threads}_threads"),
            |b| {
                b.iter(|| {
                    game.snapshot_into(&mut ring[next]);
                    game.step(1);
                    next = (next + 1) % ring.len();
                });
            },
        );
    }
}

#[rustfmt::skip]
#[path = "../tests/native/herd.rs"]
mod herd;

#[rustfmt::skip]
#[path = "../tests/native/herd_for.rs"]
mod herd_for;

#[rustfmt::skip]
#[path = "../tests/native/herd_query.rs"]
mod herd_query;

#[rustfmt::skip]
#[path = "../tests/native/herd_wrap.rs"]
mod herd_wrap;

#[rustfmt::skip]
#[path = "../tests/native/herd_cursor.rs"]
mod herd_cursor;

fn herd(native: bool) -> Scheduler {
    herd_of(
        include_str!("../tests/native/herd.vs"),
        native.then_some(&herd::NATIVE),
    )
}

fn herd_of(source: &str, native: Option<&'static viso_behavior::aot::NativeCode>) -> Scheduler {
    let compiled = compile_file_for(
        source,
        &origin(),
        viso_game::natives(),
        viso_dsl::hir::TargetProfile {
            determinism: viso_dsl::hir::Determinism::CrossPlatform,
            ..Default::default()
        },
    );
    assert!(compiled.errors().next().is_none());
    let module = Rc::new(compiled.behavior.bytecode().expect("bytecode"));
    // A tick touches 300k components: past the default per-call budgets.
    let budget = Budget {
        instructions: 1 << 40,
        memory: 1 << 34,
        depth: 256,
        native_calls: u32::MAX,
    };
    let mut vm = Vm::new(module, budget);
    vm.link(&viso_game::natives(), &[]).expect("link");
    if let Some(native) = native {
        vm.install_native(native).expect("the lowered build");
    }
    Scheduler::new(vm).expect("start")
}

fn bench_vs(c: &mut Criterion) {
    let (mut a, mut b) = (herd(false), herd(true));
    a.step(2);
    b.step(2);
    assert!(a.faults().is_empty(), "{:?}", a.faults());
    assert_eq!(a.snapshot().hash(), b.snapshot().hash());
    assert_eq!(a.world().store().len(), N);
    for (mode, mut game) in [("bytecode", a), ("native", b)] {
        c.bench_function(&format!("ecs_move_100k/vs_{mode}"), |b| {
            b.iter(|| game.step(1));
        });
        assert!(game.faults().is_empty(), "{:?}", game.faults());
    }
    // The same move through `query.update`, its closure a column kernel.
    let source = include_str!("../tests/native/herd_query.vs");
    let (mut a, mut b) = (
        herd_of(source, None),
        herd_of(source, Some(&herd_query::NATIVE)),
    );
    a.step(2);
    b.step(2);
    assert!(a.faults().is_empty(), "{:?}", a.faults());
    assert_eq!(a.snapshot().hash(), b.snapshot().hash());
    for (mode, mut game) in [("bytecode", a), ("native", b)] {
        c.bench_function(&format!("ecs_move_100k/vs_update_{mode}"), |b| {
            b.iter(|| game.step(1));
        });
        assert!(game.faults().is_empty(), "{:?}", game.faults());
    }
    // The update's pages side by side on four threads.
    let mut game = herd_of(
        include_str!("../tests/native/herd_query.vs"),
        Some(&herd_query::NATIVE),
    );
    game.set_threads(4);
    game.step(2);
    c.bench_function("ecs_move_100k/vs_update_native_4_threads", |b| {
        b.iter(|| game.step(1));
    });
    assert!(game.faults().is_empty(), "{:?}", game.faults());
    // The same move as a `for` over the query setting each row: lowered as
    // the query's update.
    let source = include_str!("../tests/native/herd_for.vs");
    let (mut a, mut b) = (
        herd_of(source, None),
        herd_of(source, Some(&herd_for::NATIVE)),
    );
    a.step(2);
    b.step(2);
    assert!(a.faults().is_empty(), "{:?}", a.faults());
    assert_eq!(a.snapshot().hash(), b.snapshot().hash());
    for (mode, mut game) in [("bytecode", a), ("native", b)] {
        c.bench_function(&format!("ecs_move_100k/vs_for_{mode}"), |b| {
            b.iter(|| game.step(1));
        });
        assert!(game.faults().is_empty(), "{:?}", game.faults());
    }
    // A `for` whose body branches and calls: a kernel selecting the arms
    // runs it; and one that may `break`, which only a cursor runs.
    for (name, source, native) in [
        (
            "branchy",
            include_str!("../tests/native/herd_wrap.vs"),
            &herd_wrap::NATIVE,
        ),
        (
            "cursor",
            include_str!("../tests/native/herd_cursor.vs"),
            &herd_cursor::NATIVE,
        ),
    ] {
        let (mut a, mut b) = (herd_of(source, None), herd_of(source, Some(native)));
        a.step(2);
        b.step(2);
        assert!(a.faults().is_empty(), "{:?}", a.faults());
        assert_eq!(a.snapshot().hash(), b.snapshot().hash());
        for (mode, mut game) in [("bytecode", a), ("native", b)] {
            c.bench_function(&format!("ecs_move_100k/vs_for_{name}_{mode}"), |b| {
                b.iter(|| game.step(1));
            });
            assert!(game.faults().is_empty(), "{:?}", game.faults());
        }
    }
    // The `.vs` herd and four Rust systems moving their own 100k after it.
    for threads in [1, 4] {
        let mut game = herd(false);
        game.set_threads(threads);
        add_movers(&mut game);
        c.bench_function(
            &format!("ecs_move_100k/vs_and_rust_{threads}_threads"),
            |b| {
                b.iter(|| game.step(1));
            },
        );
        assert!(game.faults().is_empty(), "{:?}", game.faults());
    }
}

/// Four `.vs` systems each moving its own `rows` rows with a `for` no
/// kernel runs (a `break`, which no row takes), reading the one velocity
/// they share; with `history`, each also keeps a list of that many values
/// it writes one of each tick.
fn quarters_source(rows: usize, history: usize) -> String {
    let mut source = String::from(
        "import viso::game::{Startup, GameStart, FixedUpdate, FixedFrame}\n\n\
         @derive(Component)\nrecord Vel { x: F32; y: F32 }\n\n\
         fn wrap(x: F32) -> F32 {\n    x - 200000.0f32\n}\n",
    );
    for q in 0..4 {
        source.push_str(&format!(
            "\n@derive(Component)\nrecord P{q} {{ x: F32; y: F32 }}\n\n\
             export system Herd{q} implements Startup + FixedUpdate {{\n\
             \x20   state history: List<I64> = []\n\n\
             \x20   action startup(cx: GameStart) {{\n\
             \x20       for i in 0..{history} {{\n\
             \x20           history.push(i)\n\
             \x20       }}\n\
             \x20       for i in 0..{n} {{\n\
             \x20           let id = cx.world.create()\n\
             \x20           cx.world.set(id, P{q} {{ x: i as F32, y: 0.0f32 }})\n\
             \x20           cx.world.set(id, Vel {{ x: 1.0f32, y: (i as F32) * 0.001f32 }})\n\
             \x20       }}\n\
             \x20   }}\n\n\
             \x20   action fixed_update(frame: FixedFrame) {{\n\
             \x20       if {history} > 0 {{\n\
             \x20           let at = frame.tick() % {history}\n\
             \x20           history[at] = history[at] + 1\n\
             \x20       }}\n\
             \x20       for (id, (p, v)) in frame.world.query::<(P{q}, Vel)>() {{\n\
             \x20           let x = p.x + v.x\n\
             \x20           if x < -1.0f32 {{\n\
             \x20               break\n\
             \x20           }}\n\
             \x20           if x > 100000.0f32 {{\n\
             \x20               frame.world.set(id, P{q} {{ x: wrap(x), y: p.y + v.y }})\n\
             \x20           }} else {{\n\
             \x20               frame.world.set(id, P{q} {{ x: x, y: p.y + v.y }})\n\
             \x20           }}\n\
             \x20       }}\n\
             \x20   }}\n\
             }}\n",
            n = rows,
        ));
    }
    source
}

/// The quarters on one thread and in one batch on two and four: the same
/// world.
fn bench_vs_batches(c: &mut Criterion) {
    quarters(c, "vs_quarters", &quarters_source(N / 4, 0));
    // A tenth of the rows and a list of 4096 values each, written each tick:
    // what the states crossing to and from the sides cost.
    quarters(c, "vs_quarters_history", &quarters_source(N / 40, 4096));
}

fn quarters(c: &mut Criterion, name: &str, source: &str) {
    let mut hashes = Vec::new();
    for threads in [1, 2, 4] {
        let mut game = herd_of(source, None);
        game.set_threads(threads);
        game.step(2);
        assert!(game.faults().is_empty(), "{:?}", game.faults());
        assert_eq!(
            game.counters().hooks_beside,
            if threads == 1 { 0 } else { 4 }
        );
        hashes.push(game.snapshot().hash());
        c.bench_function(&format!("ecs_move_100k/{name}_{threads}_threads"), |b| {
            b.iter(|| game.step(1));
        });
        assert!(game.faults().is_empty(), "{:?}", game.faults());
    }
    assert!(
        hashes.iter().all(|&h| h == hashes[0]),
        "the batch moves them as one thread does"
    );
}

criterion_group!(systems, bench_systems);
criterion_group! {
    name = vs;
    config = Criterion::default().sample_size(10);
    targets = bench_vs, bench_vs_batches
}
criterion_main!(systems, vs);
