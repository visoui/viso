//! Physics queries: the nearest body or static box a ray or a moving box
//! meets, and the bodies a box overlaps, over the bodies and static cells as
//! the last step left them; from Rust and from `.vs` alike.

use std::rc::Rc;
use std::sync::Arc;

use viso_behavior::{Budget, Value, Vm};
use viso_dsl::frontend::{Origin, compile_file_in};
use viso_game::{EntityId, PhysicsHit, QueryShape, Scheduler, StaticBox, StaticCell};

const SCENE: &str = r#"
import viso::game::{Startup, GameStart, Bundle, FixedUpdate, FixedFrame};
import viso::math::Vec3F32;

system Setup implements Startup {
    action startup(cx: GameStart) {
        cx.spawn(Bundle::player().at(Vec3F32::new(0.0f32, 3.0f32, 0.0f32)));
        let size = Vec3F32::new(2.0f32, 2.0f32, 2.0f32);
        cx.spawn(Bundle::block(size).at(Vec3F32::new(5.0f32, 1.0f32, 0.0f32)));
        cx.spawn(Bundle::block(size).at(Vec3F32::new(5.0f32, 1.0f32, 1.5f32)));
        cx.spawn(Bundle::sensor(size).at(Vec3F32::new(-5.0f32, 1.0f32, 0.0f32)));
    }
}

system Look implements FixedUpdate {
    state down = -1.0f32;
    state ahead = -1.0f32;
    state found = 0;
    state struck = false;

    action fixed_update(frame: FixedFrame) {
        let physics = frame.physics;
        let hero = frame.world.entities()[0];
        let at = physics.position(hero);
        match physics.raycast(Vec3F32::new(at.x, 5.0f32, at.z), Vec3F32::new(at.x, -5.0f32, at.z)) {
            Some(hit) => {
                down = hit.distance;
                struck = hit.entity == Some(hero) && hit.normal.y == 1.0f32;
            }
            None => { down = -1.0f32; }
        }
        let half = Vec3F32::new(0.4f32, 0.9f32, 0.4f32);
        match physics.shapecast(half, at, Vec3F32::new(at.x + 20.0f32, at.y, at.z)) {
            Some(hit) => { ahead = hit.distance; }
            None => { ahead = -1.0f32; }
        }
        found = physics.overlap(Vec3F32::new(20.0f32, 2.0f32, 20.0f32), Vec3F32::new(0.0f32, 1.0f32, 0.0f32)).len();
    }
}
"#;

fn game(source: &str) -> Scheduler {
    let origin = Origin {
        package: "app".to_owned(),
        module: vec!["main".to_owned()],
        language: None,
        ..Default::default()
    };
    let compiled = compile_file_in(source, &origin, viso_game::natives());
    let errors: Vec<_> = compiled.errors().collect();
    assert!(errors.is_empty(), "{errors:#?}");
    let module = compiled.behavior.bytecode().expect("bytecode");
    let module = Rc::new(module.with_tick_rate(60).expect("a tick rate"));
    let mut vm = Vm::new(module, Budget::default());
    vm.link(&viso_game::natives(), &[]).expect("link");
    Scheduler::new(vm).expect("a game")
}

/// A floor whose top is at `y = 0`.
fn floor() -> Arc<StaticCell> {
    Arc::new(StaticCell {
        boxes: vec![StaticBox {
            one_way: false,
            decor: false,
            at: [0.0, -0.5, 0.0],
            half: [10.0, 0.5, 10.0],
        }],
        batches: Vec::new(),
        scatter: Vec::new(),
        terrain: Vec::new(),
        tiles: Vec::new(),
    })
}

/// The scene stood on its floor, its hero, two blocks and a sensor.
fn scene() -> (Scheduler, [EntityId; 4]) {
    let mut game = game(SCENE);
    game.world().load_static(Some((0, 0)), floor());
    game.step(120);
    let ids = game.world().entities();
    assert_eq!(ids.len(), 4);
    assert_eq!(game.world().position(ids[0]).expect("the hero").y, 0.9);
    (game, [ids[0], ids[1], ids[2], ids[3]])
}

fn ray(game: &Scheduler, from: [f32; 3], dir: [f32; 3], max: f32) -> Option<PhysicsHit> {
    let shape = QueryShape::Ray { from, dir, max };
    let mut hits = game.world().physics_query(shape).expect("a query");
    assert!(hits.len() <= 1);
    hits.pop()
}

fn cast(game: &Scheduler, half: [f32; 3], from: [f32; 3], dir: [f32; 3]) -> Option<PhysicsHit> {
    let shape = QueryShape::Cast {
        half,
        from,
        dir,
        max: 20.0,
    };
    game.world().physics_query(shape).expect("a query").pop()
}

fn overlap(game: &Scheduler, center: [f32; 3], half: [f32; 3]) -> Vec<Option<EntityId>> {
    let shape = QueryShape::Overlap { center, half };
    let hits = game.world().physics_query(shape).expect("a query");
    hits.iter().map(|h| h.entity).collect()
}

#[test]
fn a_ray_meets_the_nearest_body_or_static_box() {
    let (game, [hero, block, _, _]) = scene();
    let top = PhysicsHit {
        entity: Some(hero),
        point: [0.0, 1.8, 0.0],
        normal: [0.0, 1.0, 0.0],
        distance: 3.2,
    };
    assert_eq!(
        ray(&game, [0.0, 5.0, 0.0], [0.0, -1.0, 0.0], 10.0),
        Some(top)
    );
    // Beside the hero, the floor: no body.
    let ground = PhysicsHit {
        entity: None,
        point: [2.0, 0.0, 2.0],
        normal: [0.0, 1.0, 0.0],
        distance: 5.0,
    };
    assert_eq!(
        ray(&game, [2.0, 5.0, 2.0], [0.0, -1.0, 0.0], 10.0),
        Some(ground)
    );
    assert_eq!(
        ray(&game, [2.0, 5.0, 2.0], [0.0, -1.0, 0.0], 4.9),
        None,
        "too far"
    );
    assert_eq!(ray(&game, [2.0, 5.0, 2.0], [0.0, 1.0, 0.0], 10.0), None);
    // From inside the hero: the hero is not met, the block is.
    let face = ray(&game, [0.0, 0.9, 0.0], [1.0, 0.0, 0.0], 20.0).expect("the block");
    assert_eq!(face.entity, Some(block));
    assert_eq!(face.distance, 4.0);
    assert_eq!(face.normal, [-1.0, 0.0, 0.0]);
    assert_eq!(face.point, [4.0, 0.9, 0.0]);
    // The sensor stops nothing.
    assert_eq!(ray(&game, [0.0, 0.9, 0.0], [-1.0, 0.0, 0.0], 20.0), None);
}

#[test]
fn a_cast_box_meets_what_it_would_run_into() {
    let (game, [_, block, _, _]) = scene();
    let hero_half = [0.4, 0.9, 0.4];
    // The hero's own box, from where it stands: itself not met, the block
    // its side meets.
    let hit = cast(&game, hero_half, [0.0, 0.9, 0.0], [1.0, 0.0, 0.0]).expect("the block");
    assert_eq!(hit.entity, Some(block));
    assert_eq!(hit.distance, 3.6);
    assert_eq!(hit.point, [4.0, 0.9, 0.0]);
    // Standing on the floor, it meets the floor at once.
    let down = cast(&game, hero_half, [0.0, 0.9, 0.0], [0.0, -1.0, 0.0]).expect("the floor");
    assert_eq!((down.entity, down.distance), (None, 0.0));
    assert!(down.distance.is_sign_positive());
    // Both blocks as near: the one earlier in query order.
    let wide = cast(&game, [0.4, 0.9, 2.0], [0.0, 0.9, 0.75], [1.0, 0.0, 0.0]);
    assert_eq!(
        wide.map(|h| (h.entity, h.distance)),
        Some((Some(block), 3.6))
    );
}

#[test]
fn an_overlap_lists_the_bodies_in_query_order_without_sensors() {
    let (game, [hero, a, b, _]) = scene();
    let all = overlap(&game, [0.0, 1.0, 0.0], [20.0, 2.0, 20.0]);
    assert_eq!(all, [Some(hero), Some(a), Some(b)]);
    assert_eq!(overlap(&game, [5.0, 1.0, 0.0], [0.1, 0.1, 0.1]), [Some(a)]);
    assert!(overlap(&game, [-5.0, 1.0, 0.0], [0.5, 0.5, 0.5]).is_empty());
    // Touching is not overlapping.
    assert!(overlap(&game, [3.5, 1.0, -2.0], [0.5, 0.5, 0.5]).is_empty());
}

fn state(game: &Scheduler, name: &str) -> Value {
    let module = game.vm().module();
    let component = module.component("Look").expect("system");
    let index = (module.systems().iter())
        .position(|s| s.component == component)
        .expect("a system");
    let slot = module.layout(component).state(name).expect("state");
    game.instance(index).states()[slot].clone()
}

#[test]
fn the_vs_queries_on_frame_physics() {
    let (game, _) = scene();
    assert_eq!(state(&game, "down").as_float(), Some(3.2f32 as f64));
    assert_eq!(state(&game, "struck"), Value::bool(true));
    assert_eq!(state(&game, "ahead").as_float(), Some(3.6f32 as f64));
    assert_eq!(state(&game, "found").as_int(), Some(3));
}

#[test]
fn a_world_without_bodies_still_answers_over_its_static_cells() {
    let source = "import viso::game::{Startup, GameStart};\n\
                  system Idle implements Startup { action startup(cx: GameStart) {} }\n";
    let mut game = game(source);
    game.world().load_static(Some((0, 0)), floor());
    game.step(1);
    let hit = ray(&game, [1.0, 3.0, 1.0], [0.0, -1.0, 0.0], 10.0).expect("the floor");
    assert_eq!((hit.entity, hit.distance), (None, 3.0));
    // Unloaded, after the next step.
    assert!(game.world().unload_static(Some((0, 0))));
    game.step(1);
    assert_eq!(ray(&game, [1.0, 3.0, 1.0], [0.0, -1.0, 0.0], 10.0), None);
}

#[test]
fn a_ray_and_a_body_pass_through_decor() {
    let mut game = game(SCENE);
    let leaves = viso_game::Bundle::new(
        viso_game::BodyKind::Block,
        viso_math::Vec3::new(2.0, 2.0, 2.0),
    )
    .at(viso_math::Vec3::new(8.0, 2.0, 8.0));
    let solid = StaticCell::of([&leaves]);
    let decor = StaticCell::of([&leaves.clone().decor()]);
    assert!(decor.boxes[0].decor && !solid.boxes[0].decor);
    assert_ne!(
        decor.hash(),
        solid.hash(),
        "decor is part of what a cell is"
    );
    let mut cell = (*floor()).clone();
    cell.boxes.extend(decor.boxes);
    game.world().load_static(Some((0, 0)), Arc::new(cell));
    game.step(1);
    let hit = ray(&game, [8.0, 5.0, 8.0], [0.0, -1.0, 0.0], 10.0).expect("the floor");
    assert_eq!((hit.entity, hit.distance), (None, 5.0), "down to the floor");
    let hits = overlap(&game, [8.0, 2.0, 8.0], [0.5; 3]);
    assert!(hits.is_empty(), "{hits:?}");
}
