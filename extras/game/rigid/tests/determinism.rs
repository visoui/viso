//! A rigid world steps to the same bits on every target: crates stacked and
//! knocked over, a ball rolling down a turned ramp, a hero walking up it and
//! shoving a crate, hashed at a few ticks against one golden list. The same
//! list holds under NEON (aarch64), SSE2 (x86_64) and the scalar fallback
//! (`--features viso-box3d/disable-simd`), in a debug build and a release
//! one; the server steps on one thread, so no thread count changes it.
//!
//! `VISO_BLESS=1` prints the hashes instead of checking them.

use std::rc::Rc;

use viso_behavior::{Budget, Vm};
use viso_dsl::frontend::{Origin, compile_file_in};
use viso_game::Scheduler;
use viso_game_rigid::Rigid;

const SCENE: &str = r#"
import viso::game::{Startup, GameStart, Bundle, FixedUpdate, FixedFrame, EntityId};
import viso::game::physics::Shape;
import viso::math::Vec3F32;

system Setup implements Startup + FixedUpdate {
    state ids: List<EntityId> = [];

    action startup(cx: GameStart) {
        cx.spawn(Bundle::block(Vec3F32::new(60.0f32, 1.0f32, 60.0f32)).at(Vec3F32::new(0.0f32, -0.5f32, 0.0f32)));
        cx.spawn(Bundle::block(Vec3F32::new(8.0f32, 0.5f32, 4.0f32)).turn(Vec3F32::new(0.0f32, 0.0f32, 1.0f32), 20.0f32).at(Vec3F32::new(6.0f32, 1.0f32, 0.0f32)));
        ids.push(cx.spawn(Bundle::player().at(Vec3F32::new(-2.0f32, 0.9f32, 0.0f32))));
        ids.push(cx.spawn(Bundle::rigid(Shape::ball(0.3f32)).at(Vec3F32::new(8.5f32, 4.0f32, 0.0f32))));
        let unit = Vec3F32::new(1.0f32, 1.0f32, 1.0f32);
        for i in 0..4 {
            for j in 0..3 {
                ids.push(cx.spawn(Bundle::rigid(Shape::cuboid(unit)).density(1.0f32 + j as F32).at(Vec3F32::new(-6.0f32 + 1.01f32 * j as F32, 0.5f32 + i as F32, -3.0f32))));
            }
        }
        ids.push(cx.spawn(Bundle::rigid(Shape::capsule(0.25f32, 1.0f32)).friction(0.3f32).at(Vec3F32::new(0.5f32, 0.5f32, 0.0f32))));
    }

    action fixed_update(frame: FixedFrame) {
        if frame.tick() == 30 {
            frame.physics.impulse(ids[2], Vec3F32::new(6.0f32, 0.0f32, 1.5f32));
        }
        if frame.tick() >= 20 && frame.tick() < 200 {
            frame.physics.walk(ids[0], 2.5f32, 0.4f32);
        }
        if frame.tick() == 120 {
            frame.physics.jump(ids[0], 4.0f32);
        }
    }
}
"#;

/// The snapshot hashes at [`TICKS`].
const GOLDEN: [u64; 4] = [
    3517774350473490713,
    14364122146925167971,
    15033420285008070140,
    11901972907069800383,
];
const TICKS: [u64; 4] = [30, 90, 180, 300];

#[test]
fn a_rigid_world_hashes_alike_on_every_target() {
    let origin = Origin {
        package: "app".to_owned(),
        module: vec!["main".to_owned()],
        language: None,
        ..Default::default()
    };
    let compiled = compile_file_in(SCENE, &origin, viso_game::natives());
    let errors: Vec<_> = compiled.errors().collect();
    assert!(errors.is_empty(), "{errors:#?}");
    let module = compiled.behavior.bytecode().expect("bytecode");
    let module = Rc::new(module.with_tick_rate(60).expect("a tick rate"));
    let mut vm = Vm::new(module, Budget::default());
    vm.link(&viso_game::natives(), &[]).expect("link");
    let mut game = Scheduler::with_physics(vm, 9, Box::new(Rigid::new())).expect("a game");
    let mut hashes = [0; 4];
    for (hash, &tick) in hashes.iter_mut().zip(&TICKS) {
        game.step((tick - game.clock().tick()) as u32);
        *hash = game.snapshot().hash();
    }
    assert!(game.faults().is_empty(), "{:#?}", game.faults());
    if std::env::var_os("VISO_BLESS").is_some() {
        println!("const GOLDEN: [u64; 4] = {hashes:?};");
        return;
    }
    assert_eq!(hashes, GOLDEN);
}
