//! Procedural content in a game: a constant scene with a generated
//! interior and trees, evaluated while compiling, spawns as written scenes
//! do; every room of the interior is walked to from every other through
//! the doors, and the trees stand where they grew, the same each build.

use std::rc::Rc;

use viso_behavior::{Budget, Vm};
use viso_dsl::frontend::{Origin, compile_file_in};
use viso_game::Scheduler;
use viso_game::procgen::{building, interior, river};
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
    game_of(GAME)
}

fn game_of(source: &str) -> Scheduler {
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

const TOWN: &str = r#"
import viso::game::{Startup, GameStart};
import viso::game::kit::Terrain;
import viso::game::scene::Scene;
import viso::math::Vec3F32;

const TOWN: Scene = Scene::new()
    .static_box(Vec3F32::new(0.0f32, -0.6f32, 0.0f32), Vec3F32::new(60.0f32, 1.0f32, 60.0f32))
    .building(Vec3F32::new(0.0f32, 0.0f32, 0.0f32), Vec3F32::new(14.0f32, 3.0f32, 10.0f32), 3, 3, 5);

system Setup implements Startup {
    state spawned = 0;
    action startup(cx: GameStart) {
        spawned = cx.spawn_scene(TOWN);
    }
}
"#;

#[test]
fn every_room_of_every_storey_is_walked_to_from_the_door_up_the_stairs() {
    let game = game_of(TOWN);
    let house = building(Vec3::ZERO, Vec3::new(14.0, 3.0, 10.0), 3, 3, 5).unwrap();
    let world = game.world();
    let e = house.entrance;
    let from = Vec3::new(e[0], 0.0, e[2]);
    for (s, rooms) in house.storeys.iter().enumerate() {
        let floor = s as f32 * 3.0;
        for room in rooms {
            let c = room.centre();
            let to = Vec3::new(c[0], floor + 0.9, c[1]);
            let path = world.find_path(from, to);
            let end = *path.last().expect("a path");
            let off = ((end.x - to.x).powi(2) + (end.z - to.z).powi(2)).sqrt();
            assert!(
                off < 0.6 && (end.y - floor).abs() < 0.6,
                "storey {s}, {room:?} not reached: ends at {end:?}"
            );
            // Up through the flights below it, never steeper than a step
            // a sample: the path climbs the stairs, it does not jump.
            let mut prev = from;
            for p in &path {
                let run = ((p.x - prev.x).powi(2) + (p.z - prev.z).powi(2)).sqrt();
                assert!(
                    (p.y - prev.y).abs() <= run + 0.5,
                    "storey {s}: {prev:?} to {p:?}"
                );
                prev = *p;
            }
        }
    }
}

const VALLEY: &str = r#"
import viso::game::{Startup, GameStart};
import viso::game::kit::Terrain;
import viso::game::scene::Scene;
import viso::math::Vec3F32;

const VALLEY: Scene = Scene::new()
    .terrain(Terrain::flat(96.0))
    .river(Terrain::flat(96.0), Vec3F32::new(-40.0f32, 0.0f32, -6.0f32), Vec3F32::new(40.0f32, 0.0f32, 6.0f32), 4.0f32, 1.5f32, 7)
    .roads([Vec3F32::new(-30.0f32, 0.0f32, -30.0f32), Vec3F32::new(30.0f32, 0.0f32, -28.0f32), Vec3F32::new(0.0f32, 0.0f32, -10.0f32)], 3.0f32, 2);

system Setup implements Startup {
    state spawned = 0;
    action startup(cx: GameStart) {
        spawned = cx.spawn_scene(VALLEY);
    }
}
"#;

#[test]
fn a_river_is_waded_across_down_its_banks() {
    let game = game_of(VALLEY);
    let flat = viso_game::kit::Terrain::flat(96.0);
    let course = river(
        &flat,
        Vec3::new(-40.0, 0.0, -6.0),
        Vec3::new(40.0, 0.0, 6.0),
        4.0,
        1.5,
        7,
    )
    .unwrap()
    .course;
    let world = game.world();
    // Across the middle of its course, from one bank to the other.
    let mid = course[course.len() / 2];
    let (from, to) = (
        Vec3::new(mid[0], 0.9, mid[2] - 12.0),
        Vec3::new(mid[0], 0.9, mid[2] + 12.0),
    );
    let path = world.find_path(from, to);
    let end = *path.last().expect("a path");
    assert!(
        (end.x - to.x).abs() < 0.6 && (end.z - to.z).abs() < 0.6,
        "not across: ends at {end:?}"
    );
    // Its water is drawn only: down the bank under the water's top,
    // towards its bed 0.6 of its depth under it.
    let bed = mid[1] - 0.6 * 1.5;
    let into = world.find_path(from, Vec3::new(mid[0], bed + 0.9, mid[2]));
    let end = *into.last().expect("a path");
    let off = ((end.x - mid[0]).powi(2) + (end.z - mid[2]).powi(2)).sqrt();
    assert!(
        end.y < mid[1] - 0.2 && end.y >= bed - 0.05 && off < 2.0,
        "into the water: ends at {end:?}, {off} off its middle, the water at {} and the bed at {bed}",
        mid[1]
    );
    // The roads lie on the bank, a road's top just above it.
    let on = world.find_path(Vec3::new(-30.0, 0.9, -30.0), Vec3::new(30.0, 0.9, -28.0));
    let end = *on.last().expect("a path");
    assert!((end.x - 30.0).abs() < 0.6, "{end:?}");
    assert!(on.iter().all(|p| p.y < 0.2), "{on:?}");
}
