//! The multibody kit as a plugin beside the rigid server: `.vs` hinges an
//! arm to a fixed base and drives it to a target, drops a floating crate
//! that comes to rest on a static block, and kicks a pendulum with a
//! torque; the links' transforms follow their joints, and the run replays
//! bit for bit.

use std::rc::Rc;

use viso_behavior::native::NativeValue;
use viso_behavior::{Budget, Value, Vm};
use viso_dsl::frontend::{Origin, compile_file_in};
use viso_game::{Body, BodyKind, EntityId, Scheduler, Transform};
use viso_game_multibody::{Joint, MultibodyPhysics};
use viso_game_rigid::RigidPhysics;

const GAME: &str = r#"
import viso::game::{Startup, GameStart, FixedUpdate, FixedFrame, Bundle, EntityId};
import viso::game::physics::Shape;
import viso::game::multibody::{articulate, attach, limits, drive, target, torque, joint_position, joint_velocity};
import viso::math::Vec3F32;

export system Rig implements Startup + FixedUpdate {
    state ids: List<EntityId> = [];
    state ticks = 0;
    state angle = 0.0f32;
    state swing = 0.0f32;

    action startup(cx: GameStart) {
        cx.spawn(Bundle::block(Vec3F32::new(40.0f32, 1.0f32, 40.0f32)).at(Vec3F32::new(0.0f32, -0.5f32, 0.0f32)));
        let base = cx.spawn(Bundle::rigid(Shape::cuboid(Vec3F32::new(0.4f32, 0.4f32, 0.4f32))).density(500.0f32).at(Vec3F32::new(0.0f32, 1.0f32, 0.0f32)));
        let arm = cx.spawn(Bundle::rigid(Shape::cuboid(Vec3F32::new(1.0f32, 0.1f32, 0.1f32))).density(500.0f32).at(Vec3F32::new(0.7f32, 1.0f32, 0.0f32)));
        articulate(cx.world, base, false);
        attach(cx.world, arm, base, 1, Vec3F32::new(0.2f32, 1.0f32, 0.0f32), Vec3F32::new(0.0f32, 1.0f32, 0.0f32));
        limits(cx.world, arm, -2.0f32, 2.0f32);
        drive(cx.world, arm, 60.0f32, 12.0f32, 0.0f32);
        target(cx.world, arm, 0.8f32, 0.0f32);
        let crate_box = cx.spawn(Bundle::rigid(Shape::cuboid(Vec3F32::new(0.6f32, 0.6f32, 0.6f32))).density(300.0f32).at(Vec3F32::new(4.0f32, 2.0f32, 0.0f32)));
        articulate(cx.world, crate_box, true);
        let pivot = cx.spawn(Bundle::rigid(Shape::cuboid(Vec3F32::new(0.2f32, 0.2f32, 0.2f32))).density(500.0f32).at(Vec3F32::new(-4.0f32, 3.0f32, 0.0f32)));
        let bob = cx.spawn(Bundle::rigid(Shape::ball(0.2f32)).density(500.0f32).at(Vec3F32::new(-4.0f32, 2.0f32, 0.0f32)));
        articulate(cx.world, pivot, false);
        attach(cx.world, bob, pivot, 1, Vec3F32::new(-4.0f32, 3.0f32, 0.0f32), Vec3F32::new(0.0f32, 0.0f32, 1.0f32));
        ids = [base, arm, crate_box, pivot, bob];
    }

    action fixed_update(frame: FixedFrame) {
        ticks += 1;
        if ticks == 10 {
            torque(frame.world, ids[4], 40.0f32);
        }
        if ticks == 20 {
            torque(frame.world, ids[4], 0.0f32);
        }
        angle = joint_position(frame.world, ids[1]);
        let v = joint_velocity(frame.world, ids[4]);
        if v > swing {
            swing = v;
        }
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
    let natives = viso_game::natives_with(&[&MultibodyPhysics]).expect("the multibody library");
    let compiled = compile_file_in(GAME, &origin, natives.clone());
    let errors: Vec<_> = compiled.errors().collect();
    assert!(errors.is_empty(), "{errors:#?}");
    let module = compiled
        .behavior
        .bytecode()
        .expect("bytecode")
        .with_tick_rate(60)
        .expect("a tick rate");
    let mut vm = Vm::new(Rc::new(module), Budget::default());
    vm.link(&natives, &[]).expect("link");
    let game = Scheduler::with_plugins(
        vm,
        viso_game::DEFAULT_SEED,
        [
            Box::new(RigidPhysics) as Box<dyn viso_game::Plugin>,
            Box::new(MultibodyPhysics),
        ],
    )
    .expect("a game with the kit");
    assert!(game.faults().is_empty(), "{:#?}", game.faults());
    game
}

fn state(game: &Scheduler, name: &str) -> Value {
    let module = game.vm().module();
    let slot = module
        .layout(module.systems()[0].component)
        .state(name)
        .unwrap_or_else(|| panic!("no state {name}"));
    game.instance(0).states()[slot].clone()
}

fn id(game: &Scheduler, k: usize) -> EntityId {
    match state(game, "ids") {
        Value::List(l) => EntityId::from_value(&l[k]).expect("an entity"),
        other => panic!("{other:?}"),
    }
}

fn float(game: &Scheduler, name: &str) -> f64 {
    match state(game, name) {
        Value::Float(f) => f,
        other => panic!("{name}: {other:?}"),
    }
}

#[test]
fn an_arm_reaches_its_target_and_a_crate_comes_to_rest() {
    let mut game = game();
    game.step(360);
    assert!(game.faults().is_empty(), "{:#?}", game.faults());
    let world = game.world();
    // The arm turned to its target, its transform swung with it.
    let arm = world.get::<Joint>(id(&game, 1)).expect("the arm's joint");
    assert!((arm.q0 - 0.8).abs() < 0.01, "{}", arm.q0);
    assert!((float(&game, "angle") - arm.q0).abs() < 1e-3);
    let t = world.get::<Transform>(id(&game, 1)).unwrap();
    let (s, c) = (0.8f32.sin(), 0.8f32.cos());
    // The arm's centre is half a metre out from the hinge at x = 0.2, the
    // turn about +y taking +x toward -z.
    let want = (0.2 + 0.5 * c, 1.0, -0.5 * s);
    assert!(
        (t.at.x - want.0).abs() < 0.02
            && (t.at.y - want.1).abs() < 0.02
            && (t.at.z - want.2).abs() < 0.02,
        "{:?} against {want:?}",
        t.at
    );
    // The rigid server moves the links no more.
    let body = world.get::<Body>(id(&game, 1)).unwrap();
    assert_eq!(body.kind, BodyKind::Kinematic as u16);
    // The crate fell onto the block and rests there.
    let t = world.get::<Transform>(id(&game, 2)).unwrap();
    assert!((t.at.y - 0.3).abs() < 0.03, "{:?}", t.at);
    let j = world.get::<Joint>(id(&game, 2)).unwrap();
    let speed = (j.u3 * j.u3 + j.u4 * j.u4 + j.u5 * j.u5).sqrt();
    assert!(speed < 0.05, "{speed}");
    // The kicked pendulum swings as fast as the torque's angular impulse
    // over its moment about the pivot gives, its bob a metre from it.
    let mass = 500.0 * 4.0 / 3.0 * std::f64::consts::PI * 0.2f64.powi(3);
    let pivot = mass * (1.0 + 0.4 * 0.2 * 0.2);
    let kick = 40.0 * 10.0 / 60.0 / pivot;
    let swing = float(&game, "swing");
    assert!((swing - kick).abs() / kick < 0.05, "{swing} against {kick}");
    let bob = world.get::<Transform>(id(&game, 4)).unwrap();
    let (dx, dy) = (bob.at.x + 4.0, bob.at.y - 3.0);
    assert!(
        ((dx * dx + dy * dy).sqrt() - 1.0).abs() < 1e-3,
        "{:?}",
        bob.at
    );
}

#[test]
fn the_run_replays_bit_for_bit() {
    let (mut a, mut b) = (game(), game());
    a.step(240);
    b.step(240);
    for k in 0..5 {
        let (ja, jb) = (
            a.world().get::<Joint>(id(&a, k)).unwrap(),
            b.world().get::<Joint>(id(&b, k)).unwrap(),
        );
        assert_eq!(
            ja.coordinates().map(f64::to_bits),
            jb.coordinates().map(f64::to_bits)
        );
        let (pa, pb) = (
            a.world().position(id(&a, k)).unwrap(),
            b.world().position(id(&b, k)).unwrap(),
        );
        assert_eq!(
            pa.to_array().map(f32::to_bits),
            pb.to_array().map(f32::to_bits)
        );
    }
}
