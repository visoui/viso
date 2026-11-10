//! Procedural content in a game: a constant scene with a generated
//! interior and trees, evaluated while compiling, spawns as written scenes
//! do; every room of the interior is walked to from every other through
//! the doors, and the trees stand where they grew, the same each build.

use std::rc::Rc;

use viso_behavior::{Budget, Vm};
use viso_dsl::frontend::{Origin, compile_file_in};
use viso_game::Scheduler;
use viso_game::procgen::interior;
use viso_math::Vec3;

const GAME: &str = r#"
import viso::game::{Startup, GameStart};
import viso::game::scene::Scene;
import viso::math::Vec3F32;

const HOUSE: Scene = Scene::new()
    .static_box(Vec3F32::new(0.0f32, -0.6f32, 0.0f32), Vec3F32::new(80.0f32, 1.0f32, 80.0f32))
    .interior(Vec3F32::new(0.0f32, 0.0f32, 0.0f32), Vec3F32::new(20.0f32, 3.0f32, 14.0f32), 6, 11)
    .tree(Vec3F32::new(18.0f32, 0.0f32, 0.0f32), 8.0f32, 3)
    .tree(Vec3F32::new(-18.0f32, 0.0f32, 4.0f32), 6.0f32, 4);

system Setup implements Startup {
    state spawned = 0;
    action startup(cx: GameStart) {
        spawned = cx.spawn_scene(HOUSE);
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
    let compiled = compile_file_in(GAME, &origin, viso_game::natives());
    let errors: Vec<_> = compiled.errors().collect();
    assert!(errors.is_empty(), "{errors:#?}");
    let module = compiled.behavior.bytecode().expect("bytecode");
    let mut vm = Vm::new(Rc::new(module), Budget::default());
    vm.link(&viso_game::natives(), &[]).expect("link");
    Scheduler::new(vm).expect("a game")
}

#[test]
fn every_room_of_a_generated_interior_is_walked_to_from_the_first() {
    let game = game();
    let house = interior(Vec3::new(0.0, 0.0, 0.0), Vec3::new(20.0, 3.0, 14.0), 6, 11).unwrap();
    assert_eq!(house.rooms.len(), 6);
    let world = game.world();
    let at = |r: &viso_game::procgen::Room| {
        let c = r.centre();
        Vec3::new(c[0], 0.9, c[1])
    };
    let from = at(&house.rooms[0]);
    for room in &house.rooms[1..] {
        let to = at(room);
        let path = world.find_path(from, to);
        let end = *path.last().expect("a path");
        let off = ((end.x - to.x).powi(2) + (end.z - to.z).powi(2)).sqrt();
        // The walls stop the grid's paths, so reaching it is going through
        // the doors.
        assert!(off < 0.6, "{room:?} not reached: ends {off} m off");
    }
    // Outside the house, round its walls, a tree stands where it grew.
    let near = world.find_path(Vec3::new(14.0, 0.9, 0.0), Vec3::new(18.0, 0.9, 0.0));
    let end = *near.last().expect("a path");
    assert!(
        (end.x - 18.0).abs() > 0.3,
        "the trunk stands in the way: {end:?}"
    );
}

#[test]
fn a_generated_scene_is_the_same_each_build() {
    let a = game();
    let b = game();
    assert_eq!(a.snapshot().hash(), b.snapshot().hash());
    let counted = |g: &Scheduler| {
        g.world()
            .static_cells()
            .iter()
            .filter_map(|(_, _, cell)| cell.as_ref().map(|c| c.boxes.len()))
            .sum::<usize>()
    };
    assert!(counted(&a) > 60, "{} static boxes", counted(&a));
    assert_eq!(counted(&a), counted(&b));
}
