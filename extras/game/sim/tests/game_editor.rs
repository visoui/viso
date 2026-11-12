//! The in-game editor's model: an entity's components field by field and
//! an edit of one, a placement the physics follows, a ray through the view
//! that picks the body under it, the gizmos' handles and snapped drags, and
//! a keyed entity's move written back into its scene's source.

use std::rc::Rc;

use viso_behavior::{Budget, Module, Vm};
use viso_dsl::frontend::{Origin, compile_file_for};
use viso_dsl::hir::TargetProfile;
use viso_game::editor::{
    Axis, Drag, EditError, FieldValue, GizmoMode, Snap, handle_at, pick, profile_rows, ray_through,
};
use viso_game::kit::CameraView;
use viso_game::{EntityId, Keyed, SceneKey, Scheduler, Transform};
use viso_math::{Quat, Vec3, vec3};

const SOURCE: &str = r#"
import viso::game::{Startup, GameStart, Bundle};
import viso::game::scene::{Scene, SceneKey};
import viso::math::Vec3F32;

enum Mood { calm; angry }

@derive(Component)
record Temper { mood: Mood; patience: F32 }

const TOWN: Scene = Scene::new()
    .static_box(Vec3F32::new(0.0f32, -0.5f32, 0.0f32), Vec3F32::new(30.0f32, 1.0f32, 30.0f32))
    .entity(Bundle::character(Vec3F32::new(0.8f32, 1.8f32, 0.8f32)).at(Vec3F32::new(1.0f32, 0.9f32, 1.0f32)).with(Temper { mood: Mood::angry, patience: 2.0f32 }), SceneKey::new("hero"));

system Setup implements Startup {
    action startup(cx: GameStart) {
        cx.spawn_scene(TOWN);
    }
}
"#;

fn module_of(source: &str) -> Rc<Module> {
    let origin = Origin {
        package: "app".to_owned(),
        module: vec!["main".to_owned()],
        language: None,
        ..Default::default()
    };
    let compiled = compile_file_for(
        source,
        &origin,
        viso_game::natives(),
        TargetProfile::default(),
    );
    let errors: Vec<_> = compiled.errors().collect();
    assert!(errors.is_empty(), "{errors:#?}");
    let module = compiled.behavior.bytecode().expect("verified bytecode");
    Rc::new(module.with_tick_rate(60).expect("a tick rate"))
}

fn game(source: &str) -> Scheduler {
    let mut vm = Vm::new(module_of(source), Budget::default());
    vm.link(&viso_game::natives(), &[]).expect("link");
    let mut game = Scheduler::new(vm).expect("a game");
    game.step(1);
    game
}

fn hero(game: &Scheduler) -> EntityId {
    let world = game.world();
    let key = SceneKey::new("hero").0;
    world
        .entities()
        .into_iter()
        .find(|&e| world.store().get::<Keyed>(e).is_some_and(|k| k.key == key))
        .expect("the hero")
}

#[test]
fn an_entity_shows_its_components_by_field_and_takes_an_edit() {
    let game = game(SOURCE);
    let id = hero(&game);
    let world = game.world();
    let shown = world.inspect(id).expect("alive");
    let names: Vec<&str> = shown.iter().map(|c| &*c.name).collect();
    assert!(names.iter().any(|n| n.ends_with("Transform")), "{names:?}");
    let temper = shown
        .iter()
        .find(|c| c.name.ends_with("Temper"))
        .expect("the record component");
    assert_eq!(
        temper.fields[0].value,
        FieldValue::Enum(1, Some("angry".into()))
    );
    assert_eq!(temper.fields[1].value, FieldValue::Float(2.0));

    world
        .edit(
            id,
            "Temper",
            "mood",
            &FieldValue::Enum(0, Some("calm".into())),
        )
        .expect("an edit");
    world
        .edit(id, "Temper", "patience", &FieldValue::Float(5.5))
        .expect("an edit");
    let temper = world.inspect(id).unwrap();
    let temper = temper.iter().find(|c| c.name.ends_with("Temper")).unwrap();
    assert_eq!(
        temper.fields[0].value,
        FieldValue::Enum(0, Some("calm".into()))
    );
    assert_eq!(temper.fields[1].value, FieldValue::Float(5.5));

    assert_eq!(
        world.edit(id, "Temper", "grudge", &FieldValue::Int(1)),
        Err(EditError::NoField("grudge".into()))
    );
    assert!(matches!(
        world.edit(id, "Temper", "patience", &FieldValue::Bool(true)),
        Err(EditError::Mismatch { .. })
    ));
    assert!(matches!(
        world.edit(
            id,
            "Temper",
            "mood",
            &FieldValue::Enum(0, Some("sulky".into()))
        ),
        Err(EditError::Mismatch { .. })
    ));
    assert_eq!(
        world.edit(id, "Wings", "span", &FieldValue::Int(1)),
        Err(EditError::NoComponent("Wings".into()))
    );
}

#[test]
fn a_placed_body_stays_where_it_was_put() {
    let mut game = game(SOURCE);
    let id = hero(&game);
    let to = vec3(-4.0, 0.9, 3.0);
    let mut t = *game.world().store().get::<Transform>(id).unwrap();
    t.at = to;
    game.world().place(id, t).expect("placed");
    assert_eq!(game.world().position(id), Some(to));
    game.step(10);
    let at = game.world().position(id).unwrap();
    assert!(
        (at.x - to.x).abs() < 0.05 && (at.z - to.z).abs() < 0.05,
        "the physics took the new place: {at:?}"
    );
}

fn view() -> CameraView {
    CameraView {
        eye: vec3(1.0, 3.0, 9.0),
        target: vec3(1.0, 0.9, 1.0),
        up: vec3(0.0, 1.0, 0.0),
        fov: 60.0,
        ortho: 0.0,
        flat: false,
        near: 0.1,
        far: 500.0,
    }
}

#[test]
fn a_ray_through_the_view_picks_the_body_under_it() {
    let game = game(SOURCE);
    let id = hero(&game);
    let mut bodies = Vec::new();
    game.world().extract(1.0, &mut bodies);
    let centre = ray_through(&view(), 16.0 / 9.0, [0.0, 0.0]).unwrap();
    assert_eq!(pick(&centre, &bodies).map(|(e, _)| e), Some(id));
    let aside = ray_through(&view(), 16.0 / 9.0, [0.9, 0.9]).unwrap();
    assert_eq!(pick(&aside, &bodies), None);
    // An orthographic view casts along the view from its plane.
    let flat = CameraView {
        ortho: 10.0,
        ..view()
    };
    let r = ray_through(&flat, 1.0, [0.5, 0.0]).unwrap();
    assert!((r.direction - (flat.target - flat.eye).normalize()).length() < 1e-6);
    assert!((r.origin.x - (1.0 + 2.5)).abs() < 1e-4);
}

/// A ray from above the pivot's +z side down onto the point `p`.
fn ray_to(p: Vec3) -> viso_game::editor::Ray {
    let from = p + vec3(0.0, 4.0, 6.0);
    viso_game::editor::Ray {
        origin: from,
        direction: (p - from).normalize(),
    }
}

#[test]
fn a_gizmo_handle_drags_snapped() {
    let start = Transform::at(vec3(0.0, 0.0, 0.0));
    let pivot = start.at;
    assert_eq!(
        handle_at(GizmoMode::Move, pivot, 1.0, &ray_to(vec3(0.7, 0.0, 0.0))),
        Some(Axis::X)
    );
    assert_eq!(
        handle_at(GizmoMode::Move, pivot, 1.0, &ray_to(vec3(0.0, 0.0, 0.6))),
        Some(Axis::Z)
    );
    assert_eq!(
        handle_at(GizmoMode::Move, pivot, 1.0, &ray_to(vec3(0.6, 0.0, 0.6))),
        None
    );

    let drag = Drag::begin(
        GizmoMode::Move,
        Axis::X,
        start,
        &ray_to(vec3(0.5, 0.0, 0.0)),
    )
    .unwrap();
    let moved = drag.to(&ray_to(vec3(1.83, 0.3, 0.0)), Snap::GRID);
    assert!((moved.at.x - 1.25).abs() < 1e-4, "{:?}", moved.at);
    assert_eq!((moved.at.y, moved.at.z), (0.0, 0.0), "along the axis only");
    let free = drag.to(&ray_to(vec3(1.83, 0.0, 0.0)), Snap::NONE);
    assert!((free.at.x - 1.33).abs() < 1e-3, "{:?}", free.at);

    let turn = Drag::begin(
        GizmoMode::Turn,
        Axis::Y,
        start,
        &ray_to(vec3(0.0, 0.0, 1.0)),
    )
    .unwrap();
    let turned = turn.to(&ray_to(vec3(1.0, 0.0, 0.1)), Snap::GRID);
    let want = Quat::from_axis_angle(vec3(0.0, 1.0, 0.0), 90f32.to_radians());
    assert!(turned.rot.dot(want).abs() > 0.9999, "{:?}", turned.rot);

    let scale = Drag::begin(
        GizmoMode::Scale,
        Axis::X,
        start,
        &ray_to(vec3(1.0, 0.0, 0.0)),
    )
    .unwrap();
    let scaled = scale.to(&ray_to(vec3(2.04, 0.0, 0.0)), Snap::GRID);
    assert!((scaled.scale - 2.0).abs() < 1e-4, "{}", scaled.scale);
}

#[test]
fn a_moved_entity_is_written_back_into_its_scene_and_bakes_there() {
    let at = vec3(-3.0, 0.9, 2.5);
    let edited = viso_game::scene_edit::place_keyed(SOURCE, "hero", viso_game::Transform::at(at))
        .expect("an edit");
    assert_eq!(
        edited.lines().filter(|l| !SOURCE.contains(*l)).count(),
        1,
        "one line changed:\n{edited}"
    );
    let game = game(&edited);
    let placed = game.world().position(hero(&game)).unwrap();
    assert!((placed - at).length() < 0.05, "{placed:?}");
    // Scaled too, it spawns at that scale from the source.
    let scaled = viso_game::Transform {
        scale: 1.5,
        ..viso_game::Transform::at(at)
    };
    let edited = viso_game::scene_edit::place_keyed(SOURCE, "hero", scaled).expect("an edit");
    let game = self::game(&edited);
    let t = game
        .world()
        .get::<viso_game::Transform>(hero(&game))
        .unwrap();
    assert_eq!(t.scale, 1.5, "{edited}");
}

#[test]
fn the_profiler_rows_name_the_counters() {
    let game = game(SOURCE);
    let rows = profile_rows(&game.counters());
    assert!(rows.iter().any(|(n, _)| *n == "game.tick_ms"));
    assert!(rows.iter().any(|(n, v)| *n == "game.tables" && v != "0"));
}

const LAND: &str = r#"
import viso::game::{Startup, GameStart};
import viso::game::scene::Scene;
import viso::game::kit::{Terrain, Prefab};
import viso::math::Vec3F32;

const LAND: Scene = Scene::new()
    .terrain(Terrain::flat(40.0));

system Setup implements Startup {
    action startup(cx: GameStart) {
        cx.spawn_scene(LAND);
    }
}
"#;

/// A ray straight down onto `(x, z)` from high above.
fn down_at(x: f32, z: f32) -> viso_game::editor::Ray {
    viso_game::editor::Ray {
        origin: vec3(x, 30.0, z),
        direction: vec3(0.0, -1.0, 0.0),
    }
}

#[test]
fn a_brush_stroke_raises_the_ground_a_press_meets() {
    use viso_game::editor::ground_hit;
    let flat = game(LAND);
    let hit = ground_hit(&down_at(4.0, -4.0), flat.world(), 500.0).expect("the ground");
    assert!(hit.y.abs() < 1e-3, "{hit:?}");
    assert_eq!(
        viso_game::scene_edit::terrain_scene(LAND).as_deref(),
        Some("LAND")
    );
    let mut source = LAND.to_owned();
    for _ in 0..2 {
        source =
            viso_game::scene_edit::add_sculpt(&source, "LAND", hit, 3.0, 1.0).expect("a stroke");
    }
    let raised = game(&source);
    let hit = ground_hit(&down_at(4.0, -4.0), raised.world(), 500.0).expect("the ground");
    assert!((hit.y - 2.0).abs() < 1e-3, "{hit:?}");
    let slant = viso_game::editor::Ray {
        origin: vec3(-10.0, 10.0, -4.0),
        direction: vec3(14.0, -9.0, 0.0).normalize(),
    };
    let met = ground_hit(&slant, raised.world(), 500.0).expect("the slope");
    assert!(met.x < 4.0 && met.y > 0.0 && met.y < 2.0, "{met:?}");
    // Off any terrain, the plane of the floor; looking up, nothing.
    assert!(ground_hit(&down_at(400.0, 0.0), raised.world(), 500.0).is_some_and(|p| p.y == 0.0));
    let up = viso_game::editor::Ray {
        origin: vec3(0.0, 5.0, 0.0),
        direction: vec3(0.0, 1.0, 0.0),
    };
    assert_eq!(ground_hit(&up, raised.world(), 500.0), None);
}

#[test]
fn the_palette_steps_over_what_a_tool_cannot_take() {
    use viso_game::editor::{Palette, Tool, tools_text};
    use viso_game::kit::Prefab;
    let p = Palette::default();
    assert_eq!(p.prefab(), Prefab::Hero);
    assert_eq!(p.step(1, Tool::Place).name(), "villager");
    assert_eq!(p.step(-1, Tool::Place).name(), "goal");
    // Scatter strews only static prefabs.
    let s = p.fit(Tool::Scatter);
    assert_eq!(s.name(), "wall");
    assert_eq!(s.step(3, Tool::Scatter).name(), "rock");
    assert_eq!(s.step(-1, Tool::Scatter).name(), "barrel");
    assert_eq!(Tool::Lower.next(), Tool::Select);
    let text = tools_text(Tool::Scatter, s);
    assert!(
        text.contains("> scatter") && text.contains("> wall"),
        "{text}"
    );
    assert!(!text.contains("villager"), "{text}");
    assert!(!tools_text(Tool::Raise, s).contains("wall"));
}
