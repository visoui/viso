//! Streaming a baked level: cells resident around the focus as it walks,
//! spliced at a tick the simulation decided and unloaded behind it, the
//! same world whatever the decode threads do, rolled back across splices,
//! in bounded memory.

use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use viso_behavior::{Budget, CellSize, Module, Vm};
use viso_dsl::frontend::{Origin, compile_file_in};
use viso_game::kit::Model;
use viso_game::scene::{Scene, SceneItem};
use viso_game::{BodyKind, Bundle, Level, NoCache, Scheduler, StreamConfig, Streamed, Tag, level};
use viso_math::Vec3;

const CELL: f32 = 32.0;

const WALKER: &str = r#"
import viso::game::{Startup, GameStart, FixedUpdate, FixedFrame, Bundle, GameTag};
import viso::math::Vec3F32;

system Walk implements Startup + FixedUpdate {
    action startup(cx: GameStart) {
        cx.spawn(Bundle::player().at(Vec3F32::new(4.0f32, 0.9f32, 16.0f32)).tag(GameTag::player));
    }

    action fixed_update(frame: FixedFrame) {
        for id in frame.world.tagged(GameTag::player) {
            let at = frame.world.position(id);
            frame.physics.teleport(id, Vec3F32::new(at.x + 2.0f32, 0.9f32, at.z));
        }
    }
}
"#;

/// The walker going out 800 m and coming back, a static crate promoted
/// at the start.
const AND_BACK: &str = r#"
import viso::game::{Startup, GameStart, FixedUpdate, FixedFrame, Bundle, GameTag};
import viso::math::Vec3F32;

system Walk implements Startup + FixedUpdate {
    state t = 0;

    action startup(cx: GameStart) {
        cx.spawn(Bundle::player().at(Vec3F32::new(4.0f32, 0.9f32, 16.0f32)).tag(GameTag::player));
    }

    action fixed_update(frame: FixedFrame) {
        t = t + 1;
        if t == 1 {
            let _crate = frame.world.promote_static(Vec3F32::new(20.0f32, 1.0f32, 20.0f32));
        }
        for id in frame.world.tagged(GameTag::player) {
            let at = frame.world.position(id);
            if t < 400 {
                frame.physics.teleport(id, Vec3F32::new(at.x + 2.0f32, 0.9f32, at.z));
            } else {
                frame.physics.teleport(id, Vec3F32::new(4.0f32, 0.9f32, 16.0f32));
            }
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

/// A strip of `long` × 3 cells: each a floor and two blocks, standing
/// where they rest, and a crate in every fourth.
fn strip(long: i32) -> Scene {
    strip_moving(long, None)
}

/// [`strip`] with the blocks of column `moved` set a metre further on.
fn strip_moving(long: i32, moved: Option<i32>) -> Scene {
    let mut items = Vec::new();
    for cx in 0..long {
        for cz in -1..2 {
            let (x, z) = (cx as f32 * CELL, cz as f32 * CELL);
            let floor = Bundle::new(BodyKind::Block, Vec3::new(CELL, 1.0, CELL)).at(Vec3::new(
                x + CELL / 2.0,
                -0.5,
                z + CELL / 2.0,
            ));
            items.push(SceneItem::Static(floor));
            for k in 0..2 {
                let shift = if moved == Some(cx) { 1.0 } else { 0.0 };
                let block = Bundle::new(BodyKind::Block, Vec3::new(1.0, 1.0, 1.0))
                    .at(Vec3::new(x + 6.0 + 9.0 * k as f32 + shift, 0.5, z + 5.0))
                    .model(Model::Cube);
                items.push(SceneItem::Entity(block));
            }
            if cx % 4 == 0 {
                let crate_ = Bundle::new(BodyKind::Block, Vec3::new(2.0, 2.0, 2.0)).at(Vec3::new(
                    x + 20.0,
                    1.0,
                    z + 20.0,
                ));
                items.push(SceneItem::Static(crate_));
            }
        }
    }
    items.into_iter().collect()
}

fn baked(long: i32) -> Arc<Level> {
    let module = module();
    Arc::new(
        level::bake(&module, &strip(long), &mut NoCache)
            .expect("a bake")
            .level,
    )
}

fn game(level: &Arc<Level>, config: StreamConfig) -> Scheduler {
    game_of(WALKER, level, config)
}

fn game_of(source: &str, level: &Arc<Level>, config: StreamConfig) -> Scheduler {
    let mut vm = Vm::new(module_of(source), Budget::default());
    vm.link(&viso_game::natives(), &[]).expect("link");
    let game = Scheduler::new(vm).expect("a game");
    game.world()
        .stream_level(level.clone(), config, Vec3::new(4.0, 0.0, 16.0))
        .expect("the level streams");
    game
}

fn config(threads: usize) -> StreamConfig {
    StreamConfig {
        decode_threads: threads,
        ..StreamConfig::for_cells(CELL)
    }
}

fn walker_x(game: &Scheduler) -> f32 {
    let hero = game.world().tagged(Tag(0))[0];
    game.world().position(hero).expect("the walker").x
}

/// The world hash every `every` ticks over `ticks`.
fn walk(game: &mut Scheduler, ticks: u32, every: u32) -> Vec<u64> {
    (0..ticks / every)
        .map(|_| {
            game.step(every);
            game.world().store().hash()
        })
        .collect()
}

#[test]
fn cells_splice_around_the_walker_after_the_lead_and_unload_behind_it() {
    let level = baked(40);
    let mut game = game(&level, config(2));
    let world = game.world();
    let stats = world.stream_stats().expect("streaming");
    // Within two cells of the anchor: the first three columns of the strip.
    assert_eq!((stats.resident, stats.pending), (9, 0));
    assert_eq!(world.static_cells().len(), 9);
    // Two blocks a cell, and the walker.
    assert_eq!(world.entities().len(), 9 * 2 + 1);

    // Each tick it walks 2 m: cells come within reach as it goes, each
    // pending until `lead` ticks after the tick that saw it come. After `t`
    // steps, ticks `0..t` ran.
    let streamed = |game: &Scheduler| {
        let store = game.world().store();
        store.resource::<Streamed>().expect("streaming").clone()
    };
    let (mut seen, mut t) = (0, 0u64);
    while t < 60 {
        game.step(1);
        t += 1;
        for &(cell, due) in streamed(&game).pending() {
            assert!(due >= t && due < t + 6, "{cell:?} due at {due}, next {t}");
        }
        let next = streamed(&game)
            .pending()
            .iter()
            .find(|&&(_, d)| d == t)
            .copied();
        if let Some((cell, _)) = next {
            game.step(1);
            t += 1;
            assert!(streamed(&game).resident().contains(&cell), "{cell:?}");
            seen += 1;
        }
    }
    assert!(seen > 0);

    // On the far side of the strip only the cells around it are resident.
    game.step(1100);
    let x = walker_x(&game);
    assert!(x > 39.0 * CELL, "{x}");
    let world = game.world();
    let stats = world.stream_stats().unwrap();
    assert!(stats.resident <= 4 * 3, "{stats:?}");
    assert_eq!(world.static_cells().len(), stats.resident);
    assert_eq!(world.entities().len(), stats.resident * 2 + 1);
    // Unloaded as they were baked: none stays dormant.
    assert_eq!((stats.dormant, stats.dormant_bytes), (0, 0));
}

#[test]
fn the_world_is_the_same_on_every_number_of_decode_threads_and_with_a_slow_decode() {
    let level = baked(24);
    let one = walk(&mut game(&level, config(1)), 480, 20);
    let eight = walk(&mut game(&level, config(8)), 480, 20);
    let inline = walk(&mut game(&level, config(0)), 480, 20);
    assert_eq!(one, eight);
    assert_eq!(one, inline);

    let slow = StreamConfig {
        decode_delay: Some(Duration::from_millis(3)),
        prefetch: CELL,
        ..config(2)
    };
    let mut game = game(&level, slow);
    assert_eq!(walk(&mut game, 480, 20), one, "it waits, never diverges");
    let stats = game.world().stream_stats().unwrap();
    assert!(stats.stalls > 0, "{stats:?}");
}

#[test]
fn a_changed_cell_stays_dormant_and_comes_back_as_it_went() {
    let level = baked(30);
    let mut game = game_of(AND_BACK, &level, config(2));
    let at_crate = |game: &Scheduler| {
        let world = game.world();
        let entities = world.entities();
        entities
            .iter()
            .filter(|&&id| world.position(id) == Some(Vec3::new(20.0, 1.0, 20.0)))
            .count()
    };
    game.step(2);
    assert_eq!(at_crate(&game), 1, "the crate promoted to a block");
    game.step(380);
    let stats = game.world().stream_stats().unwrap();
    assert_eq!(stats.dormant, 1, "the first cell changed: {stats:?}");
    assert!(stats.dormant_bytes > 0);
    assert_eq!(at_crate(&game), 0, "unloaded with its cell");

    // Back at the start, the cell is as it went, not as baked.
    game.step(60);
    let stats = game.world().stream_stats().unwrap();
    assert_eq!(stats.dormant, 0, "{stats:?}");
    assert_eq!(at_crate(&game), 1);
    let first = game
        .world()
        .static_cells()
        .into_iter()
        .find(|c| c.0 == Some((0, 0)))
        .expect("the first cell");
    let removed = game
        .world()
        .store()
        .resource::<viso_game::StaticCells>()
        .unwrap()
        .cells()
        .iter()
        .find(|c| c.cell == first.0)
        .unwrap()
        .removed
        .len();
    assert_eq!(removed, 1, "the crate's box stays removed");
    // A rollback session's snapshot carries the dormant cell as bytes.
    let mut other = game_of(AND_BACK, &level, config(0));
    other.step(382);
    let snapshot = other.snapshot();
    let mut restored = game_of(AND_BACK, &level, config(1));
    restored.restore(&snapshot);
    restored.step(60);
    other.step(60);
    assert_eq!(
        restored.world().store().hash(),
        other.world().store().hash()
    );
    assert_eq!(at_crate(&restored), 1);
}

#[test]
fn a_rollback_across_splices_and_unloads_replays_the_same_world() {
    let level = baked(24);
    let mut game = game(&level, config(2));
    game.step(100);
    let snapshot = game.snapshot();
    let ahead = walk(&mut game, 200, 10);
    game.restore(&snapshot);
    assert_eq!(walk(&mut game, 200, 10), ahead);

    // A fresh game restored from the snapshot replays it too.
    let mut other = self::game(&level, config(1));
    other.restore(&snapshot);
    assert_eq!(walk(&mut other, 200, 10), ahead);
}

#[test]
fn memory_stays_flat_over_a_long_walk() {
    let level = baked(64);
    let mut game = game(&level, config(2));
    game.step(300);
    let early = (
        game.world().store().tables(),
        game.world().store().bytes(),
        game.world().stream_stats().unwrap().images,
    );
    game.step(600);
    let late = (
        game.world().store().tables(),
        game.world().store().bytes(),
        game.world().stream_stats().unwrap().images,
    );
    assert!(walker_x(&game) > 50.0 * CELL);
    assert!(late.0 <= early.0, "tables {early:?} -> {late:?}");
    assert!(late.1 <= early.1 * 5 / 4, "bytes {early:?} -> {late:?}");
    assert!(late.2 <= early.2 + 6, "images {early:?} -> {late:?}");
}

#[test]
fn dormant_cells_past_the_budget_are_encoded_off_the_tick_and_the_world_is_the_same() {
    let level = baked(30);
    let over = |threads| StreamConfig {
        dormant_bytes: 0,
        ..config(threads)
    };
    let mut kept = game_of(AND_BACK, &level, config(2));
    let mut workers = game_of(AND_BACK, &level, over(2));
    let mut inline = game_of(AND_BACK, &level, over(0));
    for game in [&mut kept, &mut workers, &mut inline] {
        game.step(382);
    }
    let held = |game: &Scheduler| game.world().stream_stats().unwrap().dormant_bytes;
    assert_eq!(kept.world().stream_stats().unwrap().dormant, 1);
    // Inline, encoded at once; on the workers, a few ticks on.
    assert!(
        held(&inline) < held(&kept),
        "{} {}",
        held(&inline),
        held(&kept)
    );
    for _ in 0..50 {
        if held(&workers) < held(&kept) {
            break;
        }
        workers.step(1);
        kept.step(1);
        inline.step(1);
    }
    assert_eq!(held(&workers), held(&inline));
    let hash = |game: &Scheduler| game.world().store().hash();
    assert_eq!(hash(&workers), hash(&kept));
    assert_eq!(hash(&inline), hash(&kept));
    // Back at the start, each comes back as it went.
    for game in [&mut kept, &mut workers, &mut inline] {
        game.step(60);
    }
    assert_eq!(hash(&workers), hash(&kept));
    assert_eq!(hash(&inline), hash(&kept));
}

#[test]
fn a_spliced_image_is_kept_until_the_session_confirms_past_its_splice() {
    let level = baked(40);
    let mut free = game(&level, config(0));
    let mut held = game(&level, config(0));
    held.world().confirm_tick(0);
    free.step(600);
    held.step(600);
    let images = |game: &Scheduler| game.world().stream_stats().unwrap().images;
    // Unconfirmed, every image spliced since tick 0 stays.
    assert!(
        images(&held) > images(&free) + 10,
        "{} {}",
        images(&held),
        images(&free)
    );
    held.world().confirm_tick(600);
    held.step(1);
    free.step(1);
    assert_eq!(images(&held), images(&free));
    assert_eq!(held.world().store().hash(), free.world().store().hash());
}

#[test]
fn resident_cells_bounds_the_cells_held_to_the_nearest() {
    let level = baked(40);
    let four = StreamConfig {
        resident_cells: Some(4),
        ..config(2)
    };
    let mut game = game(&level, four);
    let streamed = |game: &Scheduler| {
        let store = game.world().store();
        store.resource::<Streamed>().expect("streaming").clone()
    };
    // The walker's cell and the three nearest it: across the strip, then
    // ahead.
    assert_eq!(
        streamed(&game).resident(),
        [(0, -1), (0, 0), (0, 1), (1, 0)]
    );
    assert_eq!(game.world().entities().len(), 4 * 2 + 1);
    let counted = game.counters().cells;
    assert_eq!((counted.resident, counted.dormant), (4, 0));
    for _ in 0..300 {
        game.step(1);
        let s = streamed(&game);
        assert!(s.resident().len() + s.pending().len() <= 4, "{s:?}");
        let x = walker_x(&game);
        let cell = ((x / CELL).floor() as i32, 0);
        // The cell it walks in comes no later than the lead.
        let held = s.resident().contains(&cell) || s.pending().iter().any(|&(c, _)| c == cell);
        assert!(held, "{cell:?} at {x}: {s:?}");
    }
    assert!(walker_x(&game) > 2.0 * CELL);
    assert_eq!(
        game.counters().cells.resident,
        streamed(&game).resident().len()
    );
}

#[test]
fn a_modules_world_budget_configures_its_streaming() {
    let module = (*module()).clone().with_budget(viso_behavior::WorldBudget {
        stream_lead: Some(3),
        resident_cells: Some(16),
        prefetch_radius: Some(200),
        decode_threads: Some(0),
        dormant_bytes: Some(1 << 20),
        ..Default::default()
    });
    let config = StreamConfig::for_module(&module).expect("a cell size");
    assert_eq!(
        (
            config.lead,
            config.resident_cells,
            config.prefetch,
            config.decode_threads
        ),
        (3, Some(16), 200.0, 0)
    );
    assert_eq!(config.dormant_bytes, 1 << 20);
    let plain = StreamConfig::for_module(&module.with_budget(Default::default())).unwrap();
    assert_eq!(plain, StreamConfig::for_cells(CELL));
    let flat = (*module_of(WALKER)).clone().with_cell_size(None);
    assert!(StreamConfig::for_module(&flat).is_none());
}

#[test]
fn a_reloaded_bake_splices_its_changed_cells_again_and_keeps_the_rest() {
    let level = baked(40);
    let mut game = game(&level, config(2));
    game.step(2);
    let blocks_in = |game: &Scheduler, column: i32| -> Vec<(viso_game::EntityId, f32)> {
        let world = game.world();
        let mut out: Vec<_> = world
            .entities()
            .into_iter()
            .filter_map(|id| Some((id, world.position(id)?)))
            .filter(|(_, at)| (at.x / CELL).floor() as i32 == column && at.y < 1.0)
            .map(|(id, at)| (id, at.x))
            .collect();
        out.sort_by(|a, b| a.1.total_cmp(&b.1));
        out
    };
    let kept = blocks_in(&game, 0);
    let before = blocks_in(&game, 1);
    assert_eq!(before.len(), 6);
    let hash = game.world().store().hash();

    // Column 1's blocks move a metre: its three cells change, the rest not.
    let moved = Arc::new(
        level::bake(&module(), &strip_moving(40, Some(1)), &mut NoCache)
            .expect("a bake")
            .level,
    );
    let report = game.world().reload_level(moved.clone()).expect("a reload");
    assert_eq!(report.respliced, [(1, -1), (1, 0), (1, 1)]);
    assert!(report.dropped.is_empty() && report.removed.is_empty());
    assert_eq!(
        blocks_in(&game, 0),
        kept,
        "unchanged cells keep their entities"
    );
    let after = blocks_in(&game, 1);
    assert_eq!(after.len(), 6);
    for ((_, a), (_, b)) in before.iter().zip(&after) {
        assert_eq!(*b, a + 1.0);
    }
    assert_ne!(game.world().store().hash(), hash);
    // It streams on from the new bake.
    game.step(60);
    assert!(game.faults().is_empty(), "{:?}", game.faults());

    // A shorter strip takes out what it no longer has; a bake against other
    // layouts is a world rebuild.
    let mut game2 = self::game(&level, config(2));
    let short = baked(1);
    let report = game2.world().reload_level(short).expect("a reload");
    assert_eq!(
        report.removed,
        [(1, -1), (1, 0), (1, 1), (2, -1), (2, 0), (2, 1)]
    );
    assert_eq!(game2.world().stream_stats().unwrap().resident, 3);
    game2.step(5);
    let other = Arc::new(
        level::bake(&module_of(AND_BACK), &strip(4), &mut NoCache)
            .expect("a bake")
            .level,
    );
    if other.layouts != level.layouts {
        assert_eq!(
            game2.world().reload_level(other),
            Err(viso_game::StreamError::Layouts)
        );
    }
}

#[test]
fn a_rollback_to_before_a_level_reload_streams_on_from_the_new_bake() {
    let level = baked(40);
    let mut game = game(&level, config(2));
    game.step(2);
    let column = |game: &Scheduler, column: i32| -> Vec<f32> {
        let world = game.world();
        let mut out: Vec<f32> = world
            .entities()
            .into_iter()
            .filter_map(|id| world.position(id))
            .filter(|at| (at.x / CELL).floor() as i32 == column && at.y < 1.0)
            .map(|at| at.x)
            .collect();
        out.sort_by(f32::total_cmp);
        out
    };
    let before = column(&game, 1);
    let snapshot = game.snapshot();
    let moved = Arc::new(
        level::bake(&module(), &strip_moving(40, Some(1)), &mut NoCache)
            .expect("a bake")
            .level,
    );
    game.world().reload_level(moved).expect("a reload");
    let reloaded = column(&game, 1);
    // Back to a world of the old bake: the next step brings it to the new.
    game.restore(&snapshot);
    assert_eq!(column(&game, 1), before);
    game.step(1);
    assert_eq!(column(&game, 1), reloaded);
    let stats = game.world().stream_stats().expect("streams");
    assert!(!stats.stopped);
    game.step(30);
    assert!(game.faults().is_empty(), "{:?}", game.faults());
}

/// The walker of [`WALKER`], the origin brought to its cell whenever it is
/// more than a cell away.
const RECENTRED: &str = r#"
import viso::game::{Startup, GameStart, FixedUpdate, FixedFrame, Bundle, GameTag};
import viso::math::Vec3F32;

system Walk implements Startup + FixedUpdate {
    action startup(cx: GameStart) {
        cx.spawn(Bundle::player().at(Vec3F32::new(4.0f32, 0.9f32, 16.0f32)).tag(GameTag::player));
    }

    action fixed_update(frame: FixedFrame) {
        for id in frame.world.tagged(GameTag::player) {
            let at = frame.world.position(id);
            frame.physics.teleport(id, Vec3F32::new(at.x + 2.0f32, 0.9f32, at.z));
            let _asked = frame.world.recentre(at, 1);
        }
    }
}
"#;

#[test]
fn a_world_whose_origin_follows_the_walker_streams_the_cells_it_would_at_the_origin() {
    let level = baked(30);
    let mut plain = game(&level, config(0));
    let mut moved = game_of(RECENTRED, &level, config(0));
    let streamed = |game: &Scheduler| {
        let store = game.world().store();
        let s = store.resource::<Streamed>().expect("streaming").clone();
        // A cell taken out under a moved origin no longer hashes as baked:
        // it stays dormant, which only costs what it holds.
        s.resident().to_vec()
    };
    for _ in 0..40 {
        plain.step(10);
        moved.step(10);
        let origin = moved.world().origin();
        assert_eq!(walker_x(&moved) + origin.x, walker_x(&plain));
        assert_eq!(streamed(&moved), streamed(&plain));
        assert_eq!(
            moved.world().entities().len(),
            plain.world().entities().len()
        );
        // The static cells are the same, each renumbered and moved.
        let cells = |game: &Scheduler| {
            let mut boxes: Vec<[i64; 3]> = game
                .world()
                .static_cells()
                .into_iter()
                .flat_map(|(_, _, data)| data.expect("held").boxes.clone())
                .map(|b| b.at.map(|v| v as i64))
                .collect();
            boxes.sort_unstable();
            boxes
        };
        let shifted: Vec<[i64; 3]> = {
            let mut b: Vec<[i64; 3]> = cells(&moved)
                .into_iter()
                .map(|[x, y, z]| [x + origin.x as i64, y, z + origin.z as i64])
                .collect();
            b.sort_unstable();
            b
        };
        assert_eq!(shifted, cells(&plain));
    }
    let origin = moved.world().origin();
    assert!(origin.x >= 10.0 * CELL, "{origin:?}");
    // Near the origin, wherever along the strip it is.
    assert!(walker_x(&moved).abs() < 2.0 * CELL, "{}", walker_x(&moved));
}

#[test]
fn a_rollback_across_a_rebase_replays_the_same_world() {
    let level = baked(24);
    let mut game = game_of(RECENTRED, &level, config(2));
    game.step(30);
    let snapshot = game.snapshot();
    let ahead = walk(&mut game, 200, 10);
    assert_ne!(game.world().origin(), Vec3::ZERO);
    game.restore(&snapshot);
    assert_eq!(walk(&mut game, 200, 10), ahead);
}
