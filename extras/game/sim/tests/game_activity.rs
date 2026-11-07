//! Active regions: the default writer sets each region's activity from its
//! distance to the player, `.vs` queries yield the active regions' rows (each
//! reduced one on its own ticks, every row with `.all_regions()`), and the
//! physics step leaves a dormant region's bodies standing.

use std::rc::Rc;

use viso_behavior::{Budget, CellSize, Module, Vm};
use viso_dsl::frontend::{Origin, compile_file_in};
use viso_game::storage::{Activities, Activity, ComponentId, RegionGrid};
use viso_game::{ActivityConfig, Scheduler};

const CELL: f32 = 32.0;

const COUNTING: &str = r#"
import viso::game::{Startup, GameStart, FixedUpdate, FixedFrame, Bundle, GameTag};
import viso::math::Vec3F32;

@derive(Component)
record Ticker { n: I64 }

@derive(Component)
record Counts { live: I64; all: I64 }

export system Count implements Startup + FixedUpdate {
    action startup(cx: GameStart) {
        cx.spawn(Bundle::player().at(Vec3F32::new(5.0f32, 3.0f32, 5.0f32)).tag(GameTag::player));
        for i in 0..20 {
            let at = Vec3F32::new((i as F32) * 32.0f32 + 5.0f32, 3.0f32, 5.0f32);
            cx.spawn(Bundle::character(Vec3F32::new(1.0f32, 1.0f32, 1.0f32)).at(at).with(Ticker { n: 0 }));
        }
        let id = cx.world.create();
        cx.world.set(id, Counts { live: 0, all: 0 });
    }

    action fixed_update(frame: FixedFrame) {
        let world = frame.world;
        let live = world.query::<Ticker>().count();
        let all = world.query::<Ticker>().all_regions().count();
        world.query::<Ticker>().update(|t| Ticker { n: t.n + 1 });
        world.query::<Counts>().update(|c| Counts { live: live, all: all });
    }
}
"#;

fn game() -> Scheduler {
    let origin = Origin {
        package: "app".to_owned(),
        module: vec!["main".to_owned()],
        language: None,
        ..Default::default()
    };
    let compiled = compile_file_in(COUNTING, &origin, viso_game::natives());
    let errors: Vec<_> = compiled.errors().collect();
    assert!(errors.is_empty(), "{errors:#?}");
    let module = compiled.behavior.bytecode().expect("bytecode");
    let module: Module = module.with_tick_rate(60).expect("a tick rate");
    let module = Rc::new(
        module
            .with_cell_size(CellSize::new(CELL))
            .with_reduced_every(4),
    );
    let budget = Budget {
        native_calls: 1 << 20,
        ..Budget::default()
    };
    let mut vm = Vm::new(module, budget);
    vm.link(&viso_game::natives(), &[]).expect("link");
    Scheduler::new(vm).expect("a game")
}

fn field(game: &Scheduler, name: &str, f: usize) -> Vec<i64> {
    let store = game.world().store();
    let c: ComponentId = store.component_named(name).expect("registered");
    let mut out: Vec<(f32, i64)> = Vec::new();
    for t in store.matching(&[c], &[]).collect::<Vec<_>>() {
        let table = store.table(t);
        for p in 0..table.pages() {
            for &id in table.entities(p) {
                let x = game.world().position(id).map_or(0.0, |v| v.x);
                out.push((x, store.field::<i64>(id, c, f).unwrap()));
            }
        }
    }
    out.sort_by(|a, b| a.0.total_cmp(&b.0));
    out.into_iter().map(|(_, n)| n).collect()
}

#[test]
fn queries_follow_the_activity_the_player_sets() {
    let mut game = game();
    game.step(1);
    assert_eq!(field(&game, "main::Counts", 0), [20], "no activities: all");
    let config = ActivityConfig::for_module(game.vm().module()).expect("a cell size");
    assert_eq!(config, ActivityConfig::for_cells(CELL));
    game.world().set_activity(Some(config));
    {
        let store = game.world().store();
        let a = store.resource::<Activities>().expect("written");
        // Within 48 m of the player active, within 96 m reduced.
        assert_eq!(a.of(RegionGrid::region(0, 0)), Activity::Active);
        assert_eq!(a.of(RegionGrid::region(1, 0)), Activity::Active);
        assert_eq!(a.of(RegionGrid::region(2, 0)), Activity::Reduced);
        assert_eq!(a.of(RegionGrid::region(3, 0)), Activity::Reduced);
        assert_eq!(a.of(RegionGrid::region(4, 0)), Activity::Dormant);
    }
    // The counters: 20 cells hold rows, the two nearest the player active.
    let cells = game.counters().cells;
    assert_eq!((cells.resident, cells.active, cells.dormant), (20, 2, 0));
    let start = field(&game, "main::Ticker", 0);
    let mut lives = Vec::new();
    for _ in 0..40 {
        game.step(1);
        lives.push(field(&game, "main::Counts", 0)[0]);
        assert_eq!(field(&game, "main::Counts", 1), [20], "all regions");
    }
    // The two reduced regions one tick in four each, on ticks of their own.
    assert!(lives.iter().all(|&n| (2..=4).contains(&n)), "{lives:?}");
    assert_eq!(lives.iter().map(|n| n - 2).sum::<i64>(), 20, "{lives:?}");
    assert!(lives.iter().filter(|&&n| n > 2).count() > 10, "{lives:?}");
    // The active cells' tickers counted every tick, the reduced ones one in
    // four, the dormant ones not at all.
    let n = field(&game, "main::Ticker", 0);
    let ran: Vec<i64> = n.iter().zip(&start).map(|(a, b)| a - b).collect();
    assert_eq!(&ran[..2], [40, 40]);
    assert_eq!(&ran[2..4], [10, 10]);
    assert!(ran[4..].iter().all(|&r| r == 0), "{ran:?}");

    // The dormant cells' characters stood in the air from the tick their
    // regions went dormant; the active ones fell.
    let world = game.world();
    let mut heights: Vec<(f32, f32)> = world
        .entities()
        .into_iter()
        .filter_map(|id| world.position(id))
        .map(|p| (p.x, p.y))
        .collect();
    heights.sort_by(|a, b| a.0.total_cmp(&b.0));
    let far = heights.last().unwrap();
    assert!(far.1 > 2.99, "dormant: {heights:?}");
    assert!(heights[0].1 < 3.0, "active: {heights:?}");

    // Stopping makes every region active again.
    game.world().set_activity(None);
    game.step(1);
    assert_eq!(field(&game, "main::Counts", 0), [20]);
}

#[test]
fn the_activities_are_part_of_the_revision() {
    let mut game = game();
    game.world()
        .set_activity(Some(ActivityConfig::for_cells(CELL)));
    game.step(5);
    let snapshot = game.snapshot();
    let ahead: Vec<u64> = (0..20)
        .map(|_| {
            game.step(1);
            game.world().store().hash()
        })
        .collect();
    game.restore(&snapshot);
    let again: Vec<u64> = (0..20)
        .map(|_| {
            game.step(1);
            game.world().store().hash()
        })
        .collect();
    assert_eq!(again, ahead);
    assert!(game.world().store().resource::<Activities>().is_some());
}
