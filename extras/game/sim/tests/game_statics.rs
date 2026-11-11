//! The static world: static cells resident in a revision by cell and content
//! hash, their boxes stopping characters as blocks do, loaded, unloaded and
//! restored with the revision, at a cost per cell, not per box.

use std::rc::Rc;
use std::sync::Arc;

use viso_behavior::{Budget, Vm};
use viso_dsl::frontend::{Origin, compile_file_in};
use viso_game::{GameSnapshot, Scheduler, StaticBox, StaticCell};

const FALLING: &str = r#"
import viso::game::{Startup, GameStart, Bundle};
import viso::math::Vec3F32;

system Setup implements Startup {
    state hero = 0;
    action startup(cx: GameStart) {
        cx.spawn(Bundle::player().at(Vec3F32::new(0.0f32, 3.0f32, 0.0f32)));
    }
}
"#;

fn new_game() -> Scheduler {
    let origin = Origin {
        package: "app".to_owned(),
        module: vec!["main".to_owned()],
        language: None,
        ..Default::default()
    };
    let compiled = compile_file_in(FALLING, &origin, viso_game::natives());
    let errors: Vec<_> = compiled.errors().collect();
    assert!(errors.is_empty(), "{errors:#?}");
    let module = compiled.behavior.bytecode().expect("bytecode");
    let module = Rc::new(module.with_tick_rate(60).expect("a tick rate"));
    let mut vm = Vm::new(module, Budget::default());
    vm.link(&viso_game::natives(), &[]).expect("link");
    Scheduler::new(vm).expect("a game")
}

/// A floor at `y = 0` and `n - 1` pillars far from it.
fn floor(n: usize) -> Arc<StaticCell> {
    let mut boxes = vec![StaticBox {
        one_way: false,
        decor: false,
        at: [0.0, -0.5, 0.0],
        half: [10.0, 0.5, 10.0],
    }];
    boxes.extend((1..n).map(|i| StaticBox {
        one_way: false,
        decor: false,
        at: [100.0 + (i % 300) as f32 * 2.0, 1.0, (i / 300) as f32 * 2.0],
        half: [0.5, 1.0, 0.5],
    }));
    Arc::new(StaticCell {
        boxes,
        batches: Vec::new(),
        scatter: Vec::new(),
        terrain: Vec::new(),
        tiles: Vec::new(),
    })
}

fn height(game: &Scheduler) -> f32 {
    let hero = game.world().entities()[0];
    game.world().position(hero).expect("the hero").y
}

#[test]
fn a_character_stands_on_a_static_cell_and_falls_once_it_is_unloaded() {
    let mut game = new_game();
    game.world().load_static(Some((0, 0)), floor(1));
    game.step(120);
    assert_eq!(height(&game), 0.9, "on the floor, its feet at 0");
    assert_eq!(game.world().static_cells().len(), 1);

    let standing = game.snapshot();
    assert!(game.world().unload_static(Some((0, 0))));
    assert!(!game.world().unload_static(Some((0, 0))), "none left there");
    game.step(30);
    // The snapshot holds the floor's data: the world keeps it.
    assert_eq!(game.world().held_static_cells(), 1);
    assert!(height(&game) < 0.0, "it fell: {}", height(&game));

    // The revision holds which cells were resident: restoring it puts the
    // floor back under the character.
    game.restore(&standing);
    game.step(30);
    assert_eq!(height(&game), 0.9);
}

#[test]
fn a_decoded_snapshot_names_its_static_cells_by_hash() {
    let mut game = new_game();
    let data = floor(3);
    game.world().load_static(Some((0, 0)), data.clone());
    game.step(60);
    let snapshot = game.snapshot();
    let decoded = GameSnapshot::decode(&snapshot.encode()).expect("decodes");
    assert_eq!(decoded.hash(), snapshot.hash());

    // A fresh game given the same data resumes on the floor.
    let mut other = new_game();
    other.world().load_static(Some((0, 0)), data.clone());
    other.restore(&decoded);
    other.step(30);
    game.step(30);
    assert_eq!(height(&other), height(&game));
    assert_eq!(other.snapshot().hash(), game.snapshot().hash());
    assert_eq!(
        other.world().static_cells(),
        [(Some((0, 0)), data.hash(), Some(data))]
    );
}

#[test]
fn a_static_cell_costs_the_revision_its_hash_not_its_boxes() {
    let sized = |n: usize| {
        let mut game = new_game();
        game.world().load_static(Some((0, 0)), floor(n));
        game.step(10);
        let snapshot = game.snapshot();
        (snapshot.encode().len(), height(&game))
    };
    let (small, at_small) = sized(1);
    let (large, at_large) = sized(50_000);
    assert_eq!(small, large, "the snapshot holds the cell's hash alone");
    assert_eq!(at_small, at_large, "the pillars stand far away");
}

#[test]
fn replacing_a_cell_changes_the_hash_and_the_blocks() {
    let mut game = new_game();
    game.world().load_static(Some((0, 0)), floor(1));
    let low = game.snapshot().hash();
    let raised = Arc::new(StaticCell {
        boxes: vec![StaticBox {
            one_way: false,
            decor: false,
            at: [0.0, 0.5, 0.0],
            half: [10.0, 0.5, 10.0],
        }],
        batches: Vec::new(),
        scatter: Vec::new(),
        terrain: Vec::new(),
        tiles: Vec::new(),
    });
    game.world().load_static(Some((0, 0)), raised);
    assert_ne!(game.snapshot().hash(), low);
    assert_eq!(
        game.world().static_cells().len(),
        1,
        "in place of the first"
    );
    game.step(120);
    assert_eq!(height(&game), 1.9);
}

fn start(source: &str) -> Scheduler {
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
    let module = module.with_tick_rate(60).expect("a tick rate");
    let module = module.with_cell_size(viso_behavior::CellSize::new(16.0));
    let mut vm = Vm::new(Rc::new(module), Budget::default());
    vm.link(&viso_game::natives(), &[]).expect("link");
    Scheduler::new(vm).expect("a game")
}

#[test]
fn a_start_places_static_items_in_the_cells_they_stand_in() {
    let game = start(
        r#"
import viso::game::{Startup, GameStart};
import viso::game::kit::{Prefab, Terrain};
import viso::game::scene::Scene;
import viso::math::Vec3F32;

const ROCKS: Scene = Scene::new()
    .static_mesh(Prefab::rock, Vec3F32::new(1.0f32, 0.5f32, 1.0f32))
    .static_mesh(Prefab::rock, Vec3F32::new(40.0f32, 0.5f32, 1.0f32));

system Setup implements Startup {
    state boxes = 0;
    action startup(cx: GameStart) {
        boxes = cx.kit.terrain(Terrain::flat(20.0));
        cx.spawn_scene(ROCKS);
    }
}
"#,
    );
    let cells: Vec<_> = game
        .world()
        .static_cells()
        .into_iter()
        .map(|(cell, _, data)| (cell, data.expect("the data").boxes.len()))
        .collect();
    // The ground and the near rock in the cell at the origin, the far rock
    // in its own.
    assert_eq!(cells, [(Some((0, 0)), 2), (Some((2, 0)), 1)]);
    assert!(game.world().entities().is_empty());
}

#[test]
fn a_hook_that_faults_takes_back_the_static_items_it_placed() {
    let mut game = start(
        r#"
import viso::game::{FixedUpdate, FixedFrame};
import viso::game::kit::Terrain;

system Builder implements FixedUpdate {
    action fixed_update(frame: FixedFrame) {
        if frame.tick() == 2 {
            frame.kit.terrain(Terrain::flat(20.0));
        }
        if frame.tick() == 3 {
            frame.kit.terrain(Terrain::flat(30.0));
            let none: List<I64> = [];
            let _ = none[3];
        }
    }
}
"#,
    );
    game.step(5);
    assert_eq!(game.take_faults().len(), 1);
    let cells = game.world().static_cells();
    assert_eq!(cells.len(), 1);
    let ground = &cells[0].2.as_ref().expect("the data").boxes;
    assert_eq!(ground.len(), 1, "the second ground went with the fault");
    assert_eq!(ground[0].half, [10.0, 0.5, 10.0]);
}

#[test]
fn a_promoted_static_box_becomes_a_block_entity_and_stops_blocking_as_static() {
    let mut game = start(
        r#"
import viso::game::{Startup, GameStart, FixedUpdate, FixedFrame, Bundle, EntityId};
import viso::game::kit::Terrain;
import viso::game::scene::Scene;
import viso::math::Vec3F32;

const PILLAR: Scene = Scene::new()
    .static_box(Vec3F32::new(0.0f32, 2.0f32, 0.0f32), Vec3F32::new(1.0f32, 4.0f32, 1.0f32));

system Setup implements Startup {
    action startup(cx: GameStart) {
        cx.kit.terrain(Terrain::flat(20.0));
        cx.spawn_scene(PILLAR);
        cx.spawn(Bundle::player().at(Vec3F32::new(0.0f32, 5.0f32, 0.0f32)));
    }
}

system Breaker implements FixedUpdate {
    state promoted: Option<EntityId> = Option::None;
    action fixed_update(frame: FixedFrame) {
        if frame.tick() == 60 {
            promoted = frame.world.promote_static(Vec3F32::new(0.0f32, 2.0f32, 0.0f32));
        }
        if frame.tick() == 61 {
            match promoted {
                Option::Some(id) => frame.world.despawn(id),
                Option::None => {},
            }
        }
    }
}
"#,
    );
    let hero = game.world().entities()[0];
    game.step(60);
    let on_pillar = game.world().position(hero).expect("the hero").y;
    assert!((on_pillar - 4.9).abs() < 1e-4, "on the pillar: {on_pillar}");
    let before = game.snapshot();

    game.step(1);
    // The pillar is an entity now, the box removed from its cell.
    let cells = game.world().static_cells();
    let origin = cells
        .iter()
        .find(|c| c.0 == Some((0, 0)))
        .expect("the cell");
    let removed = game
        .world()
        .store()
        .resource::<viso_game::StaticCells>()
        .map(|c| {
            c.cells()
                .iter()
                .map(|r| r.removed.iter().collect::<Vec<_>>())
                .collect::<Vec<_>>()
        });
    assert_eq!(removed, Some(vec![vec![1]]), "the pillar after the ground");
    assert_eq!(origin.2.as_ref().expect("the data").boxes.len(), 2);
    assert_eq!(game.world().entities().len(), 2);
    let mut drawn = Vec::new();
    game.world().extract_statics(&mut drawn);
    assert_eq!(drawn.len(), 1, "the ground alone");

    // Despawned, it holds the hero up no more.
    game.step(60);
    assert_eq!(game.world().entities().len(), 1);
    let fell = game.world().position(hero).expect("the hero").y;
    assert!((fell - 0.9).abs() < 1e-4, "on the ground: {fell}");

    // The mask is the revision's: restoring before the promotion puts the
    // pillar back, and a decoded snapshot carries it.
    let after = game.snapshot();
    let decoded = GameSnapshot::decode(&after.encode()).expect("decodes");
    assert_eq!(decoded.hash(), after.hash());
    assert_ne!(after.hash(), before.hash());
    game.restore(&before);
    let mut drawn = Vec::new();
    game.world().extract_statics(&mut drawn);
    assert_eq!(drawn.len(), 2);
    game.restore(&decoded);
    let mut drawn = Vec::new();
    game.world().extract_statics(&mut drawn);
    assert_eq!(drawn.len(), 1);
}

#[test]
fn the_world_lets_go_of_static_data_nothing_names_or_holds() {
    let mut game = new_game();
    game.world().load_static(Some((0, 0)), floor(1));
    let kept = floor(2);
    game.world().load_static(Some((1, 0)), kept.clone());
    game.step(2);
    assert_eq!(game.world().held_static_cells(), 2);
    let snapshot = game.snapshot();
    game.world().unload_static(Some((0, 0)));
    game.world().unload_static(Some((1, 0)));
    game.step(2);
    assert_eq!(
        game.world().held_static_cells(),
        2,
        "the snapshot holds both"
    );
    drop(snapshot);
    // The next change of the resident set lets go of the first; the host
    // holds the second.
    game.world().load_static(Some((2, 0)), floor(3));
    game.step(2);
    assert_eq!(game.world().held_static_cells(), 2);
    assert!(
        game.world()
            .static_cells()
            .iter()
            .all(|c| c.0 == Some((2, 0)))
    );
}

#[test]
fn a_restore_takes_its_snapshots_static_hashes_and_hashes_nothing() {
    let mut game = new_game();
    game.world().load_static(Some((0, 0)), floor(5000));
    assert_eq!(game.world().static_hashes(), 1);
    game.step(60);
    let standing = game.snapshot();
    let decoded = GameSnapshot::decode(&standing.encode()).expect("decodes");
    for _ in 0..8 {
        assert!(game.world().unload_static(Some((0, 0))));
        game.step(2);
        game.restore(&standing);
        game.restore(&decoded);
    }
    // Each restore held the floor under the hash its snapshot names.
    assert_eq!(game.world().static_hashes(), 1);
    game.step(30);
    assert_eq!(height(&game), 0.9);
}
