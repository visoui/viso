//! One-way colliders under `arcade`: a character jumps up through a
//! one-way ledge of a static cell and lands on its top, walks off it, and
//! walks through a one-way block body from its side; a tilemap's one-way
//! tiles are such ledges.

use std::rc::Rc;
use std::sync::Arc;

use viso_behavior::{Budget, Value, Vm};
use viso_dsl::frontend::{Origin, compile_file_in};
use viso_game::{Scheduler, StaticBox, StaticCell};

/// The game, shared with the rigid server's tests.
const HOP: &str = include_str!("fixtures/hop.vs");

fn game(physics: Option<Box<dyn viso_game::Physics>>) -> Scheduler {
    let origin = Origin {
        package: "app".to_owned(),
        module: vec!["main".to_owned()],
        language: None,
        ..Default::default()
    };
    let compiled = compile_file_in(HOP, &origin, viso_game::natives());
    let errors: Vec<_> = compiled.errors().collect();
    assert!(errors.is_empty(), "{errors:#?}");
    let module = compiled.behavior.bytecode().expect("bytecode");
    let module = Rc::new(module.with_tick_rate(60).expect("a tick rate"));
    let mut vm = Vm::new(module, Budget::default());
    vm.link(&viso_game::natives(), &[]).expect("link");
    let physics = physics.unwrap_or_else(|| Box::new(viso_game::Arcade::default()));
    let game = Scheduler::with_physics(vm, 7, physics).expect("a game");
    // A floor with its top at 0, and a one-way ledge with its top at 2.
    let cell = Arc::new(StaticCell {
        boxes: vec![
            StaticBox {
                at: [0.0, -0.5, 0.0],
                half: [20.0, 0.5, 2.0],
                one_way: false,
                decor: false,
            },
            StaticBox {
                at: [0.0, 1.75, 0.0],
                half: [2.0, 0.25, 2.0],
                one_way: true,
                decor: false,
            },
        ],
        batches: Vec::new(),
        scatter: Vec::new(),
        terrain: Vec::new(),
        tiles: Vec::new(),
    });
    game.world().load_static(Some((0, 0)), cell);
    game
}

fn state(game: &Scheduler, name: &str) -> Value {
    let module = game.vm().module();
    let component = module.component("Hop").expect("system");
    let slot = module.layout(component).state(name).expect("state");
    game.instance(0).states()[slot].clone()
}

fn hero_at(game: &Scheduler) -> [f32; 3] {
    let hero = game.world().entities()[0];
    game.world().position(hero).expect("the hero").to_array()
}

#[test]
fn a_character_jumps_up_through_a_one_way_ledge_and_stands_on_it() {
    let mut game = game(None);
    game.step(60);
    let Value::Float(top) = state(&game, "top") else {
        panic!("a float")
    };
    assert!(top > 2.9, "up through the ledge: {top}");
    game.step(60);
    assert_eq!(state(&game, "on_ledge"), Value::bool(true));
    let y = hero_at(&game)[1];
    assert!((y - 2.9).abs() < 0.02, "on its top at 2: {y}");
    // Off its end, down to the floor and on through the one-way block.
    game.step(150);
    let [x, y, _] = hero_at(&game);
    assert!((y - 0.9).abs() < 0.02, "on the floor: {y}");
    assert!(x > 6.0, "through the block's side: {x}");
}

#[test]
fn a_cells_one_way_boxes_change_its_hash_and_survive_its_bake() {
    let cell = |one_way| StaticCell {
        boxes: vec![StaticBox {
            at: [0.0, 1.75, 0.0],
            half: [2.0, 0.25, 2.0],
            one_way,
            decor: false,
        }],
        batches: Vec::new(),
        scatter: Vec::new(),
        terrain: Vec::new(),
        tiles: Vec::new(),
    };
    assert_ne!(cell(true).hash(), cell(false).hash());
    let statics = cell(true);
    let baked = viso_game::level::LevelCell {
        cell: Some((0, 0)),
        input: 1,
        bounds: statics.bounds(),
        image: Default::default(),
        statics,
        nav: Vec::new(),
        hlod: Vec::new(),
        keys: Vec::new(),
        hash: 0,
    };
    let back = viso_game::level::LevelCell::decode(&baked.encode()).expect("decodes");
    assert_eq!(back.statics, baked.statics);
}
