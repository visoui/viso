//! A viewport's editor on a paused World: a press picks the body under it,
//! a drag of its gizmo's handle moves it, snapped, and the finished drag
//! is kept as an edit of its scene key; the selection draws over the scene;
//! a press on a static cell's box selects the box.

use std::rc::Rc;

use viso_behavior::{Budget, Module, Vm};
use viso_dsl::frontend::{Origin, compile_file_for};
use viso_dsl::hir::TargetProfile;
use viso_game::editor::GizmoMode;
use viso_game::kit::CameraView;
use viso_game::{EntityId, Keyed, SceneKey, Scheduler};
use viso_game_view::{Editor, EditorPointer, Press};
use viso_render::scene3d::{SceneFrame, Vec3};

fn vec3(x: f32, y: f32, z: f32) -> Vec3 {
    Vec3::new(x, y, z)
}

const SOURCE: &str = r#"
import viso::game::{Startup, GameStart, Bundle};
import viso::game::scene::{Scene, SceneKey};
import viso::math::Vec3F32;

const TOWN: Scene = Scene::new()
    .static_box(Vec3F32::new(0.0f32, -0.5f32, 0.0f32), Vec3F32::new(30.0f32, 1.0f32, 30.0f32))
    .entity(Bundle::character(Vec3F32::new(0.8f32, 1.8f32, 0.8f32)).at(Vec3F32::new(1.0f32, 0.9f32, 1.0f32)), SceneKey::new("hero"));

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

fn game() -> Scheduler {
    let mut vm = Vm::new(module_of(SOURCE), Budget::default());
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

const ASPECT: f32 = 16.0 / 9.0;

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

/// Where `p` shows in clip space through `view()`.
fn ndc(p: Vec3) -> [f32; 2] {
    let v = view();
    let forward = (v.target - v.eye).normalize();
    let right = forward.cross(v.up).normalize();
    let up = right.cross(forward);
    let rel = p - v.eye;
    let t = (v.fov.to_radians() * 0.5).tan();
    let depth = rel.dot(forward);
    [
        rel.dot(right) / (depth * t * ASPECT),
        rel.dot(up) / (depth * t),
    ]
}

fn at(press: Press, p: Vec3) -> EditorPointer {
    EditorPointer {
        press,
        ndc: ndc(p),
        aspect: ASPECT,
        mode: GizmoMode::Move,
        snap: true,
    }
}

#[test]
fn a_press_picks_and_a_drag_of_the_handle_moves_the_body_snapped() {
    let game = game();
    let id = hero(&game);
    let world = game.world();
    let mut bodies = Vec::new();
    world.extract(1.0, &mut bodies);
    let mut editor = Editor::default();
    let pivot = world.position(id).unwrap();
    // A development session takes the scene's rewrites.
    viso_view::source_edit::open(true);

    assert!(editor.pointer(&at(Press::Down, pivot), world, &view(), &bodies));
    assert_eq!(editor.selected(), Some(id), "the press picks the hero");
    // A press on the sky lets it go; one on the hero takes it again.
    assert!(editor.pointer(
        &at(Press::Down, pivot + vec3(0.0, 6.0, 0.0)),
        world,
        &view(),
        &bodies
    ));
    assert_eq!(editor.selected(), None);
    editor.pointer(&at(Press::Down, pivot), world, &view(), &bodies);
    assert_eq!(editor.selected(), Some(id));

    // The gizmo's x handle, a steady share of the view from the eye.
    let size = (pivot - view().eye).length() * 0.15;
    let handle = pivot + vec3(size * 0.7, 0.0, 0.0);
    assert!(!editor.pointer(&at(Press::Down, handle), world, &view(), &bodies));
    assert!(editor.pointer(
        &at(Press::Move, handle + vec3(0.6, 0.0, 0.0)),
        world,
        &view(),
        &bodies
    ));
    assert!(editor.pointer(
        &at(Press::Up, handle + vec3(1.1, 0.0, 0.0)),
        world,
        &view(),
        &bodies
    ));
    let moved = world.position(id).unwrap();
    assert!(
        (moved.x - (pivot.x + 1.0)).abs() < 1e-3,
        "snapped to the grid: {moved:?}"
    );
    assert!((moved.y - pivot.y).abs() < 1e-4 && (moved.z - pivot.z).abs() < 1e-4);

    let edits = editor.take_edits();
    assert_eq!(edits.len(), 1, "one finished drag");
    assert_eq!(edits[0].entity, id);
    assert_eq!(edits[0].key, Some(SceneKey::new("hero").0));
    assert!((edits[0].transform.at - moved).length() < 1e-4);
    assert!(editor.take_edits().is_empty(), "taken once");
    // The session was asked to rewrite the scene that places the hero.
    let asked = viso_view::source_edit::take();
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].containing, "SceneKey::new");
    let rewritten = (asked[0].rewrite)(SOURCE).expect("the scene places the hero");
    assert!(
        rewritten.contains(".at(Vec3F32::new(2.0f32, 0.9f32, 1.0f32)), SceneKey::new(\"hero\"))"),
        "{rewritten}"
    );
    assert_eq!((asked[0].rewrite)("const A: I64 = 1;"), None);
    viso_view::source_edit::open(false);

    // The selection's twelve edges and the gizmo's lines.
    world.extract(1.0, &mut bodies);
    let mut frame = SceneFrame::new();
    editor.draw(&mut frame, &view(), &bodies);
    assert!(frame.instance_count() > 12, "{}", frame.instance_count());
    editor.select(None);
    let mut empty = SceneFrame::new();
    editor.draw(&mut empty, &view(), &bodies);
    assert_eq!(empty.instance_count(), 0, "nothing selected draws nothing");
}

/// A press on the ground, a static cell's box, selects that box; a press on
/// the hero standing on it takes the hero instead.
#[test]
fn a_press_on_a_static_box_selects_it_and_a_body_before_it_wins() {
    let game = game();
    let id = hero(&game);
    let world = game.world();
    let mut bodies = Vec::new();
    world.extract(1.0, &mut bodies);
    let mut editor = Editor::default();
    assert!(editor.pointer(
        &at(Press::Down, vec3(4.0, 0.0, 2.0)),
        world,
        &view(),
        &bodies
    ));
    let hit = editor.selected_static().expect("the ground");
    assert_eq!(editor.selected(), None);
    assert!(
        (hit.half - vec3(15.0, 0.5, 15.0)).length() < 1e-4,
        "{hit:?}"
    );
    let mut frame = SceneFrame::new();
    editor.draw(&mut frame, &view(), &bodies);
    assert_eq!(frame.instance_count(), 12, "its box's edges, no gizmo");
    let pivot = world.position(id).unwrap();
    editor.pointer(&at(Press::Down, pivot), world, &view(), &bodies);
    assert_eq!(editor.selected(), Some(id));
    assert_eq!(editor.selected_static(), None);
}

/// While editing, the static cells are outlined, and the panels show the
/// selected entity's components at the left and the counters at the right.
#[test]
fn the_editor_outlines_the_cells_and_shows_the_selections_components() {
    use viso_game::editor::{OverlayKind, cell_overlays};
    let game = game();
    let world = game.world();
    let overlays = cell_overlays(world);
    assert!(
        overlays.iter().any(|o| o.kind == OverlayKind::Static),
        "{overlays:?}"
    );
    let mut editor = Editor::default();
    let mut frame = SceneFrame::new();
    editor.draw_overlays(&mut frame, &view(), world);
    assert!(frame.instance_count() >= 12, "{}", frame.instance_count());
    let panels = editor.panels(&game);
    assert_eq!(panels.len(), 1, "the counters alone");
    editor.select(Some(hero(&game)));
    let panels = editor.panels(&game);
    assert_eq!(panels.len(), 2);
    assert!(
        panels[0].0.contains("Transform\n  at: ("),
        "{}",
        panels[0].0
    );
    assert!(panels[0].1[0] < 0.0 && panels[1].1[0] > 0.0);
    assert!(panels[1].0.starts_with("game.tick_ms"), "{}", panels[1].0);
}
