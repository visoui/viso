//! Bodies collide with a world's voxel terrain: they fall onto its ground,
//! into the bowls carved out of it and onto the blocks raised on it, and a
//! ray meets the surface they stand on.

use std::rc::Rc;

use viso_behavior::{Budget, Module, Vm};
use viso_dsl::frontend::{Origin, compile_file_for};
use viso_game::kit::VoxelSync;
use viso_game::{GameSnapshot, QueryShape, Scheduler};

const SOURCE: &str = r#"
import viso::game::{Startup, GameStart, FixedUpdate, FixedFrame, Bundle};
import viso::game::kit::{VoxelOp, VoxelShape};
import viso::game::scene::{Scene, SceneKey};
import viso::math::Vec3F32;

const HEROES: Scene = Scene::new()
    .entity(Bundle::player().at(Vec3F32::new(10.0f32, 3.0f32, 0.0f32)), SceneKey::new("ground"))
    .entity(Bundle::player().at(Vec3F32::new(0.0f32, 3.0f32, 0.0f32)), SceneKey::new("bowl"))
    .entity(Bundle::player().at(Vec3F32::new(6.0f32, 3.0f32, 0.0f32)), SceneKey::new("block"));

system Dig implements Startup + FixedUpdate {
    state spawned = 0;
    action startup(cx: GameStart) {
        spawned = cx.spawn_scene(HEROES);
    }
    action fixed_update(frame: FixedFrame) {
        if frame.tick() == 0 {
            frame.kit.voxels(0.5, 0.0)
            frame.kit.voxel(VoxelOp::carve, VoxelShape::sphere, Vec3F32::new(0.0f32, 0.0f32, 0.0f32), Vec3F32::new(5.0f32, 5.0f32, 5.0f32), 0)
            frame.kit.voxel(VoxelOp::add, VoxelShape::box, Vec3F32::new(6.0f32, 0.5f32, 0.0f32), Vec3F32::new(2.0f32, 1.0f32, 2.0f32), 2)
        }
    }
}
"#;

fn started() -> Scheduler {
    let origin = Origin {
        package: "app".to_owned(),
        module: vec!["main".to_owned()],
        language: None,
        ..Default::default()
    };
    let compiled = compile_file_for(SOURCE, &origin, viso_game::natives(), Default::default());
    let errors: Vec<_> = compiled.errors().collect();
    assert!(errors.is_empty(), "{errors:#?}");
    let module: Module = compiled.behavior.bytecode().expect("bytecode");
    let module = module.with_tick_rate(60).expect("a tick rate");
    let mut vm = Vm::new(Rc::new(module), Budget::default());
    vm.link(&viso_game::natives(), &[]).expect("link");
    Scheduler::new(vm).expect("a game")
}

/// The feet of the hero standing nearest `x` across.
fn feet_at(game: &Scheduler, x: f32) -> f32 {
    let world = game.world();
    let p = world
        .entities()
        .into_iter()
        .filter_map(|e| world.position(e))
        .map(|p| p.to_array())
        .filter(|p| p[1] < 2.9)
        .min_by(|a, b| (a[0] - x).abs().total_cmp(&(b[0] - x).abs()))
        .expect("a hero");
    p[1] - 0.9
}

#[test]
fn bodies_stand_on_the_voxel_ground_in_its_bowl_and_on_its_block() {
    let mut game = started();
    game.step(180);
    // On the ground, at the bottom of the bowl carved 2.5 m deep, on top of
    // the block raised a metre.
    let (ground, bowl, block) = (
        feet_at(&game, 10.0),
        feet_at(&game, 0.0),
        feet_at(&game, 6.0),
    );
    assert!(ground.abs() < 0.1, "{ground} on the ground");
    assert!((bowl + 2.5).abs() < 0.2, "{bowl} in the bowl");
    assert!((block - 1.0).abs() < 0.1, "{block} on the block");
    // A ray down beside each hero meets the surface there: the ground, the
    // bowl's side, the block's top.
    let bowl_side = -(2.5f32 * 2.5 - 1.2 * 1.2).sqrt();
    for (x, expect) in [(11.5, 0.0), (1.2, bowl_side), (6.7, 1.0)] {
        let shape = QueryShape::Ray {
            from: [x, 20.0, 0.0],
            dir: [0.0, -1.0, 0.0],
            max: 40.0,
        };
        let hits = game.world().physics_query(shape).expect("a query");
        let hit = hits.last().expect("a hit");
        assert!(hit.entity.is_none() && hit.normal[1] > 0.3, "{hit:?}");
        assert!(
            (hit.point[1] - expect).abs() < 0.15,
            "{hit:?} at {x}, {expect}"
        );
    }
    // The same game steps the same.
    let mut again = started();
    again.step(180);
    assert_eq!(feet_at(&again, 0.0).to_bits(), bowl.to_bits());
}

const REUSED: &str = r#"
import viso::game::{FixedUpdate, FixedFrame, EntityId};
import viso::game::kit::{VoxelOp, VoxelShape};
import viso::math::Vec3F32;

system Dig implements FixedUpdate {
    state first: Option<EntityId> = Option::None;
    action fixed_update(frame: FixedFrame) {
        let t = frame.tick();
        if t == 0 {
            frame.kit.voxels(0.5, 0.0)
            first = Option::Some(frame.kit.voxel(VoxelOp::carve, VoxelShape::sphere, Vec3F32::new(0.0f32, 0.0f32, 0.0f32), Vec3F32::new(3.0f32, 3.0f32, 3.0f32), 0));
            frame.kit.voxel(VoxelOp::add, VoxelShape::box, Vec3F32::new(4.0f32, 0.5f32, 0.0f32), Vec3F32::new(2.0f32, 1.0f32, 2.0f32), 2)
        }
        if t == 2 {
            match first {
                Option::Some(h) => { frame.world.despawn(h); }
                Option::None => {}
            }
        }
        if t == 4 {
            frame.kit.voxel(VoxelOp::carve, VoxelShape::box, Vec3F32::new(4.0f32, 1.0f32, 0.0f32), Vec3F32::new(1.0f32, 1.0f32, 1.0f32), 0)
        }
        if t == 6 {
            frame.kit.voxel(VoxelOp::add, VoxelShape::sphere, Vec3F32::new(4.5f32, 1.0f32, 0.0f32), Vec3F32::new(1.0f32, 1.0f32, 1.0f32), 1)
        }
    }
}
"#;

fn reused() -> Scheduler {
    let origin = Origin {
        package: "app".to_owned(),
        module: vec!["main".to_owned()],
        language: None,
        ..Default::default()
    };
    let compiled = compile_file_for(REUSED, &origin, viso_game::natives(), Default::default());
    let errors: Vec<_> = compiled.errors().collect();
    assert!(errors.is_empty(), "{errors:#?}");
    let module: Module = compiled.behavior.bytecode().expect("bytecode");
    let module = module.with_tick_rate(60).expect("a tick rate");
    let mut vm = Vm::new(Rc::new(module), Budget::default());
    vm.link(&viso_game::natives(), &[]).expect("link");
    Scheduler::new(vm).expect("a game")
}

/// The field a fresh sync builds from the terrain `game` holds now.
fn fresh(game: &Scheduler) -> viso_game::voxel::VoxelField {
    let mut sync = VoxelSync::default();
    sync.update(&game.world().store());
    let mut field = sync.field().expect("a terrain").clone();
    field.take_dirty();
    field
}

#[test]
fn an_edit_in_a_reused_slot_applies_after_those_before_it() {
    let mut game = reused();
    let mut sync = VoxelSync::default();
    let step = |game: &mut Scheduler, sync: &mut VoxelSync| {
        game.step(1);
        let changed = sync.update(&game.world().store());
        (changed, sync.rebuilt())
    };
    let before: Vec<_> = (0..4).map(|_| step(&mut game, &mut sync)).collect();
    // Laid down, still, the despawned edit's field built again, still.
    assert_eq!(
        before,
        [(true, true), (false, false), (true, true), (false, false)]
    );
    let had = game.world().entities();
    assert_eq!(
        step(&mut game, &mut sync),
        (true, false),
        "the new edit applied alone"
    );
    let made: Vec<_> = game
        .world()
        .entities()
        .into_iter()
        .filter(|e| !had.contains(e))
        .collect();
    let [made] = made[..] else {
        panic!("one edit made: {made:?}");
    };
    // The new edit's entity took the despawned one's slot, below the
    // remaining edit's.
    assert!(had.iter().any(|&e| e > made), "{made:?} among {had:?}");
    let mut field = sync.field().expect("a terrain").clone();
    field.take_dirty();
    assert_eq!(field, fresh(&game));
}

#[test]
fn voxel_edits_apply_alike_across_a_restore_and_a_tick_run_again() {
    let mut game = reused();
    game.step(5);
    let mid = game.snapshot();
    game.step(3);
    let end = game.snapshot().hash();
    let field = fresh(&game);
    // Run again from the snapshot, in the same game and in another.
    game.restore(&mid);
    game.step(3);
    assert_eq!(game.snapshot().hash(), end);
    assert_eq!(fresh(&game), field);
    let mut other = reused();
    other.restore(&GameSnapshot::decode(&mid.encode()).expect("a snapshot"));
    other.step(3);
    assert_eq!(other.snapshot().hash(), end);
    assert_eq!(fresh(&other), field);
    // A sync kept across the restore lands where a fresh one does.
    let mut game = reused();
    let mut sync = VoxelSync::default();
    for _ in 0..8 {
        game.step(1);
        sync.update(&game.world().store());
    }
    game.restore(&mid);
    sync.update(&game.world().store());
    game.step(3);
    sync.update(&game.world().store());
    let mut kept = sync.field().expect("a terrain").clone();
    kept.take_dirty();
    assert_eq!(kept, field);
}
