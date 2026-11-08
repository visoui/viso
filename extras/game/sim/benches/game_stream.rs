//! Streaming a 4 km × 4 km baked world: a walker crosses it end to end at
//! 2 m a tick, cells of 32 m splicing in ahead of it and unloading behind.
//! Prints the tick times (all ticks, and the ticks that spliced or
//! unloaded), the stalls, and the world's memory at the start and the end;
//! then checks the walk hashes alike on 1 and 8 decode threads. Then a dense
//! strip, 5000 entities a cell (200 of them blocks), where a splice and an
//! unload move thousands of rows on the simulation thread.
//!
//! Run release (`cargo bench -p viso-game --bench game_stream`).

use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use viso_behavior::{Budget, CellSize, Module, Vm};
use viso_dsl::frontend::{Origin, compile_file_in};
use viso_game::kit::Model;
use viso_game::scene::{Scene, SceneItem};
use viso_game::{BodyKind, Bundle, Level, NoCache, Scheduler, StreamConfig, level};
use viso_math::Vec3;

const CELL: f32 = 32.0;
const SIDE: i32 = 125;
const BLOCKS: usize = 16;
const TICKS: u32 = 1980;

const WALKER: &str = r#"
import viso::game::{Startup, GameStart, FixedUpdate, FixedFrame, Bundle, GameTag};
import viso::math::Vec3F32;

system Walk implements Startup + FixedUpdate {
    action startup(cx: GameStart) {
        cx.spawn(Bundle::player().at(Vec3F32::new(2.0f32, 0.9f32, 2000.0f32)).tag(GameTag::player));
    }

    action fixed_update(frame: FixedFrame) {
        for id in frame.world.tagged(GameTag::player) {
            let at = frame.world.position(id);
            frame.physics.teleport(id, Vec3F32::new(at.x + 2.0f32, 0.9f32, at.z));
        }
    }
}
"#;

fn module() -> Rc<Module> {
    module_of(WALKER)
}

fn module_of(source: &str) -> Rc<Module> {
    let origin = Origin {
        package: "app".to_owned(),
        module: vec!["main".to_owned()],
        language: None,
        ..Default::default()
    };
    let compiled = compile_file_in(source, &origin, viso_game::natives());
    let errors: Vec<_> = compiled.errors().collect();
    assert!(errors.is_empty(), "{errors:#?}");
    let module = compiled.behavior.bytecode().expect("bytecode");
    let module = module.with_tick_rate(60).expect("a tick rate");
    Rc::new(module.with_cell_size(CellSize::new(CELL)))
}

/// Every cell a floor and `BLOCKS` blocks resting on it.
fn world() -> Scene {
    let mut items = Vec::new();
    for cx in 0..SIDE {
        for cz in 0..SIDE {
            let (x, z) = (cx as f32 * CELL, cz as f32 * CELL);
            let floor = Bundle::new(BodyKind::Block, Vec3::new(CELL, 1.0, CELL)).at(Vec3::new(
                x + CELL / 2.0,
                -0.5,
                z + CELL / 2.0,
            ));
            items.push(SceneItem::Static(floor));
            for k in 0..BLOCKS {
                let (i, j) = ((k % 4) as f32, (k / 4) as f32);
                let block = Bundle::new(BodyKind::Block, Vec3::new(1.0, 1.0, 1.0))
                    .at(Vec3::new(x + 4.0 + 7.0 * i, 0.5, z + 4.0 + 7.0 * j))
                    .model(Model::Cube);
                items.push(SceneItem::Entity(block));
            }
        }
    }
    items.into_iter().collect()
}

/// A strip of `DENSE_LONG` × 3 cells, each a floor, 200 blocks and 4800
/// bodiless props.
const DENSE_LONG: i32 = 40;
const DENSE: usize = 5000;

fn dense() -> Scene {
    let mut items = Vec::new();
    for cx in 0..DENSE_LONG {
        for cz in -1..2 {
            let (x, z) = (cx as f32 * CELL, cz as f32 * CELL);
            let floor = Bundle::new(BodyKind::Block, Vec3::new(CELL, 1.0, CELL)).at(Vec3::new(
                x + CELL / 2.0,
                -0.5,
                z + CELL / 2.0,
            ));
            items.push(SceneItem::Static(floor));
            for k in 0..DENSE {
                let (i, j) = ((k % 71) as f32, (k / 71) as f32);
                let at = Vec3::new(x + 0.5 + 0.44 * i, 0.5, z + 0.5 + 0.44 * j);
                let item = match k % 25 {
                    0 => Bundle::new(BodyKind::Block, Vec3::new(0.4, 1.0, 0.4)),
                    _ => Bundle::empty(),
                };
                items.push(SceneItem::Entity(item.at(at).model(Model::Cube)));
            }
        }
    }
    items.into_iter().collect()
}

fn game(level: &Arc<Level>, threads: usize) -> Scheduler {
    game_at(module(), level, threads, Vec3::new(2.0, 0.0, 2000.0))
}

fn game_at(module: Rc<Module>, level: &Arc<Level>, threads: usize, anchor: Vec3) -> Scheduler {
    let mut vm = Vm::new(module, Budget::default());
    vm.link(&viso_game::natives(), &[]).expect("link");
    let game = Scheduler::new(vm).expect("a game");
    let config = StreamConfig {
        decode_threads: threads,
        ..StreamConfig::for_cells(CELL)
    };
    game.world()
        .stream_level(level.clone(), config, anchor)
        .expect("the level streams");
    game
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    sorted[((sorted.len() - 1) as f64 * p) as usize]
}

fn summary(name: &str, mut ms: Vec<f64>) {
    ms.sort_by(f64::total_cmp);
    if ms.is_empty() {
        return;
    }
    println!(
        "{name:>10}: {:5} ticks  p50 {:.3} ms  p99 {:.3} ms  max {:.3} ms",
        ms.len(),
        percentile(&ms, 0.5),
        percentile(&ms, 0.99),
        ms[ms.len() - 1]
    );
}

fn memory(game: &Scheduler) -> String {
    let world = game.world();
    let store = world.store();
    let stats = world.stream_stats().unwrap();
    format!(
        "entities {:6}  tables {:4}  store {:6} KB  images {:3}  resident {:3}  dormant {:3}",
        store.len(),
        store.tables(),
        store.bytes() / 1024,
        stats.images,
        stats.resident,
        stats.dormant
    )
}

/// Each tick's time, the loading ticks', and the world's hash at the end;
/// the loading ticks split into those that spliced and those that only
/// unloaded.
fn walk(game: &mut Scheduler, ticks: u32) -> (Vec<f64>, Vec<f64>, u64) {
    let (all, loading, _, _, hash) = walk_split(game, ticks);
    (all, loading, hash)
}

#[allow(clippy::type_complexity)]
fn walk_split(game: &mut Scheduler, ticks: u32) -> (Vec<f64>, Vec<f64>, Vec<f64>, Vec<f64>, u64) {
    let (mut all, mut loading) = (Vec::new(), Vec::new());
    let (mut spliced, mut unloaded) = (Vec::new(), Vec::new());
    for _ in 0..ticks {
        let before = game.world().stream_stats().unwrap();
        let start = Instant::now();
        game.step(1);
        let ms = start.elapsed().as_secs_f64() * 1e3;
        let after = game.world().stream_stats().unwrap();
        all.push(ms);
        if after.stream_bytes != before.stream_bytes {
            spliced.push(ms);
        } else if after.resident < before.resident {
            unloaded.push(ms);
        }
        if after.stream_bytes != before.stream_bytes || after.resident < before.resident {
            loading.push(ms);
        }
    }
    let hash = game.world().store().hash();
    (all, loading, spliced, unloaded, hash)
}

/// The median of each phase over the ticks past 0.1 ms: where a loading
/// tick goes.
fn phases(profile: &viso_game::TickProfile) {
    let mut by: std::collections::BTreeMap<&str, Vec<u64>> = Default::default();
    for t in profile.ticks.iter().filter(|t| t.nanos > 100_000) {
        for span in t
            .spans
            .iter()
            .filter(|s| s.kind == viso_game::SpanKind::Phase)
        {
            let name = &profile.names[(span.name - profile.first_name) as usize];
            by.entry(name).or_default().push(span.nanos);
        }
    }
    let line: Vec<String> = by
        .iter_mut()
        .map(|(name, v)| {
            v.sort_unstable();
            format!("{name} {:.3}", v[v.len() / 2] as f64 / 1e6)
        })
        .collect();
    println!("    slow ticks' phases (ms): {}", line.join("  "));
}

fn main() {
    let module = module();
    let start = Instant::now();
    let baked = level::bake(&module, &world(), &mut NoCache).expect("a bake");
    let level = Arc::new(baked.level);
    let bytes: usize = level.cells.iter().map(|c| c.image.bytes.len()).sum();
    println!(
        "baked {} cells, {} entities, {} KB of images in {:.2} s",
        level.cells.len(),
        level.cells.len() * BLOCKS,
        bytes / 1024,
        start.elapsed().as_secs_f64()
    );

    let mut hashes = Vec::new();
    for threads in [2, 1, 8] {
        let mut game = game(&level, threads);
        println!("{threads} decode threads");
        println!("     start: {}", memory(&game));
        let (all, loading, hash) = walk(&mut game, TICKS);
        println!("       end: {}", memory(&game));
        summary("all", all);
        summary("loading", loading);
        let stats = game.world().stream_stats().unwrap();
        println!(
            "    stalls {}  streamed {} MB",
            stats.stalls,
            stats.stream_bytes >> 20
        );
        hashes.push(hash);
    }
    assert!(
        hashes.windows(2).all(|w| w[0] == w[1]),
        "the walk hashes alike: {hashes:x?}"
    );
    println!("hash {:016x} on 2, 1 and 8 threads", hashes[0]);

    let start = Instant::now();
    let baked = level::bake(&module, &dense(), &mut NoCache).expect("a bake");
    let level = Arc::new(baked.level);
    println!(
        "dense: baked {} cells, {} entities in {:.2} s",
        level.cells.len(),
        level.cells.len() * DENSE,
        start.elapsed().as_secs_f64()
    );
    let walker = module_of(&WALKER.replace("2000.0f32", "16.0f32"));
    let mut game = game_at(walker, &level, 2, Vec3::new(2.0, 0.0, 16.0));
    println!("     start: {}", memory(&game));
    game.set_profiling(true);
    let (all, loading, spliced, unloaded, _) = walk_split(&mut game, 600);
    phases(&game.take_profile());
    println!("       end: {}", memory(&game));
    summary("all", all);
    summary("loading", loading);
    summary("spliced", spliced);
    summary("unloaded", unloaded);
    let stats = game.world().stream_stats().unwrap();
    println!(
        "    stalls {}  streamed {} MB",
        stats.stalls,
        stats.stream_bytes >> 20
    );
}
