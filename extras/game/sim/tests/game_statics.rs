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
        at: [0.0, -0.5, 0.0],
        half: [10.0, 0.5, 10.0],
    }];
    boxes.extend((1..n).map(|i| StaticBox {
        at: [100.0 + (i % 300) as f32 * 2.0, 1.0, (i / 300) as f32 * 2.0],
        half: [0.5, 1.0, 0.5],
    }));
    Arc::new(StaticCell {
        boxes,
        batches: Vec::new(),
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
            at: [0.0, 0.5, 0.0],
            half: [10.0, 0.5, 10.0],
        }],
        batches: Vec::new(),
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
