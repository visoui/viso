//! Spatial queries: `world.within(min, max)` and `query.within(min, max)`
//! keep the entities placed in the box, reading only the pages whose cached
//! bounds meet it, and agree with the same test made row by row.

use std::rc::Rc;

use viso_behavior::{Budget, CellSize, Module, Vm};
use viso_dsl::frontend::{Origin, compile_file_in};
use viso_game::storage::ComponentId;
use viso_game::{EntityId, Scheduler};
use viso_math::Vec3;

const NEAR: &str = r#"
import viso::game::{Startup, GameStart, FixedUpdate, FixedFrame, Bundle}
import viso::math::Vec3F32

@derive(Component)
record Ticker { n: I64 }

@derive(Component)
record Counts { near: I64; listed: I64 }

export system Near implements Startup + FixedUpdate {
    action startup(cx: GameStart) {
        for i in 0..400 {
            let at = Vec3F32::new((i as F32) * 2.0f32 + 0.5f32, 0.5f32, ((i % 7) as F32) * 3.0f32)
            cx.spawn(Bundle::block(Vec3F32::new(0.5f32, 0.5f32, 0.5f32)).at(at).with(Ticker { n: 0 }))
        }
        let id = cx.world.create()
        cx.world.set(id, Counts { near: 0, listed: 0 })
    }

    action fixed_update(frame: FixedFrame) {
        let world = frame.world
        let min = Vec3F32::new(100.0f32, 0.0f32, 0.0f32)
        let max = Vec3F32::new(300.0f32, 1.0f32, 9.0f32)
        let near = world.query::<Ticker>().all_regions().within(min, max).count()
        let mut listed = 0
        for id in world.within(min, max) { listed += 1 }
        world.query::<Ticker>().all_regions().within(min, max).update(|t| Ticker { n: t.n + 1 })
        world.query::<Counts>().update(|c| Counts { near: near, listed: listed })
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
    let compiled = compile_file_in(NEAR, &origin, viso_game::natives());
    let errors: Vec<_> = compiled.errors().collect();
    assert!(errors.is_empty(), "{errors:#?}");
    let module = compiled.behavior.bytecode().expect("bytecode");
    let module: Module = module.with_tick_rate(60).expect("a tick rate");
    let module = Rc::new(module.with_cell_size(CellSize::new(32.0)));
    let budget = Budget {
        native_calls: 1 << 20,
        ..Budget::default()
    };
    let mut vm = Vm::new(module, budget);
    vm.link(&viso_game::natives(), &[]).expect("link");
    Scheduler::new(vm).expect("a game")
}

fn field(game: &Scheduler, name: &str, f: usize) -> Vec<(EntityId, i64)> {
    let store = game.world().store();
    let c: ComponentId = store.component_named(name).expect("registered");
    let mut out = Vec::new();
    for t in store.matching(&[c], &[]).collect::<Vec<_>>() {
        let table = store.table(t);
        for p in 0..table.pages() {
            for &id in table.entities(p) {
                out.push((id, store.field::<i64>(id, c, f).unwrap()));
            }
        }
    }
    out
}

#[test]
fn a_box_keeps_the_entities_placed_in_it() {
    let mut game = game();
    game.step(3);
    assert!(game.faults().is_empty(), "{:?}", game.faults());
    let (min, max) = (Vec3::new(100.0, 0.0, 0.0), Vec3::new(300.0, 1.0, 9.0));
    let world = game.world();
    // Row by row: x in 100..=300 (i in 50..=149), z in 0..=9 (i % 7 <= 3).
    let mut want: Vec<EntityId> = world
        .entities()
        .into_iter()
        .filter(|&id| {
            world.position(id).is_some_and(|at| {
                (min.x..=max.x).contains(&at.x)
                    && (min.y..=max.y).contains(&at.y)
                    && (min.z..=max.z).contains(&at.z)
            })
        })
        .collect();
    let mut got = world.within(min, max);
    assert_eq!(got.len(), (50..150).filter(|i| i % 7 <= 3).count());
    want.sort_by_key(|id| id.index());
    got.sort_by_key(|id| id.index());
    assert_eq!(got, want);

    assert_eq!(
        field(&game, "main::Counts", 0)[0].1 as usize,
        want.len(),
        "query.within"
    );
    assert_eq!(
        field(&game, "main::Counts", 1)[0].1 as usize,
        want.len(),
        "world.within"
    );
    // `update` wrote the rows in the box, three ticks, and no other.
    for (id, n) in field(&game, "main::Ticker", 0) {
        assert_eq!(n, if want.contains(&id) { 3 } else { 0 }, "{id:?}");
    }
}
