//! The character controller on the mover: a character stands on a slope it
//! may walk and slides off a steeper one, walks up a slope, steps up a
//! ledge no higher than its `step_height` and not a wall, and rides a
//! moving platform, which becomes its `ground`.

use std::rc::Rc;

use viso_behavior::{Budget, Value, Vm};
use viso_dsl::frontend::{Origin, compile_file_in};
use viso_game::{Character, EntityId, Scheduler};
use viso_game_rigid::Rigid;

/// A floor, the hero at `HERO`, `PLACE` spawned after it, and the hero
/// walking at `WALK` from tick 60.
const SCENE: &str = r#"
import viso::game::{Startup, GameStart, Bundle, FixedUpdate, FixedFrame, EntityId};
import viso::game::physics::Shape;
import viso::math::Vec3F32;

system Setup implements Startup + FixedUpdate {
    state ids: List<EntityId> = [];

    action startup(cx: GameStart) {
        cx.spawn(Bundle::block(Vec3F32::new(60.0f32, 1.0f32, 60.0f32)).at(Vec3F32::new(0.0f32, -0.5f32, 0.0f32)));
        ids.push(cx.spawn(Bundle::player().at(HERO)));
        ids.push(cx.spawn(PLACE));
    }

    action fixed_update(frame: FixedFrame) {
        if frame.tick() == 60 {
            frame.physics.impulse(ids[1], PUSH);
        }
        if frame.tick() >= 60 {
            frame.physics.walk(ids[0], WALK, 0.0f32);
        }
    }
}
"#;

fn v(x: f32, y: f32, z: f32) -> String {
    format!("Vec3F32::new({x:?}f32, {y:?}f32, {z:?}f32)")
}

struct Scene {
    hero: [f32; 3],
    place: String,
    push: [f32; 3],
    walk: f32,
}

fn start(scene: &Scene) -> Scheduler {
    let source = SCENE
        .replace("HERO", &v(scene.hero[0], scene.hero[1], scene.hero[2]))
        .replace("PLACE", &scene.place)
        .replace("PUSH", &v(scene.push[0], scene.push[1], scene.push[2]))
        .replace("WALK", &format!("{:?}f32", scene.walk));
    let origin = Origin {
        package: "app".to_owned(),
        module: vec!["main".to_owned()],
        language: None,
        ..Default::default()
    };
    let compiled = compile_file_in(&source, &origin, viso_game::natives());
    let errors: Vec<_> = compiled.errors().collect();
    assert!(errors.is_empty(), "{errors:#?}");
    let module = compiled.behavior.bytecode().expect("bytecode");
    let module = Rc::new(module.with_tick_rate(60).expect("a tick rate"));
    let mut vm = Vm::new(module, Budget::default());
    vm.link(&viso_game::natives(), &[]).expect("link");
    Scheduler::with_physics(vm, 3, Box::new(Rigid::new())).expect("a game")
}

fn ids(game: &Scheduler) -> (EntityId, EntityId) {
    let module = game.vm().module();
    let component = module.component("Setup").expect("system");
    let slot = module.layout(component).state("ids").expect("state");
    let Value::List(ids) = &game.instance(0).states()[slot] else {
        panic!("a list")
    };
    let id = |v| <EntityId as viso_behavior::native::NativeValue>::from_value(v).expect("an id");
    (id(&ids[0]), id(&ids[1]))
}

fn at(game: &Scheduler, id: EntityId) -> [f32; 3] {
    game.world().position(id).expect("alive").to_array()
}

fn character(game: &Scheduler, id: EntityId) -> Character {
    *game
        .world()
        .store()
        .get::<Character>(id)
        .expect("a character")
}

/// A static ramp of `degrees` rising toward +x, through `(0, y, 0)`.
fn ramp(degrees: f32, y: f32) -> String {
    format!(
        "Bundle::block({}).turn({}, {degrees:?}f32).at({})",
        v(16.0, 1.0, 6.0),
        v(0.0, 0.0, 1.0),
        v(0.0, y, 0.0),
    )
}

#[test]
fn a_character_stands_on_a_slope_it_may_walk() {
    let mut game = start(&Scene {
        hero: [0.0, 3.0, 0.0],
        place: ramp(30.0, 0.0),
        push: [0.0; 3],
        walk: 0.0,
    });
    game.step(40);
    let (hero, _) = ids(&game);
    let landed = at(&game, hero);
    assert!(character(&game, hero).on_floor, "{landed:?}");
    game.step(120);
    let now = at(&game, hero);
    assert!((now[0] - landed[0]).abs() < 0.02, "{landed:?} -> {now:?}");
    assert!((now[1] - landed[1]).abs() < 0.02, "{landed:?} -> {now:?}");
}

#[test]
fn a_character_slides_off_a_slope_too_steep() {
    let mut game = start(&Scene {
        hero: [0.0, 4.0, 0.0],
        place: ramp(60.0, 0.0),
        push: [0.0; 3],
        walk: 0.0,
    });
    game.step(40);
    let (hero, _) = ids(&game);
    let first = at(&game, hero);
    game.step(20);
    let now = at(&game, hero);
    assert!(now[1] < first[1] - 0.2, "slid down: {first:?} -> {now:?}");
    assert!(
        now[0] < first[0] - 0.1,
        "down the slope: {first:?} -> {now:?}"
    );
}

#[test]
fn a_character_walks_up_a_slope() {
    let mut game = start(&Scene {
        hero: [-4.0, 4.0, 0.0],
        place: ramp(25.0, 2.0),
        push: [0.0; 3],
        walk: 3.0,
    });
    game.step(60);
    let (hero, _) = ids(&game);
    let from = at(&game, hero);
    game.step(60);
    let to = at(&game, hero);
    let (run, rise) = (to[0] - from[0], to[1] - from[1]);
    assert!(run > 2.5, "{from:?} -> {to:?}");
    let slope = 25f32.to_radians().tan();
    assert!((rise - run * slope).abs() < 0.2, "{from:?} -> {to:?}");
    assert!(character(&game, hero).on_floor);
}

fn ledge(height: f32) -> String {
    format!(
        "Bundle::block({}).at({})",
        v(2.0, height, 6.0),
        v(3.0, height * 0.5, 0.0)
    )
}

#[test]
fn a_character_steps_up_a_ledge_but_not_a_wall() {
    let mut game = start(&Scene {
        hero: [0.0, 0.9, 0.0],
        place: ledge(0.4),
        push: [0.0; 3],
        walk: 2.0,
    });
    game.step(150);
    let (hero, _) = ids(&game);
    let on = at(&game, hero);
    assert!(on[0] > 2.5, "{on:?}");
    assert!((on[1] - 1.3).abs() < 0.05, "on top of the ledge: {on:?}");

    let mut walled = start(&Scene {
        hero: [0.0, 0.9, 0.0],
        place: ledge(1.0),
        push: [0.0; 3],
        walk: 2.0,
    });
    walled.step(150);
    let (hero, _) = ids(&walled);
    let stopped = at(&walled, hero);
    assert!(stopped[0] < 1.65, "held by the wall: {stopped:?}");
    assert!((stopped[1] - 0.9).abs() < 0.05, "{stopped:?}");
}

/// Lets every character stand on a slope of a right angle.
fn upright(mut q: viso_game::schedule::Query<&mut Character>) {
    for mut c in q.iter_mut() {
        c.max_slope = core::f32::consts::FRAC_PI_2;
    }
}

#[test]
fn a_character_that_may_stand_on_any_slope_is_still_held_by_a_wall() {
    let mut walled = start(&Scene {
        hero: [0.0, 0.9, 0.0],
        place: ledge(1.0),
        push: [0.0; 3],
        walk: 2.0,
    });
    walled.add_systems(viso_game::schedule::FixedUpdate, upright);
    walled.step(150);
    let (hero, _) = ids(&walled);
    let stopped = at(&walled, hero);
    assert!(stopped.iter().all(|v| v.is_finite()), "{stopped:?}");
    assert!(stopped[0] < 1.65, "held by the wall: {stopped:?}");
}

#[test]
fn a_character_rides_a_moving_platform() {
    let platform = format!(
        "Bundle::kinematic(Shape::cuboid({})).at({})",
        v(4.0, 0.5, 4.0),
        v(0.0, 1.0, 0.0)
    );
    let mut game = start(&Scene {
        hero: [0.0, 3.0, 0.0],
        place: platform,
        push: [1.0, 0.0, 0.0],
        walk: 0.0,
    });
    game.step(60);
    let (hero, platform) = ids(&game);
    let before = at(&game, hero);
    assert!(
        (before[1] - 2.15).abs() < 0.05,
        "on the platform: {before:?}"
    );
    game.step(120);
    let after = at(&game, hero);
    let moved = at(&game, platform)[0];
    assert!((moved - 2.0).abs() < 0.05, "{moved}");
    assert!(
        (after[0] - before[0] - 2.0).abs() < 0.1,
        "{before:?} -> {after:?}"
    );
    assert!(
        (after[1] - before[1]).abs() < 0.05,
        "{before:?} -> {after:?}"
    );
    assert_eq!(character(&game, hero).ground, platform);
}
