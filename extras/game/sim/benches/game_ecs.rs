//! The component store under load: 100k entities moved one tick, a system
//! reading two components and writing position through commands, then the
//! commit; against plain SoA vectors moved in place, the floor; and four
//! Rust systems moving a quarter each through the scheduler, on one thread
//! and on four. `.vs` rows: the same move written as a `.vs` system
//! (`tests/native/herd.vs`: `each::<Vel>()`, `get::<Pos>`, `set`), run as
//! bytecode and as its checked-in Rust lowering.
//!
//! Run release (`cargo bench -p viso-game --bench game_ecs`).

use criterion::{Criterion, criterion_group, criterion_main};
use viso_game::ecs::{Commands, ComponentStore, FieldKind, Moment, Query, Token};

const N: usize = 100_000;

fn store() -> (ComponentStore, Commands) {
    let mut store = ComponentStore::new();
    let pos = store
        .register("Pos", &[("x", FieldKind::F32), ("y", FieldKind::F32)])
        .unwrap();
    let vel = store
        .register("Vel", &[("x", FieldKind::F32), ("y", FieldKind::F32)])
        .unwrap();
    let mut commands = Commands::new();
    {
        let mut w = commands.writer(&store, 0);
        for i in 0..N {
            let f = i as f32;
            w.spawn(&[
                (pos, &[Token::F32(f), Token::F32(0.0)]),
                (vel, &[Token::F32(1.0), Token::F32(f * 0.001)]),
            ])
            .unwrap();
        }
    }
    store.commit(&mut commands, Moment::default());
    (store, commands)
}

fn bench(c: &mut Criterion) {
    let (mut store, mut commands) = store();
    let pos = store.component("Pos").unwrap();
    let vel = store.component("Vel").unwrap();
    let (px, py) = (
        store.field::<f32>(pos, "x").unwrap(),
        store.field::<f32>(pos, "y").unwrap(),
    );
    let (vx, vy) = (
        store.field::<f32>(vel, "x").unwrap(),
        store.field::<f32>(vel, "y").unwrap(),
    );
    let mut query = Query::new(&[pos, vel], &[]);
    let mut tick = 0;
    c.bench_function("ecs_move_100k/commands", |b| {
        b.iter(|| {
            tick += 1;
            {
                let mut w = commands.writer(&store, 0);
                for chunk in query.chunks(w.store()) {
                    let (ids, dx, dy) = (
                        chunk.entities(),
                        chunk.get(vx).unwrap(),
                        chunk.get(vy).unwrap(),
                    );
                    for row in 0..chunk.len() {
                        w.add(ids[row], px, dx[row]);
                        w.add(ids[row], py, dy[row]);
                    }
                }
            }
            store.commit(&mut commands, Moment::new(tick, 0));
        });
    });
    let (mut x, mut y) = (vec![0.0f32; N], vec![0.0f32; N]);
    let (dx, dy) = (vec![1.0f32; N], vec![0.001f32; N]);
    c.bench_function("ecs_move_100k/soa_floor", |b| {
        b.iter(|| {
            for i in 0..N {
                x[i] += dx[i];
                y[i] += dy[i];
            }
            std::hint::black_box((&x, &y));
        });
    });
}

criterion_group!(benches, bench);

/// Moves `Pos` by `Vel` for the entities of its quarter of the swarm,
/// through commands or, owning its quarter's own position `Pos{k}`, in place.
struct Mover(u32, bool);

impl Mover {
    fn pos(&self, store: &ComponentStore) -> viso_game::ecs::ComponentId {
        let name = if self.1 {
            format!("Pos{}", self.0)
        } else {
            "Pos".to_owned()
        };
        store.component(&name).unwrap()
    }
}

impl viso_game::RustSystem for Mover {
    fn name(&self) -> &str {
        ["M0", "M1", "M2", "M3"][self.0 as usize]
    }
    fn init(&self, components: &mut ComponentStore) -> Result<(), String> {
        let fields = [("x", FieldKind::F32), ("y", FieldKind::F32)];
        for name in ["Pos".to_owned(), "Vel".to_owned(), format!("Pos{}", self.0)] {
            components
                .register(&name, &fields)
                .map_err(|e| e.to_string())?;
        }
        components
            .register(&format!("Q{}", self.0), &[])
            .map_err(|e| e.to_string())?;
        Ok(())
    }
    fn access(&self, components: &ComponentStore) -> viso_game::ecs::Access {
        let access = viso_game::ecs::Access::new();
        if self.1 {
            access.write(self.pos(components))
        } else {
            access
        }
    }
    fn start(&self, cx: &mut viso_game::SystemCx<'_>) -> Result<(), String> {
        let store = cx.components();
        let (pos, vel) = (self.pos(store), store.component("Vel").unwrap());
        let q = store.component(&format!("Q{}", self.0)).unwrap();
        for i in 0..N / 4 {
            let f = i as f32;
            cx.commands()
                .spawn(&[
                    (pos, &[Token::F32(f), Token::F32(0.0)]),
                    (vel, &[Token::F32(1.0), Token::F32(f * 0.001)]),
                    (q, &[]),
                ])
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }
    fn run(&self, cx: &mut viso_game::SystemCx<'_>) -> Result<(), String> {
        let store = cx.components();
        let (pos, vel) = (self.pos(store), store.component("Vel").unwrap());
        let q = store.component(&format!("Q{}", self.0)).unwrap();
        let (px, py) = (
            store.field::<f32>(pos, "x").unwrap(),
            store.field::<f32>(pos, "y").unwrap(),
        );
        let (vx, vy) = (
            store.field::<f32>(vel, "x").unwrap(),
            store.field::<f32>(vel, "y").unwrap(),
        );
        let mut query = Query::new(&[pos, vel, q], &[]);
        for chunk in query.chunks(store) {
            let (dx, dy) = (chunk.get(vx).unwrap(), chunk.get(vy).unwrap());
            if self.1 {
                let [xs, ys] = cx.write_n(&chunk, [px, py]).ok_or("not lent")?;
                for i in 0..xs.len() {
                    xs[i] += dx[i];
                    ys[i] += dy[i];
                }
            } else {
                let ids = chunk.entities();
                for row in 0..chunk.len() {
                    cx.commands().add(ids[row], px, dx[row]);
                    cx.commands().add(ids[row], py, dy[row]);
                }
            }
        }
        Ok(())
    }
}

fn scheduler(threads: usize, in_place: bool) -> viso_game::Scheduler {
    use std::rc::Rc;
    use viso_behavior::{Budget, Vm};
    use viso_dsl::frontend::{Origin, compile_file_for};
    let source = "import viso::game::{FixedUpdate, FixedFrame};\n\
                  system Idle implements FixedUpdate {\n    action fixed_update(frame: FixedFrame) {}\n}\n";
    let origin = Origin {
        package: "app".to_owned(),
        module: vec!["main".to_owned()],
        language: None,
        ..Default::default()
    };
    let compiled = compile_file_for(source, &origin, viso_game::natives(), Default::default());
    assert!(compiled.errors().next().is_none());
    let module = Rc::new(compiled.behavior.bytecode().expect("bytecode"));
    let mut vm = Vm::new(module, Budget::default());
    vm.link(&viso_game::natives(), &[]).expect("link");
    let mut game = viso_game::Scheduler::new(vm).expect("start");
    game.set_threads(threads);
    for k in 0..4 {
        game.add_system(std::sync::Arc::new(Mover(k, in_place)))
            .expect("added");
    }
    game
}

fn bench_systems(c: &mut Criterion) {
    for (threads, in_place) in [(1, false), (4, false), (1, true), (4, true)] {
        let mut game = scheduler(threads, in_place);
        let how = if in_place { "in_place" } else { "commands" };
        c.bench_function(
            &format!("ecs_move_100k/4_systems_{how}_{threads}_threads"),
            |b| {
                b.iter(|| game.step(1));
            },
        );
        assert!(game.faults().is_empty(), "{:?}", game.faults());
    }
}

#[rustfmt::skip]
#[path = "../tests/native/herd.rs"]
mod herd;

fn herd(native: bool) -> viso_game::Scheduler {
    use std::rc::Rc;
    use viso_behavior::{Budget, Vm};
    use viso_dsl::frontend::{Origin, compile_file_for};
    let origin = Origin {
        package: "app".to_owned(),
        module: vec!["main".to_owned()],
        language: None,
        ..Default::default()
    };
    let compiled = compile_file_for(
        include_str!("../tests/native/herd.vs"),
        &origin,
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
    if native {
        vm.install_native(&herd::NATIVE).expect("the lowered build");
    }
    viso_game::Scheduler::new(vm).expect("start")
}

fn bench_vs(c: &mut Criterion) {
    let (mut a, mut b) = (herd(false), herd(true));
    a.step(2);
    b.step(2);
    assert!(a.faults().is_empty(), "{:?}", a.faults());
    assert_eq!(a.snapshot().hash(), b.snapshot().hash());
    assert_eq!(a.world().components().len(), N);
    for (mode, mut game) in [("bytecode", a), ("native", b)] {
        c.bench_function(&format!("ecs_move_100k/vs_{mode}"), |b| {
            b.iter(|| game.step(1));
        });
        assert!(game.faults().is_empty(), "{:?}", game.faults());
    }
    // The `.vs` herd and four Rust systems moving their own 100k through
    // commands: on four threads the Rust systems run beside the hooks.
    for threads in [1, 4] {
        let mut game = herd(false);
        game.set_threads(threads);
        for k in 0..4 {
            game.add_system(std::sync::Arc::new(Mover(k, false)))
                .expect("added");
        }
        c.bench_function(
            &format!("ecs_move_100k/vs_and_rust_{threads}_threads"),
            |b| {
                b.iter(|| game.step(1));
            },
        );
        assert!(game.faults().is_empty(), "{:?}", game.faults());
    }
}

criterion_group!(systems, bench_systems);
criterion_group! {
    name = vs;
    config = Criterion::default().sample_size(10);
    targets = bench_vs
}
criterion_main!(benches, systems, vs);
