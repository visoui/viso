//! Bodies collide with a world's voxel terrain: they fall onto its ground,
//! into the bowls carved out of it and onto the blocks raised on it, and a
//! ray meets the surface they stand on.

use std::rc::Rc;

use viso_behavior::{Budget, Module, Vm};
use viso_dsl::frontend::{Origin, compile_file_for};
use viso_game::{QueryShape, Scheduler};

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
