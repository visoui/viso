//! A rigid world's bodies collide with the voxel terrain: a hero stands on
//! its ground, at the bottom of a bowl carved out of it and on a block raised
//! on it, a box falls onto it, and a world saved with the terrain's chunks
//! steps on bit for bit once restored, its chunk meshes carried once by
//! content hash beside the state.

use std::rc::Rc;

use viso_behavior::{Budget, Vm};
use viso_dsl::frontend::{Origin, compile_file_in};
use viso_game::{GameSnapshot, Scheduler};
use viso_game_rigid::Rigid;

const SOURCE: &str = r#"
import viso::game::{Startup, GameStart, FixedUpdate, FixedFrame, Bundle};
import viso::game::kit::{VoxelOp, VoxelShape};
import viso::game::physics::Shape;
import viso::math::Vec3F32;

system Dig implements Startup + FixedUpdate {
    action startup(cx: GameStart) {
        cx.spawn(Bundle::player().at(Vec3F32::new(10.0f32, 3.0f32, 0.0f32)));
        cx.spawn(Bundle::player().at(Vec3F32::new(0.0f32, 3.0f32, 0.0f32)));
        cx.spawn(Bundle::player().at(Vec3F32::new(6.0f32, 3.0f32, 0.0f32)));
        let unit = Vec3F32::new(1.0f32, 1.0f32, 1.0f32);
        cx.spawn(Bundle::rigid(Shape::cuboid(unit)).at(Vec3F32::new(-6.0f32, 3.0f32, 0.0f32)));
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
    let compiled = compile_file_in(SOURCE, &origin, viso_game::natives());
    let errors: Vec<_> = compiled.errors().collect();
    assert!(errors.is_empty(), "{errors:#?}");
    let module = compiled.behavior.bytecode().expect("bytecode");
    let module = Rc::new(module.with_tick_rate(60).expect("a tick rate"));
    let mut vm = Vm::new(module, Budget::default());
    vm.link(&viso_game::natives(), &[]).expect("link");
    Scheduler::with_physics(vm, 3, Box::new(Rigid::new())).expect("a game")
}

/// The position of the body nearest `x` across.
fn at(game: &Scheduler, x: f32) -> [f32; 3] {
    let world = game.world();
    world
        .entities()
        .into_iter()
        .filter_map(|e| world.position(e))
        .map(|p| p.to_array())
        .min_by(|a, b| (a[0] - x).abs().total_cmp(&(b[0] - x).abs()))
        .expect("a body")
}

fn heights(game: &Scheduler) -> [f32; 4] {
    [10.0, 0.0, 6.0, -6.0].map(|x| at(game, x)[1])
}

#[test]
fn bodies_stand_on_the_voxel_ground_in_its_bowl_and_on_its_block() {
    let mut game = started();
    game.step(180);
    let [ground, bowl, block, crate_] = heights(&game);
    // The heroes' centres stand 0.9 above their feet; the box's half a metre
    // above its bottom.
    assert!((ground - 0.9).abs() < 0.15, "{ground} on the ground");
    assert!((bowl + 1.6).abs() < 0.25, "{bowl} in the bowl");
    assert!((block - 1.9).abs() < 0.15, "{block} on the block");
    assert!(
        (crate_ - 0.5).abs() < 0.15,
        "{crate_} the box on the ground"
    );
}

#[test]
fn a_world_saved_with_its_voxel_chunks_steps_on_bit_for_bit() {
    let mut game = started();
    game.step(20);
    let saved = game.snapshot();
    assert!(!saved.degraded(), "the rigid world saves");
    let ahead: Vec<u64> = (0..120)
        .map(|_| {
            game.step(1);
            game.snapshot().hash()
        })
        .collect();
    let mut other = started();
    other.step(3);
    assert!(!other.restore(&saved).degraded);
    let again: Vec<u64> = (0..120)
        .map(|_| {
            other.step(1);
            other.snapshot().hash()
        })
        .collect();
    assert_eq!(again, ahead);
    assert_eq!(
        heights(&other).map(f32::to_bits),
        heights(&game).map(f32::to_bits)
    );
}

#[test]
fn a_saved_world_names_its_chunk_meshes_and_its_encoding_carries_them_whole() {
    let mut game = started();
    game.step(20);
    let saved = game.snapshot();
    let blobs = saved.physics_blobs();
    assert!(!blobs.is_empty(), "the chunk meshes are named, not inline");
    assert!(blobs.windows(2).all(|w| w[0].hash < w[1].hash));
    // Each blob is kept once: a second save shares the same bytes.
    let again = game.snapshot();
    for (a, b) in blobs.iter().zip(again.physics_blobs()) {
        assert_eq!(a.hash, b.hash);
        assert!(std::sync::Arc::ptr_eq(&a.bytes, &b.bytes));
    }
    // An encoded save holds its blobs, so it loads into a fresh engine.
    let bytes = saved.encode();
    let decoded = GameSnapshot::decode(&bytes).expect("decodes");
    assert_eq!(decoded.hash(), saved.hash());
    assert_eq!(decoded.encode(), bytes);
    let mut other = started();
    assert!(!other.restore(&decoded).degraded);
    game.step(60);
    other.step(60);
    assert_eq!(other.snapshot().hash(), game.snapshot().hash());
}
