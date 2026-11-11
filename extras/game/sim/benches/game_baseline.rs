//! What the world costs besides the step: taking a snapshot and the first
//! write after it, hashing and encoding it, restoring it, and extracting the
//! world for a frame and comparing it with the last. Two scenes of 100k
//! entities:
//!
//! - `statics`: 100k blocks and 1k walking characters, a world mostly at rest;
//! - `herd`: 100k entities whose `Pos` a `.vs` system moves every tick (the
//!   lowered build), a world written everywhere.
//!
//! `statics/cells64` is `statics` grouped by 64-metre cells, and
//! `statics/static64` the same blocks as static cells of 64 metres, outside
//! the store: what its tick, hash and snapshot cost no longer grows with the
//! blocks. `herd`'s `Pos`
//! is no world position, so its rows stay in one region whatever the cell
//! (and its lowered build is for the module without one).
//!
//! These are the numbers the paged world is measured against.
//! Run release: `cargo bench -p viso-game --bench game_baseline`.

use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::Arc;

use criterion::{Criterion, criterion_group, criterion_main};
use viso_behavior::{Budget, Vm};
use viso_dsl::frontend::{Origin, compile_file_for};
use viso_game::{Scheduler, StaticBox, StaticCell};

#[rustfmt::skip]
#[path = "../tests/native/herd.rs"]
mod herd;

const STATICS: &str = r#"
import viso::game::{Startup, GameStart, FixedUpdate, FixedFrame, Bundle, GameTag};
import viso::math::Vec3F32;

export system Level implements Startup + FixedUpdate {
    action startup(cx: GameStart) {
        let tile = Vec3F32::new(1.0f32, 1.0f32, 1.0f32);
        for i in 0..100000 {
            let at = Vec3F32::new((i % 317) as F32, 0.0f32, (i / 317) as F32);
            cx.spawn(Bundle::block(tile).at(at));
        }
        for i in 0..1000 {
            let at = Vec3F32::new(((i * 37) % 317) as F32 + 0.25f32, 1.4f32, ((i * 101) % 315) as F32);
            cx.spawn(Bundle::player().at(at).tag(GameTag::enemy));
        }
    }

    action fixed_update(frame: FixedFrame) {
        let speed = if frame.tick() % 120 < 60 { 1.5f32 } else { -1.5f32 };
        for id in frame.world.tagged(GameTag::enemy) { frame.physics.walk(id, speed, speed * 0.5f32); }
    }
}
"#;

/// `statics` without its blocks: the characters alone.
const CHARACTERS: &str = r#"
import viso::game::{Startup, GameStart, FixedUpdate, FixedFrame, Bundle, GameTag};
import viso::math::Vec3F32;

export system Level implements Startup + FixedUpdate {
    action startup(cx: GameStart) {
        for i in 0..1000 {
            let at = Vec3F32::new(((i * 37) % 317) as F32 + 0.25f32, 1.4f32, ((i * 101) % 315) as F32);
            cx.spawn(Bundle::player().at(at).tag(GameTag::enemy));
        }
    }

    action fixed_update(frame: FixedFrame) {
        let speed = if frame.tick() % 120 < 60 { 1.5f32 } else { -1.5f32 };
        for id in frame.world.tagged(GameTag::enemy) { frame.physics.walk(id, speed, speed * 0.5f32); }
    }
}
"#;

/// `statics`' 100k blocks as static cells of `cell` metres.
fn static_cells(cell: f32) -> Vec<((i32, i32), Arc<StaticCell>)> {
    let mut cells: BTreeMap<(i32, i32), StaticCell> = BTreeMap::new();
    for i in 0..100_000 {
        let at = [(i % 317) as f32, 0.0, (i / 317) as f32];
        let key = ((at[0] / cell).floor() as i32, (at[2] / cell).floor() as i32);
        cells.entry(key).or_default().boxes.push(StaticBox {
            one_way: false,
            decor: false,
            at,
            half: [0.5; 3],
        });
    }
    cells.into_iter().map(|(k, c)| (k, Arc::new(c))).collect()
}

fn game(source: &str, native: bool, cell: Option<f32>) -> Scheduler {
    game_on(source, native, cell, &[])
}

fn game_on(
    source: &str,
    native: bool,
    cell: Option<f32>,
    statics: &[((i32, i32), Arc<StaticCell>)],
) -> Scheduler {
    let origin = Origin {
        package: "app".to_owned(),
        module: vec!["main".to_owned()],
        language: None,
        ..Default::default()
    };
    let compiled = compile_file_for(
        source,
        &origin,
        viso_game::natives(),
        viso_dsl::hir::TargetProfile {
            determinism: viso_dsl::hir::Determinism::CrossPlatform,
            ..Default::default()
        },
    );
    let errors: Vec<_> = compiled.errors().collect();
    assert!(errors.is_empty(), "{errors:#?}");
    let module = compiled.behavior.bytecode().expect("bytecode");
    let module = Rc::new(module.with_cell_size(cell.and_then(viso_behavior::CellSize::new)));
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
    let mut game = Scheduler::new(vm).expect("start");
    for (key, data) in statics {
        game.world().load_static(Some(*key), data.clone());
    }
    game.step(30);
    assert!(game.faults().is_empty(), "{:?}", game.faults());
    game
}

fn scene(c: &mut Criterion, name: &str, mut game: Scheduler) {
    let encoded = game.snapshot().encode().len();
    let entities = game.world().store().len();
    println!("{name}: {entities} entities, snapshot {encoded} bytes encoded");
    // The dev history keeps a snapshot every quarter second over 10 s; each
    // holds the pages the ticks after it rewrote.
    let world = game.world().store().bytes();
    game.keep_history(10);
    let mut moves = 0;
    for _ in 0..600 {
        game.step(1);
        moves += game.counters().region_moves;
    }
    println!(
        "{name}: {:.2} region moves a tick, {} tables",
        moves as f64 / 600.0,
        game.counters().tables
    );
    let (_, kept) = game.history().expect("a history");
    println!(
        "{name}: world pages {:.1} MB; dev history of {kept} snapshots holds {:.1} MB beyond it",
        world as f64 / 1e6,
        game.history_bytes() as f64 / 1e6
    );
    game.drop_history();

    c.bench_function(&format!("world_baseline/{name}/tick"), |b| {
        b.iter(|| game.step(1));
    });
    // A rollback ring keeps the snapshot of every tick: the tick then pays
    // the first write after the snapshot.
    c.bench_function(&format!("world_baseline/{name}/snapshot_then_tick"), |b| {
        b.iter(|| {
            let kept = game.snapshot();
            game.step(1);
            kept
        });
    });
    c.bench_function(&format!("world_baseline/{name}/hash"), |b| {
        b.iter(|| game.snapshot().hash());
    });
    c.bench_function(&format!("world_baseline/{name}/encode"), |b| {
        b.iter(|| game.snapshot().encode());
    });
    let snapshot = game.snapshot();
    c.bench_function(&format!("world_baseline/{name}/restore"), |b| {
        b.iter(|| game.restore(&snapshot));
    });
    // What the viewport does every frame: extract every body at the alpha
    // and compare with what it drew.
    let (mut read, mut drawn) = (Vec::new(), Vec::new());
    game.world().extract(0.5, &mut drawn);
    c.bench_function(&format!("world_baseline/{name}/extract_and_compare"), |b| {
        b.iter(|| {
            game.world().extract(0.5, &mut read);
            let same = read == drawn;
            std::mem::swap(&mut read, &mut drawn);
            same
        });
    });
    assert!(game.faults().is_empty(), "{:?}", game.faults());
}

fn bench(c: &mut Criterion) {
    scene(c, "statics", game(STATICS, false, None));
    scene(c, "statics/cells64", game(STATICS, false, Some(64.0)));
    let cells = static_cells(64.0);
    scene(
        c,
        "statics/static64",
        game_on(CHARACTERS, false, Some(64.0), &cells),
    );
    let herd = include_str!("../tests/native/herd.vs");
    scene(c, "herd", game(herd, true, None));
}

criterion_group! {
    name = baseline;
    config = Criterion::default().sample_size(10);
    targets = bench
}
criterion_main!(baseline);
