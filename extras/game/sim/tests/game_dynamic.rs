//! Rigid and kinematic bodies under `arcade`: `Bundle::rigid(shape)` falls
//! onto the blocks and slides to a stop by its friction, an impulse moves it
//! by its mass, a kinematic body follows its velocity through everything,
//! and a sensor reports both entering it.

use std::rc::Rc;

use viso_behavior::{Budget, Value, Vm};
use viso_dsl::frontend::{Origin, compile_file_in};
use viso_game::{Body, BodyKind, Collider, EntityId, Scheduler, ShapeKind, Velocity};
use viso_math::Vec3;

const SCENE: &str = r#"
import viso::game::{Startup, GameStart, Bundle, FixedUpdate, FixedFrame, CollisionListener, CollisionEvent, EntityId};
import viso::game::physics::Shape;
import viso::math::Vec3F32;

system Setup implements Startup + FixedUpdate + CollisionListener {
    state touched = 0;
    state ids: List<EntityId> = [];

    action startup(cx: GameStart) {
        cx.spawn(Bundle::block(Vec3F32::new(80.0f32, 1.0f32, 80.0f32)).at(Vec3F32::new(0.0f32, -0.5f32, 0.0f32)));
        ids.push(cx.spawn(Bundle::rigid(Shape::ball(0.5f32)).at(Vec3F32::new(0.0f32, 3.0f32, 0.0f32))));
        ids.push(cx.spawn(Bundle::rigid(Shape::cuboid(Vec3F32::new(1.0f32, 1.0f32, 1.0f32))).at(Vec3F32::new(5.0f32, 0.5f32, 0.0f32))));
        ids.push(cx.spawn(Bundle::rigid(Shape::cuboid(Vec3F32::new(1.0f32, 1.0f32, 1.0f32))).density(2.0f32).friction(0.25f32).at(Vec3F32::new(5.0f32, 0.5f32, 5.0f32))));
        ids.push(cx.spawn(Bundle::kinematic(Shape::capsule(0.5f32, 2.0f32)).at(Vec3F32::new(-5.0f32, 1.0f32, 0.0f32))));
        cx.spawn(Bundle::sensor(Vec3F32::new(2.0f32, 1.0f32, 2.0f32)).at(Vec3F32::new(0.0f32, 2.0f32, 0.0f32)));
    }

    action fixed_update(frame: FixedFrame) {
        if frame.tick() == 0 {
            frame.physics.impulse(ids[1], Vec3F32::new(10.0f32, 0.0f32, 0.0f32));
            frame.physics.impulse(ids[2], Vec3F32::new(0.0f32, 0.0f32, 10.0f32));
            frame.physics.impulse(ids[3], Vec3F32::new(0.0f32, 0.0f32, 1.0f32));
        }
    }

    action collision(event: CollisionEvent) {
        touched += 1;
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
    let compiled = compile_file_in(SCENE, &origin, viso_game::natives());
    let errors: Vec<_> = compiled.errors().collect();
    assert!(errors.is_empty(), "{errors:#?}");
    let module = compiled.behavior.bytecode().expect("bytecode");
    let module = Rc::new(module.with_tick_rate(60).expect("a tick rate"));
    let mut vm = Vm::new(module, Budget::default());
    vm.link(&viso_game::natives(), &[]).expect("link");
    Scheduler::new(vm).expect("a game")
}

fn at(game: &Scheduler, id: EntityId) -> [f32; 3] {
    game.world().position(id).expect("alive").to_array()
}

fn state(game: &Scheduler, name: &str) -> Value {
    let module = game.vm().module();
    let component = module.component("Setup").expect("system");
    let slot = module.layout(component).state(name).expect("state");
    game.instance(0).states()[slot].clone()
}

fn touched(game: &Scheduler) -> i64 {
    state(game, "touched").as_int().expect("an int")
}

/// The bodies `Setup` spawned and kept, in order.
fn spawned(game: &Scheduler) -> Vec<EntityId> {
    let Value::List(ids) = state(game, "ids") else {
        panic!("a list")
    };
    ids.iter()
        .map(|v| <EntityId as viso_behavior::native::NativeValue>::from_value(v).expect("an id"))
        .collect()
}

#[test]
fn rigid_bodies_fall_slide_and_stop() {
    let mut game = game();
    game.step(1);
    let ids = spawned(&game);
    let [ball, crate_, heavy, platform] = ids[..] else {
        panic!("{ids:?}")
    };
    let store = game.world().store();
    let kind = |id| store.get::<Body>(id).unwrap().kind;
    assert_eq!(kind(ball), BodyKind::Dynamic as u16);
    assert_eq!(kind(platform), BodyKind::Kinematic as u16);
    let collider = *store.get::<Collider>(heavy).unwrap();
    assert_eq!((collider.density, collider.friction), (2.0, 0.25));
    assert_eq!(collider.mass(), 2.0);
    let capsule = store.get::<Collider>(platform).unwrap().shape_of();
    assert_eq!(
        (capsule.kind, capsule.half),
        (ShapeKind::Capsule, [0.5, 1.0, 0.5])
    );
    drop(store);

    game.step(299);
    // The ball rests on the floor, by its bounding box.
    assert_eq!(at(&game, ball)[1], 0.5);
    // 10 m/s on a 1 kg crate; against friction 0.5 it stops within
    // v² / 2μg, about 10.2 m.
    let x = at(&game, crate_)[0];
    assert!((14.5..15.5).contains(&x), "{x}");
    // 5 m/s on the 2 kg crate, at friction 0.25: about 5.1 m.
    let z = at(&game, heavy)[2];
    assert!((9.5..10.5).contains(&z), "{z}");
    let store = game.world().store();
    let still = |id| store.get::<Velocity>(id).expect("a velocity").linear == Vec3::ZERO;
    assert!(still(ball) && still(crate_) && still(heavy));
    drop(store);
    // The kinematic capsule glides at 1 m/s, through the floor's level and
    // without gravity.
    let p = at(&game, platform);
    assert_eq!(p[1], 1.0);
    assert!((4.9..5.1).contains(&p[2]), "{p:?}");
    // The ball fell through the sensor: one contact.
    assert_eq!(touched(&game), 1);
}

#[test]
fn rigid_bodies_step_the_same_after_a_restore() {
    let mut a = game();
    a.step(40);
    let mid = a.snapshot();
    a.step(40);
    let mut b = game();
    b.restore(&mid);
    b.step(40);
    assert_eq!(a.snapshot().hash(), b.snapshot().hash());
}
