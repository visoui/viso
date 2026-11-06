//! Render slots: a drawn entity keeps its slot from spawn to despawn while
//! other rows swap-remove around it, a sync writes only what changed (none
//! on a still frame), a frame interpolates only what moved in the latest
//! tick, and the slots draw what the world's own extraction does.

use std::collections::BTreeMap;
use std::rc::Rc;

use viso_behavior::{Budget, Vm};
use viso_dsl::frontend::{Origin, compile_file_for};
use viso_game::schedule::{FixedUpdate, Query, Res, With};
use viso_game::storage::Commands;
use viso_game::{Character, EntityId, Extracted, FixedTime, Rebuild, RenderSlots, Scheduler};
use viso_math::Vec3;

const LEVEL: &str = r#"
import viso::game::{Startup, GameStart, Bundle}
import viso::math::Vec3F32

export system Level implements Startup {
    action startup(cx: GameStart) {
        let tile = Vec3F32::new(1.0f32, 1.0f32, 1.0f32)
        for i in 0..400 {
            cx.spawn(Bundle::block(tile).at(Vec3F32::new((i % 40) as F32, 0.0f32, (i / 40) as F32)))
        }
        for i in 0..12 {
            cx.spawn(Bundle::player().at(Vec3F32::new((i * 3) as F32 + 0.25f32, 1.4f32, 4.0f32)))
        }
    }
}
"#;

fn walk(mut q: Query<&mut Character>, time: Res<FixedTime>) {
    // The characters walk for 20 ticks, then stand.
    if time.tick < 20 {
        for mut c in q.iter_mut() {
            c.walk += Vec3::new(1.0, 0.0, 0.0);
        }
    }
}

/// Despawns the first character at tick 8: the last row of its page swaps
/// into its place.
fn cull(cmds: &mut Commands, q: Query<EntityId, With<Character>>, time: Res<FixedTime>) {
    if time.tick == 8
        && let Some(id) = q.iter().next()
    {
        cmds.despawn(id);
    }
}

fn game() -> Scheduler {
    let origin = Origin {
        package: "app".to_owned(),
        module: vec!["main".to_owned()],
        language: None,
        ..Default::default()
    };
    let compiled = compile_file_for(LEVEL, &origin, viso_game::natives(), Default::default());
    let errors: Vec<_> = compiled.errors().collect();
    assert!(errors.is_empty(), "{errors:#?}");
    let module = Rc::new(compiled.behavior.bytecode().expect("bytecode"));
    let mut vm = Vm::new(
        module,
        Budget {
            instructions: 1 << 32,
            native_calls: u32::MAX,
            ..Budget::default()
        },
    );
    vm.link(&viso_game::natives(), &[]).expect("link");
    let mut game = Scheduler::new(vm).expect("start");
    game.add_systems(FixedUpdate, walk);
    game.add_systems(FixedUpdate, cull);
    game.rebuild_world(Rebuild::Fresh).expect("restarts");
    game
}

fn by_id(drawn: &[Extracted]) -> BTreeMap<EntityId, Vec3> {
    drawn.iter().map(|e| (e.id, e.position)).collect()
}

/// The slots draw what the world's extraction draws, entity for entity.
fn same_as_extract(game: &Scheduler, slots: &RenderSlots, alpha: f32) {
    let (mut a, mut b) = (Vec::new(), Vec::new());
    game.world().extract(alpha, &mut a);
    slots.draw(alpha, &mut b);
    let (a, b) = (by_id(&a), by_id(&b));
    let diff: Vec<_> = a
        .iter()
        .filter(|(id, p)| b.get(id) != Some(p))
        .map(|(id, p)| (*id, *p, b.get(id).copied()))
        .collect();
    assert!(
        diff.is_empty() && a.len() == b.len(),
        "at alpha {alpha}: {diff:?} ({} vs {})",
        a.len(),
        b.len()
    );
}

#[test]
fn slots_stay_put_through_swap_removes_and_write_only_what_changed() {
    let mut game = game();
    let mut slots = RenderSlots::default();
    game.step(1);
    assert_eq!(
        slots.sync(game.world()),
        412,
        "the first sync writes every slot"
    );
    assert_eq!(
        slots.sync(game.world()),
        0,
        "a frame with no tick writes nothing"
    );
    same_as_extract(&game, &slots, 0.5);

    game.step(6);
    slots.sync(game.world());
    let mut drawn = Vec::new();
    slots.draw(1.0, &mut drawn);
    let characters: Vec<EntityId> = drawn
        .iter()
        .filter(|e| e.kind == viso_game::BodyKind::Character)
        .map(|e| e.id)
        .collect();
    assert_eq!(characters.len(), 12);
    let before: Vec<_> = characters.iter().map(|&id| slots.slot_of(id)).collect();
    // Only the walking characters moved in the latest tick.
    assert_eq!(slots.moving().len(), 12);
    assert_eq!(slots.written().len(), 12);

    // Tick 8 despawns one; the one swapped into its row keeps its slot and
    // goes on interpolating from where it was.
    game.step(2);
    slots.sync(game.world());
    let gone: Vec<_> = characters
        .iter()
        .filter(|&&id| !game.world().store().contains(id))
        .collect();
    assert_eq!(gone.len(), 1);
    for (id, slot) in characters.iter().zip(&before) {
        if game.world().store().contains(*id) {
            assert_eq!(slots.slot_of(*id), *slot, "{id:?} kept its slot");
        } else {
            assert_eq!(slots.slot_of(*id), None);
            assert!(!slots.slots()[slot.unwrap() as usize].live);
        }
    }
    for alpha in [0.0, 0.25, 1.0] {
        same_as_extract(&game, &slots, alpha);
    }

    // Standing from tick 20: once the last step settles, a tick writes no
    // slot and nothing interpolates.
    game.step(16);
    slots.sync(game.world());
    game.step(1);
    assert_eq!(slots.sync(game.world()), 0, "a still tick writes nothing");
    assert!(slots.moving().is_empty());
    same_as_extract(&game, &slots, 0.5);

    // The culling grid: the characters' row of cells, then all.
    let near = slots.visible([0.0, 0.0], [15.0, 15.0]).len();
    let all = slots.visible([-100.0, -100.0], [100.0, 100.0]).len();
    assert!(near > 0 && near < all, "{near} of {all}");
    assert_eq!(all, 411);

    // A restore reads every page again but writes only what differs: for
    // a world at rest, nothing, each body keeping its slot.
    let kept: Vec<_> = characters.iter().map(|&id| slots.slot_of(id)).collect();
    let snapshot = game.snapshot();
    game.step(1);
    game.restore(&snapshot);
    assert_eq!(slots.sync(game.world()), 0, "nothing differs");
    let now: Vec<_> = characters.iter().map(|&id| slots.slot_of(id)).collect();
    assert_eq!(now, kept);
    same_as_extract(&game, &slots, 0.5);
}
