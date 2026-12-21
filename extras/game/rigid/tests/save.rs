//! A rigid world saves and loads: held in memory by a snapshot, or encoded
//! and decoded, and restored at a tick in the same game or another, it
//! steps on bit for bit as the run it was saved from; bytes it did not save
//! do not load.

use std::rc::Rc;
use std::sync::Arc;

use viso_behavior::native::NativeValue;
use viso_behavior::{Budget, Value, Vm};
use viso_dsl::frontend::{Origin, compile_file_in};
use viso_game::{EntityId, GameSnapshot, Physics, Scheduler, StaticBox, StaticCell};
use viso_game_rigid::Rigid;

const SCENE: &str = r#"
import viso::game::{Startup, GameStart, Bundle, FixedUpdate, FixedFrame, CollisionListener, CollisionEvent, EntityId};
import viso::game::physics::Shape;
import viso::input::InputAxis;
import viso::math::Vec3F32;

system Setup implements Startup + FixedUpdate + CollisionListener {
    state touched = 0;
    state ids: List<EntityId> = [];

    action startup(cx: GameStart) {
        cx.spawn(Bundle::block(Vec3F32::new(40.0f32, 1.0f32, 40.0f32)).at(Vec3F32::new(0.0f32, -0.5f32, 0.0f32)));
        let unit = Vec3F32::new(1.0f32, 1.0f32, 1.0f32);
        for i in 0..3 {
            ids.push(cx.spawn(Bundle::rigid(Shape::cuboid(unit)).at(Vec3F32::new(-6.0f32, 0.5f32 + i as F32, 0.0f32))));
        }
        ids.push(cx.spawn(Bundle::rigid(Shape::cuboid(unit)).at(Vec3F32::new(6.0f32, 0.5f32, 0.0f32))));
        ids.push(cx.spawn(Bundle::player().at(Vec3F32::new(0.0f32, 2.0f32, -6.0f32))));
        ids.push(cx.spawn(Bundle::sensor(Vec3F32::new(2.0f32, 2.0f32, 2.0f32)).at(Vec3F32::new(3.0f32, 1.0f32, -6.0f32))));
    }

    action fixed_update(frame: FixedFrame) {
        if frame.tick() == 30 {
            frame.physics.impulse(ids[3], Vec3F32::new(0.0f32, 0.0f32, 4.0f32));
        }
        // The hero walks +x for a second once it stands, through the sensor.
        if frame.tick() >= 60 && frame.tick() < 120 {
            frame.physics.walk(ids[4], 5.0f32, 0.0f32);
        }
    }

    action collision(event: CollisionEvent) {
        touched += 1;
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
    let compiled = compile_file_in(SCENE, &origin, viso_game::natives());
    let errors: Vec<_> = compiled.errors().collect();
    assert!(errors.is_empty(), "{errors:#?}");
    let module = compiled.behavior.bytecode().expect("bytecode");
    let module = Rc::new(module.with_tick_rate(60).expect("a tick rate"));
    let mut vm = Vm::new(module, Budget::default());
    vm.link(&viso_game::natives(), &[]).expect("link");
    Scheduler::with_physics(vm, 7, Box::new(Rigid::new())).expect("a game")
}

fn state(game: &Scheduler, name: &str) -> Value {
    let module = game.vm().module();
    let component = module.component("Setup").expect("system");
    let slot = module.layout(component).state(name).expect("state");
    game.instance(0).states()[slot].clone()
}

fn cell() -> Arc<StaticCell> {
    Arc::new(StaticCell {
        boxes: vec![
            StaticBox {
                one_way: false,
                decor: false,
                at: [0.0, 0.25, -6.0],
                half: [2.0, 0.25, 2.0],
            },
            StaticBox {
                one_way: false,
                decor: false,
                at: [6.0, 0.25, 6.0],
                half: [1.0, 0.25, 1.0],
            },
        ],
        batches: Vec::new(),
        scatter: Vec::new(),
        terrain: Vec::new(),
        tiles: Vec::new(),
    })
}

/// The hash of each of the next `ticks` ticks.
fn run(game: &mut Scheduler, ticks: usize) -> Vec<u64> {
    (0..ticks)
        .map(|_| {
            game.step(1);
            game.snapshot().hash()
        })
        .collect()
}

#[test]
fn a_restored_world_steps_on_bit_for_bit() {
    let mut game = game();
    game.world().load_static(Some((0, 0)), cell());
    // Mid-fall, mid-slide, the hero about to walk through the sensor.
    game.step(50);
    let saved = game.snapshot();
    assert!(!saved.degraded(), "the rigid world saves");
    let ahead = run(&mut game, 120);
    let touched = state(&game, "touched");

    let restored = game.restore(&saved);
    assert!(!restored.degraded, "{restored:?}");
    assert_eq!(run(&mut game, 120), ahead);
    assert_eq!(state(&game, "touched"), touched);

    // Into another game of the same build.
    let mut other = self::game();
    other.world().load_static(Some((0, 0)), cell());
    other.step(3);
    assert!(!other.restore(&saved).degraded);
    assert_eq!(run(&mut other, 120), ahead);

    // Encoded, as to disk or the wire, and decoded: the saved bytes load.
    let decoded = GameSnapshot::decode(&saved.encode()).expect("decoded");
    assert_eq!(decoded.physics(), saved.physics());
    let mut third = self::game();
    third.world().load_static(Some((0, 0)), cell());
    assert!(!third.restore(&decoded).degraded);
    assert_eq!(run(&mut third, 120), ahead);
}

#[test]
fn saved_bytes_loaded_over_a_world_that_ran_on_step_as_into_a_fresh_one() {
    let mut game = game();
    game.world().load_static(Some((0, 0)), cell());
    game.step(50);
    let saved = GameSnapshot::decode(&game.snapshot().encode()).expect("decoded");
    let ahead = run(&mut game, 120);

    // A world that ran on, its bodies touching and its events pending, as a
    // client's has when the next state comes: loaded over, again and again,
    // it steps as the run it was saved from.
    let mut client = self::game();
    client.world().load_static(Some((0, 0)), cell());
    client.step(170);
    for _ in 0..3 {
        assert!(!client.restore(&saved).degraded);
        assert_eq!(client.snapshot().physics(), saved.physics());
        assert_eq!(run(&mut client, 120), ahead);
    }
    let touched = state(&game, "touched");
    assert_eq!(state(&client, "touched"), touched);
}

#[test]
fn a_world_saved_twice_saves_the_same_bytes() {
    let mut game = game();
    game.step(40);
    let first = game.snapshot();
    let ahead = run(&mut game, 30);
    game.restore(&first);
    let again = game.snapshot();
    assert_eq!(first.physics(), again.physics());
    assert_eq!(run(&mut game, 30), ahead);
}

#[test]
fn a_save_that_does_not_load_starts_afresh() {
    let mut game = game();
    game.step(30);
    let bytes = game.snapshot().physics().expect("saved").to_vec();
    let mut rigid = Rigid::new();
    assert!(rigid.load(b"not a world").is_err());
    assert!(rigid.load(&bytes[..bytes.len() / 2]).is_err());
    assert_eq!(rigid.bodies(), 0);
    assert!(rigid.load(&bytes).is_ok());
    assert_eq!(rigid.bodies(), 7);
}

fn ids(game: &Scheduler) -> Vec<EntityId> {
    match state(game, "ids") {
        Value::List(items) => items
            .iter()
            .map(|v| EntityId::from_value(v).expect("an entity"))
            .collect(),
        other => panic!("not a list: {other:?}"),
    }
}

#[test]
fn a_state_cuts_into_records_end_to_end_and_reads_back_to_its_bytes() {
    let mut game = game();
    game.world().load_static(Some((0, 0)), cell());
    game.step(50);
    let bytes = game.snapshot().physics().expect("saved").to_vec();
    let rigid = Rigid::new();
    let mut at = 4;
    let mut records = 0;
    rigid.cuts(&bytes, &mut |_, start, len| {
        assert_eq!(start, at, "each record where the last ended");
        at += len;
        records += 1;
    });
    assert_eq!(at as usize, bytes.len());
    assert!(records > 40, "{records} records");
    // Read and written again, record for record the same.
    let mut loaded = Rigid::new();
    loaded.load(&bytes).expect("a state");
    assert_eq!(loaded.save().expect("saved"), bytes);
}

#[test]
fn a_state_cut_to_some_bodies_is_the_same_held_or_read_from_bytes() {
    let mut game = game();
    game.world().load_static(Some((0, 0)), cell());
    game.step(50);
    let bytes = game.snapshot().physics().expect("saved").to_vec();
    let ids = ids(&game);
    let mut rigid = Rigid::new();
    rigid.load(&bytes).expect("a state");
    let held = rigid.hold().expect("held");
    let cuts: [&dyn Fn(EntityId) -> bool; 3] = [
        &|id| id != ids[0] && id != ids[4],
        &|id| id == ids[3],
        &|_| true,
    ];
    for keep in cuts {
        // Each cut from the same held state, after the others.
        let from_held = rigid.only_held(&*held, keep).expect("cut");
        let from_bytes = Rigid::new().only(&bytes, keep).expect("cut");
        assert_eq!(from_held, from_bytes);
        let mut part = Rigid::new();
        part.load(&from_held).expect("a state");
        assert!(part.bodies() < 7 || keep(ids[0]));
    }
    assert_eq!(rigid.only_held(&*held, &|_| true).expect("cut"), bytes);
}

#[test]
fn states_loaded_one_over_another_read_only_what_changed_and_step_as_read_whole() {
    let mut game = game();
    game.world().load_static(Some((0, 0)), cell());
    // A state every few ticks, through the fall, the slide, the walk
    // through the sensor and the rest after.
    let mut states = Vec::new();
    for _ in 0..40 {
        game.step(4);
        states.push(GameSnapshot::decode(&game.snapshot().encode()).expect("decoded"));
    }
    let bytes = |s: &GameSnapshot| s.physics().expect("saved").to_vec();
    // In order, then back and forth out of it: each loaded over the last,
    // and saved again to its own bytes, as one read whole is.
    let order: Vec<usize> = (0..40).chain([5, 39, 0, 20, 21, 20]).collect();
    let mut over = Rigid::new();
    for &k in &order {
        let state = bytes(&states[k]);
        over.load(&state).expect("a state");
        assert_eq!(
            over.save().expect("saved"),
            state,
            "state {k} loaded over the last"
        );
        let mut whole = Rigid::new();
        whole.load(&state).expect("a state");
        assert_eq!(whole.save().expect("saved"), state, "state {k}");
    }
    // A client restoring each state over a world that ran on from the last
    // steps on as the server did from it.
    let mut client = self::game();
    client.world().load_static(Some((0, 0)), cell());
    let mut reference = self::game();
    reference.world().load_static(Some((0, 0)), cell());
    for &k in &[3usize, 4, 5, 12, 30, 31] {
        client.step(5);
        assert!(!client.restore(&states[k]).degraded);
        assert!(!reference.restore(&states[k]).degraded);
        assert_eq!(
            run(&mut client, 30),
            run(&mut reference, 30),
            "from state {k}"
        );
    }
}
