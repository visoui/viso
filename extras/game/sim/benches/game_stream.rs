//! Streaming a 4 km × 4 km baked world: a walker crosses it end to end at
//! 2 m a tick, cells of 32 m splicing in ahead of it and unloading behind.
//! Prints the tick times (all ticks, and the ticks that spliced or
//! unloaded), the stalls, and the world's memory at the start and the end;
//! then checks the walk hashes alike on 1 and 8 decode threads.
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
            frame.world.teleport(id, Vec3F32::new(at.x + 2.0f32, 0.9f32, at.z));
        }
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
    let compiled = compile_file_in(WALKER, &origin, viso_game::natives());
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

fn game(level: &Arc<Level>, threads: usize) -> Scheduler {
    let mut vm = Vm::new(module(), Budget::default());
    vm.link(&viso_game::natives(), &[]).expect("link");
    let game = Scheduler::new(vm).expect("a game");
    let config = StreamConfig {
        decode_threads: threads,
        ..StreamConfig::for_cells(CELL)
    };
    game.world()
        .stream_level(level.clone(), config, Vec3::new(2.0, 0.0, 2000.0))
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

fn walk(game: &mut Scheduler) -> (Vec<f64>, Vec<f64>, u64) {
    let (mut all, mut loading) = (Vec::new(), Vec::new());
    for _ in 0..TICKS {
        let before = game.world().stream_stats().unwrap();
        let start = Instant::now();
        game.step(1);
        let ms = start.elapsed().as_secs_f64() * 1e3;
        let after = game.world().stream_stats().unwrap();
        all.push(ms);
        if after.stream_bytes != before.stream_bytes || after.resident < before.resident {
            loading.push(ms);
        }
    }
    (all, loading, game.world().store().hash())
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
        let (all, loading, hash) = walk(&mut game);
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
}
