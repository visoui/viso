//! A body's shapes on the rigid server: a hull, a mesh, a height field and a
//! distance field of a registered asset's geometry; a body's child colliders; a child's body
//! following its parent; a bullet that does not pass through a thin moving
//! body; and a world of them restored bit for bit.

use std::rc::Rc;

use viso_behavior::native::ModelRef;
use viso_behavior::{Budget, Vm};
use viso_dsl::assets::{AssetCatalog, AssetFormat, ResourceId};
use viso_dsl::frontend::{Origin, compile_file_for};
use viso_dsl::hir::TargetProfile;
use viso_game::schedule::Startup;
use viso_game::storage::Commands;
use viso_game::{
    Body, BodyKind, Collider, CollisionShape, GlobalTransform, Parent, Rebuild, Scheduler,
    Transform, Velocity,
};
use viso_game_rigid::Rigid;
use viso_math::{Quat, Vec3};

const SOURCE: &str = r#"
import viso::game::{Startup, GameStart, Bundle, EntityId, FixedUpdate, FixedFrame};
import viso::game::physics::Shape;
import viso::math::Vec3F32;

system Setup implements Startup + FixedUpdate {
    state ids: List<EntityId> = [];

    action startup(cx: GameStart) {
        SPAWN
    }

    action fixed_update(frame: FixedFrame) {
        if frame.tick() == 1 {
            SHOOT
        }
    }
}
"#;

fn origin() -> Origin {
    Origin {
        package: "app".to_owned(),
        module: vec!["main".to_owned()],
        language: None,
        ..Default::default()
    }
}

/// A game of `spawn` in `.vs`, its assets `models/*.glb`, on a rigid world
/// with the geometry registered.
fn game(spawn: &str) -> Scheduler {
    let catalog = AssetCatalog::of(
        "/nonexistent/assets".into(),
        ["pyramid", "floor", "field", "bowl", "pebble"]
            .map(|m| (format!("models/{m}.glb"), AssetFormat::Gltf)),
    );
    let profile = TargetProfile {
        assets: Some(Rc::new(catalog)),
        ..TargetProfile::default()
    };
    let (spawn, shoot) = spawn.split_once("SHOOT:").unwrap_or((spawn, ""));
    let source = SOURCE.replace("SPAWN", spawn).replace("SHOOT", shoot);
    let compiled = compile_file_for(&source, &origin(), viso_game::natives(), profile);
    let errors: Vec<_> = compiled.errors().collect();
    assert!(errors.is_empty(), "{errors:#?}");
    let module = compiled.behavior.bytecode().expect("bytecode");
    let module = Rc::new(module.with_tick_rate(60).expect("a tick rate"));
    let mut vm = Vm::new(module, Budget::default());
    vm.link(&viso_game::natives(), &[]).expect("link");
    let game = Scheduler::with_physics(vm, 3, Box::new(Rigid::new())).expect("a game");
    assert!(game.faults().is_empty(), "{:#?}", game.faults());
    game
}

fn model(name: &str) -> ModelRef {
    ModelRef(ResourceId::of(&format!("models/{name}.glb")).0)
}

/// A square pyramid 1 m across its base, its apex 1.5 m above it.
fn pyramid() -> CollisionShape {
    CollisionShape::Hull {
        points: vec![
            [-0.5, -0.5, -0.5],
            [0.5, -0.5, -0.5],
            [0.5, -0.5, 0.5],
            [-0.5, -0.5, 0.5],
            [0.0, 1.0, 0.0],
        ],
    }
}

/// A square 10 m across, 1 m up, facing up.
fn floor() -> CollisionShape {
    CollisionShape::Mesh {
        vertices: vec![
            [-5.0, 1.0, -5.0],
            [5.0, 1.0, -5.0],
            [5.0, 1.0, 5.0],
            [-5.0, 1.0, 5.0],
        ],
        triangles: vec![[0, 2, 1], [0, 3, 2]],
    }
}

fn v(x: f32, y: f32, z: f32) -> String {
    format!("Vec3F32::new({x:?}f32, {y:?}f32, {z:?}f32)")
}

const GROUND: &str = "cx.spawn(Bundle::block(Vec3F32::new(60.0f32, 1.0f32, 60.0f32)).at(Vec3F32::new(0.0f32, -0.5f32, 0.0f32)));";

fn ids(game: &Scheduler) -> Vec<viso_game::EntityId> {
    let module = game.vm().module();
    let component = module.component("Setup").expect("system");
    let slot = module.layout(component).state("ids").expect("state");
    let viso_behavior::Value::List(ids) = &game.instance(0).states()[slot] else {
        panic!("a list")
    };
    ids.iter()
        .map(|v| {
            <viso_game::EntityId as viso_behavior::native::NativeValue>::from_value(v).unwrap()
        })
        .collect()
}

fn at(game: &Scheduler, i: usize) -> [f32; 3] {
    game.world()
        .position(ids(game)[i])
        .expect("alive")
        .to_array()
}

#[test]
fn a_hull_rests_on_its_base() {
    let spawn = format!(
        "{GROUND} ids.push(cx.spawn(Bundle::rigid(Shape::hull(asset(\"models/pyramid.glb\"))).at({})));",
        v(0.0, 3.0, 0.0)
    );
    let mut game = game(&spawn);
    assert!(game.world().register_geometry(model("pyramid"), pyramid()));
    game.step(150);
    let p = at(&game, 0);
    // Its base, half a metre below its place, on the ground.
    assert!((p[1] - 0.5).abs() < 0.03, "{p:?}");
    let bounds = game
        .world()
        .store()
        .get::<Collider>(ids(&game)[0])
        .map(|c| c.half.to_array());
    assert_eq!(
        bounds,
        Some([0.5, 0.5, 0.5]),
        "spawned before its geometry: a unit box"
    );
}

#[test]
fn a_static_mesh_and_a_height_field_hold_what_falls_on_them() {
    let spawn = format!(
        "cx.spawn(Bundle::fixed(Shape::mesh(asset(\"models/floor.glb\"))));
        cx.spawn(Bundle::fixed(Shape::height_field(asset(\"models/field.glb\"))).at({}));
        ids.push(cx.spawn(Bundle::rigid(Shape::ball(0.25f32)).at({})));
        ids.push(cx.spawn(Bundle::rigid(Shape::ball(0.25f32)).at({})));",
        v(20.0, 0.0, -5.0),
        v(0.0, 3.0, 0.0),
        v(25.0, 4.0, 0.0),
    );
    let mut game = game(&spawn);
    assert!(game.world().register_geometry(model("floor"), floor()));
    let field = CollisionShape::HeightField {
        columns: 3,
        rows: 3,
        heights: vec![2.0; 9],
        cell: [5.0, 5.0],
    };
    assert!(game.world().register_geometry(model("field"), field));
    let not_whole = CollisionShape::Hull {
        points: vec![[0.0; 3]; 3],
    };
    assert!(!game.world().register_geometry(model("pyramid"), not_whole));
    game.step(150);
    let on_mesh = at(&game, 0);
    assert!((on_mesh[1] - 1.25).abs() < 0.03, "{on_mesh:?}");
    let on_field = at(&game, 1);
    assert!((on_field[1] - 2.25).abs() < 0.05, "{on_field:?}");
}

#[test]
fn a_distance_fields_surface_holds_a_ball_in_its_bowl_and_a_moving_field_rolls_as_its_hull() {
    use viso_game::field::{self, DistanceField};
    let spawn = format!(
        "{GROUND} cx.spawn(Bundle::fixed(Shape::field(asset(\"models/bowl.glb\"))).at({}));
        ids.push(cx.spawn(Bundle::rigid(Shape::ball(0.2f32)).at({})));
        ids.push(cx.spawn(Bundle::rigid(Shape::field(asset(\"models/pebble.glb\"))).at({})));",
        v(0.0, 0.0, 0.0),
        v(0.5, 0.8, 0.2),
        v(6.0, 3.0, 0.0),
    );
    let mut game = game(&spawn);
    // A block 3 m across and a metre high, a ball of 1.2 m scooped from its
    // top: a concave bowl no hull holds.
    let bowl = |p: [f32; 3]| {
        field::cuboid(p, [0.0, 0.5, 0.0], [1.5, 0.5, 1.5]).max(-field::sphere(
            p,
            [0.0, 1.5, 0.0],
            1.2,
        ))
    };
    let bowl = DistanceField::from_fn([41, 21, 41], 0.1, [-2.0, -0.5, -2.0], bowl).unwrap();
    let pebble = DistanceField::from_fn([16; 3], 0.1, [-0.75; 3], |p| {
        field::sphere(p, [0.0; 3], 0.5)
    })
    .unwrap();
    assert!(
        game.world()
            .register_geometry(model("bowl"), CollisionShape::Field(bowl.into()))
    );
    assert!(
        game.world()
            .register_geometry(model("pebble"), CollisionShape::Field(pebble.into()))
    );
    game.step(240);
    // The ball rolls about in the bowl on its surface, a metre from the
    // scoop's centre, never through it nor out.
    for _ in 0..12 {
        game.step(10);
        let ball = at(&game, 0);
        let r = ((ball[0]).powi(2) + (ball[1] - 1.5).powi(2) + ball[2].powi(2)).sqrt();
        assert!(
            (r - 1.0).abs() < 0.03 && ball[1] < 0.9,
            "on the bowl: {ball:?} {r}"
        );
    }
    // The moving field collides as its surface's hull: a ball on the ground.
    let pebble = at(&game, 1);
    assert!((pebble[1] - 0.5).abs() < 0.04, "{pebble:?}");
}

#[test]
fn a_cloth_drapes_over_a_distance_field_outside_it() {
    use viso_game::field::{self, DistanceField};
    let spawn = format!(
        "{GROUND} cx.spawn(Bundle::fixed(Shape::field(asset(\"models/pebble.glb\"))).at({}));
        let pole = cx.spawn(Bundle::block(Vec3F32::new(0.1f32, 0.1f32, 0.1f32)).at({}));
        cx.kit.cloth(pole, 1.6, 2.0, Vec3F32::new(1.0f32, 1.0f32, 1.0f32));",
        v(0.0, 0.8, -0.3),
        v(0.0, 2.0, 0.0),
    );
    let mut game = game(&spawn);
    let ball = DistanceField::from_fn([16; 3], 0.1, [-0.75; 3], |p| {
        field::sphere(p, [0.0; 3], 0.5)
    })
    .unwrap();
    let ball = std::sync::Arc::new(ball);
    assert!(
        game.world()
            .register_geometry(model("pebble"), CollisionShape::Field(ball.clone()))
    );
    for _ in 0..180 {
        game.frame(1.0 / 60.0);
    }
    let stage = game.stage();
    let cloth = stage.softs().next().expect("the cloth");
    // Hung through the ball's front, pushed out over it, not through it.
    let front = cloth
        .positions()
        .iter()
        .map(|p| p[2])
        .fold(f32::MIN, f32::max);
    assert!(front > 0.15, "draped over it: {front}");
    for p in cloth.positions() {
        let d = ball.distance([p[0], p[1] - 0.8, p[2] + 0.3]);
        assert!(d > -0.01, "outside the ball: {p:?} {d}");
    }
}

#[test]
fn geometry_registered_again_remakes_its_bodies() {
    let spawn = format!(
        "{GROUND} ids.push(cx.spawn(Bundle::fixed(Shape::hull(asset(\"models/pyramid.glb\"))).at({})));
        ids.push(cx.spawn(Bundle::rigid(Shape::ball(0.25f32)).at({})));",
        v(0.0, 0.0, 0.0),
        v(0.0, 4.0, 0.0),
    );
    let mut game = game(&spawn);
    let slab = |top: f32| CollisionShape::Hull {
        points: (0..8)
            .map(|k| {
                [
                    if k & 1 == 0 { -2.0 } else { 2.0 },
                    if k & 2 == 0 { 0.0 } else { top },
                    if k & 4 == 0 { -2.0 } else { 2.0 },
                ]
            })
            .collect(),
    };
    assert!(game.world().register_geometry(model("pyramid"), slab(1.0)));
    game.step(120);
    assert!((at(&game, 1)[1] - 1.25).abs() < 0.03, "{:?}", at(&game, 1));
    // Raised under it: the slab is made again and lifts the ball.
    assert!(game.world().register_geometry(model("pyramid"), slab(2.0)));
    game.step(120);
    assert!((at(&game, 1)[1] - 2.25).abs() < 0.05, "{:?}", at(&game, 1));
}

/// A crate with a child collider a metre below it, and a crate without.
fn compound(cmds: &mut Commands) {
    cmds.spawn((
        Transform::at(Vec3::new(0.0, -0.5, 0.0)),
        Body {
            kind: BodyKind::Block as u16,
            bullet: false,
        },
        Collider::cuboid(Vec3::new(50.0, 0.5, 50.0)),
    ));
    let rigid = |at: Vec3| {
        (
            Transform::at(at),
            Body {
                kind: BodyKind::Dynamic as u16,
                bullet: false,
            },
            Collider::cuboid(Vec3::splat(0.5)),
            Velocity {
                linear: Vec3::ZERO,
                angular: Vec3::ZERO,
            },
        )
    };
    let root = cmds.spawn(rigid(Vec3::new(0.0, 3.0, 0.0)));
    cmds.spawn((
        Transform::at(Vec3::new(0.0, -1.0, 0.0)),
        GlobalTransform {
            at: Vec3::new(0.0, 2.0, 0.0),
            rot: Quat::IDENTITY,
            scale: 1.0,
        },
        Parent { entity: root },
        Collider::cuboid(Vec3::splat(0.5)),
    ));
    cmds.spawn(rigid(Vec3::new(4.0, 3.0, 0.0)));
}

fn rust_game(start: fn(&mut Commands)) -> Scheduler {
    let mut game = game("");
    game.add_systems(Startup, start);
    game.rebuild_world(Rebuild::Fresh).expect("restarts");
    game
}

#[test]
fn a_child_collider_is_a_shape_of_its_parent_body() {
    let mut game = rust_game(compound);
    game.step(150);
    assert!(game.faults().is_empty(), "{:?}", game.faults());
    let world = game.world();
    // By spawn order: the store lists them by table.
    let ids: Vec<_> = (0..4).map(|i| viso_game::EntityId::new(i, 0)).collect();
    let root = world.position(ids[1]).expect("the crate");
    // Its child, a metre below, stands on the ground.
    assert!((root.y - 1.5).abs() < 0.03, "{root:?}");
    let plain = world.position(ids[3]).expect("the other");
    assert!((plain.y - 0.5).abs() < 0.03, "{plain:?}");
}

/// A lift rising at 1 m/s carrying a platform 2 m up as its child, a ball
/// on the platform.
fn lift(cmds: &mut Commands) {
    let lift = cmds.spawn((
        Transform::at(Vec3::ZERO),
        GlobalTransform {
            at: Vec3::ZERO,
            rot: Quat::IDENTITY,
            scale: 1.0,
        },
        Body {
            kind: BodyKind::Kinematic as u16,
            bullet: false,
        },
        Collider::cuboid(Vec3::splat(0.2)),
        Velocity {
            linear: Vec3::new(0.0, 1.0, 0.0),
            angular: Vec3::ZERO,
        },
    ));
    cmds.spawn((
        Transform::at(Vec3::new(0.0, 2.0, 0.0)),
        GlobalTransform {
            at: Vec3::new(0.0, 2.0, 0.0),
            rot: Quat::IDENTITY,
            scale: 1.0,
        },
        Parent { entity: lift },
        Body {
            kind: BodyKind::Block as u16,
            bullet: false,
        },
        Collider::cuboid(Vec3::new(2.0, 0.1, 2.0)),
    ));
    cmds.spawn((
        Transform::at(Vec3::new(0.0, 2.4, 0.0)),
        Body {
            kind: BodyKind::Dynamic as u16,
            bullet: false,
        },
        Collider {
            shape: viso_game::ShapeKind::Ball as u16,
            ..Collider::cuboid(Vec3::splat(0.25))
        },
        Velocity {
            linear: Vec3::ZERO,
            angular: Vec3::ZERO,
        },
    ));
}

#[test]
fn a_child_body_carries_what_stands_on_it_along_with_its_parent() {
    let mut game = rust_game(lift);
    game.step(60);
    assert!(game.faults().is_empty(), "{:?}", game.faults());
    let world = game.world();
    // By spawn order: the store lists them by table.
    let ids: Vec<_> = (0..4).map(|i| viso_game::EntityId::new(i, 0)).collect();
    let lift = world.position(ids[0]).expect("the lift");
    assert!((lift.y - 1.0).abs() < 0.03, "{lift:?}");
    // Its own pose stays the platform's place in the lift's space.
    assert_eq!(world.position(ids[1]), Some(Vec3::new(0.0, 2.0, 0.0)));
    let ball = world.position(ids[2]).expect("the ball");
    // On the platform a tick behind the lift: 3.35 less a frame's rise.
    assert!(ball.y > 3.25 && ball.y < 3.4, "{ball:?}");
}

fn shot(bullet: bool) -> f32 {
    let bullet = if bullet { ".bullet()" } else { "" };
    let spawn = format!(
        "cx.spawn(Bundle::kinematic(Shape::cuboid({})).at({}));
        ids.push(cx.spawn(Bundle::rigid(Shape::ball(0.05f32)).density(1000.0f32){bullet}.at({})));
        SHOOT: frame.physics.impulse(ids[0], {});",
        v(0.1, 4.0, 4.0),
        v(5.0, 2.0, 0.0),
        v(0.0, 2.0, 0.0),
        v(200.0, 0.0, 0.0),
    );
    let mut game = game(&spawn);
    game.step(12);
    at(&game, 0)[0]
}

#[test]
fn a_bullet_does_not_pass_through_a_thin_moving_body() {
    let caught = shot(true);
    assert!(caught < 5.0, "the bullet stopped at the plate: {caught}");
    let through = shot(false);
    assert!(through > 5.0, "a plain body passes it: {through}");
}

#[test]
fn a_world_of_shapes_restores_bit_for_bit() {
    let spawn = format!(
        "{GROUND} cx.spawn(Bundle::fixed(Shape::mesh(asset(\"models/floor.glb\"))).at({}));
        ids.push(cx.spawn(Bundle::rigid(Shape::hull(asset(\"models/pyramid.glb\"))).at({}).turn({}, 30.0f32)));
        ids.push(cx.spawn(Bundle::rigid(Shape::ball(0.3f32)).bullet().at({})));",
        v(10.0, 0.0, 0.0),
        v(0.0, 4.0, 0.0),
        v(1.0, 0.0, 1.0),
        v(10.0, 5.0, 0.0),
    );
    let make = || {
        let game = game(&spawn);
        game.world().register_geometry(model("pyramid"), pyramid());
        game.world().register_geometry(model("floor"), floor());
        game
    };
    let mut game = make();
    game.step(20);
    let saved = game.snapshot();
    assert!(!saved.degraded());
    let ahead: Vec<u64> = (0..90)
        .map(|_| {
            game.step(1);
            game.snapshot().hash()
        })
        .collect();
    let mut other = make();
    other.step(2);
    assert!(!other.restore(&saved).degraded);
    let again: Vec<u64> = (0..90)
        .map(|_| {
            other.step(1);
            other.snapshot().hash()
        })
        .collect();
    assert_eq!(again, ahead);
}

/// The bowl of a distance field: a block 3 m across and a metre high, a
/// ball of 1.2 m scooped from its top.
fn bowl() -> CollisionShape {
    use viso_game::field::{self, DistanceField};
    let bowl = |p: [f32; 3]| {
        field::cuboid(p, [0.0, 0.5, 0.0], [1.5, 0.5, 1.5]).max(-field::sphere(
            p,
            [0.0, 1.5, 0.0],
            1.2,
        ))
    };
    CollisionShape::Field(
        DistanceField::from_fn([41, 21, 41], 0.1, [-2.0, -0.5, -2.0], bowl)
            .unwrap()
            .into(),
    )
}

#[test]
fn a_ball_meets_a_field_itself_a_box_its_surface_and_both_load_from_bytes_bit_for_bit() {
    let spawn = format!(
        "{GROUND} cx.spawn(Bundle::fixed(Shape::field(asset(\"models/bowl.glb\"))).at({}));
        ids.push(cx.spawn(Bundle::rigid(Shape::ball(0.2f32)).at({})));
        ids.push(cx.spawn(Bundle::rigid(Shape::cuboid(Vec3F32::new(0.2f32, 0.2f32, 0.2f32))).at({})));",
        v(0.0, 0.0, 0.0),
        v(0.5, 0.8, 0.2),
        v(1.25, 1.6, 1.25),
    );
    let make = || {
        let game = game(&spawn);
        game.world().register_geometry(model("bowl"), bowl());
        game
    };
    let mut game = make();
    game.step(120);
    // The ball on the field's scoop, a metre from its centre; the box held
    // up on the rim by the field's surface, a cell or so below the field's
    // own top.
    let ball = at(&game, 0);
    let r = (ball[0].powi(2) + (ball[1] - 1.5).powi(2) + ball[2].powi(2)).sqrt();
    assert!(
        (r - 1.0).abs() < 0.02 && ball[1] < 0.9,
        "on the field: {ball:?} {r}"
    );
    let block = at(&game, 1);
    assert!(
        block[1] > 1.0 && block[1] < 1.25,
        "on the surface: {block:?}"
    );
    let saved = game.snapshot();
    assert!(!saved.degraded());
    let ahead: Vec<u64> = (0..90)
        .map(|_| {
            game.step(1);
            game.snapshot().hash()
        })
        .collect();
    let decoded = viso_game::GameSnapshot::decode(&saved.encode()).expect("decoded");
    let mut other = make();
    other.step(2);
    assert!(!other.restore(&decoded).degraded);
    let again: Vec<u64> = (0..90)
        .map(|_| {
            other.step(1);
            other.snapshot().hash()
        })
        .collect();
    assert_eq!(again, ahead);
    assert_eq!(at(&other, 0), at(&game, 0));
}
