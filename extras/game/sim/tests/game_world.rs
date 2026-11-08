//! The game world: hooks write it through commands merged in system order,
//! entities keep stable generational ids and allocation order, tags come
//! from the package's `@derive(GameTag)` enum, the physics step moves
//! characters and reports contacts, and snapshots carry the world and the
//! seeded random state.

use std::rc::Rc;

use viso_behavior::input::Key;
use viso_behavior::native::{NativeValue, Vec3};
use viso_behavior::{Budget, Module, Value, Vm};
use viso_dsl::frontend::{Origin, compile_file_in};
use viso_game::{
    BodyKind, EntityId, Extracted, GameError, GameSnapshot, Rebuild, Scheduler, SystemFault,
};

fn origin() -> Origin {
    Origin {
        package: "app".to_owned(),
        module: vec!["main".to_owned()],
        language: None,
        ..Default::default()
    }
}

fn compiled(source: &str) -> viso_dsl::frontend::Compiled {
    compile_file_in(source, &origin(), viso_game::natives())
}

fn codes(source: &str) -> Vec<String> {
    compiled(source)
        .errors()
        .map(|d| d.code.to_string())
        .collect()
}

fn module(source: &str) -> Rc<Module> {
    let compiled = compiled(source);
    let errors: Vec<_> = compiled.errors().collect();
    assert!(errors.is_empty(), "{errors:#?}");
    let module = compiled.behavior.bytecode().expect("verified bytecode");
    Rc::new(module.with_tick_rate(60).expect("a tick rate"))
}

fn seeded(module: Rc<Module>, seed: u64) -> Result<Scheduler, SystemFault> {
    let mut vm = Vm::new(module, Budget::default());
    vm.link(&viso_game::natives(), &[]).expect("link");
    Scheduler::with_seed(vm, seed)
}

fn start(source: &str) -> Scheduler {
    seeded(module(source), 7).expect("a started game")
}

/// State `name` of system `system`.
fn state(game: &Scheduler, system: &str, name: &str) -> Value {
    let module = game.vm().module();
    let component = module.component(system).expect("system");
    let index = module
        .systems()
        .iter()
        .position(|s| s.component == component)
        .expect("a system");
    let slot = module.layout(component).state(name).expect("state");
    game.instance(index).states()[slot].clone()
}

fn entity(value: &Value) -> EntityId {
    EntityId::from_value(value).expect("an entity id")
}

fn at(game: &Scheduler, id: EntityId) -> [f32; 3] {
    game.world().position(id).expect("alive").to_array()
}

/// The fixed step as the world steps it.
fn dt() -> f32 {
    (1.0f64 / 60.0) as f32
}

const IMPORTS: &str = "
import viso::game::{Startup, GameStart, FixedUpdate, FixedFrame, FrameUpdate, RenderFrame, CollisionListener, CollisionEvent, EntityId, Bundle, GameTag};
import viso::input::InputAction;
import viso::math::Vec3F32;
";

fn play(body: &str) -> Scheduler {
    start(&format!("{IMPORTS}{body}"))
}

#[test]
fn what_the_start_spawns_exists_at_the_first_tick() {
    let mut game = start(
        r#"
import viso::game::quick::{QuickGame, QuickStart, QuickFrame};
import viso::game::{EntityId, Bundle};
import viso::math::Vec3F32;

export system Tiny implements QuickGame {
    state player: Option<EntityId> = Option::None;
    state seen = false;
    state floor = false;

    action start(cx: QuickStart) {
        player = Option::Some(cx.spawn(Bundle::player().at(Vec3F32::new(0.0f32, 3.0f32, 0.0f32))));
        cx.world.spawn(Bundle::block(Vec3F32::new(40.0f32, 1.0f32, 40.0f32)));
    }

    action fixed(frame: QuickFrame) {
        match player {
            Option::Some(id) => {
                if frame.tick() == 0 {
                    seen = frame.world.is_alive(id);
                }
                floor = frame.world.on_floor(id);
            },
            Option::None => {},
        }
    }
}
"#,
    );
    let player = entity(&state(&game, "Tiny", "player"));
    assert_eq!(game.world().entities().len(), 2);
    game.step(1);
    assert_eq!(state(&game, "Tiny", "seen"), Value::bool(true));
    assert!(at(&game, player)[1] < 3.0, "gravity pulls the player down");
    game.step(120);
    assert_eq!(
        at(&game, player),
        [0.0, 0.5 + 0.9, 0.0],
        "it rests on the block"
    );
    game.step(1);
    assert_eq!(state(&game, "Tiny", "floor"), Value::bool(true));
}

const COMMANDS: &str = r#"
system Setup implements Startup {
    state player: Option<EntityId> = Option::None;
    action startup(cx: GameStart) {
        player = Option::Some(cx.spawn(Bundle::player().tag(GameTag::player)));
        cx.spawn(Bundle::block(Vec3F32::new(40.0f32, 1.0f32, 40.0f32)).at(Vec3F32::new(0.0f32, -1.4f32, 0.0f32)));
    }
}

@after(Setup)
system Late implements FixedUpdate {
    state mode = 0;
    action fixed_update(frame: FixedFrame) {
        for id in frame.world.tagged(GameTag::player) {
            if mode == 0 { frame.physics.walk(id, 2.0, 0.5f32); }
            if mode == 1 { frame.physics.teleport(id, Vec3F32::new(7.0f32, 0.0f32, 0.0f32)); }
            if mode == 2 { frame.physics.walk(id, 1.0, 0.0); }
        }
    }
}

@after(Setup)
@before(Late)
system Early implements FixedUpdate {
    state mode = 0;
    action fixed_update(frame: FixedFrame) {
        for id in frame.world.tagged(GameTag::player) {
            if mode == 0 { frame.physics.walk(id, 1.0, 0.0); }
            if mode == 1 {
                frame.physics.teleport(id, Vec3F32::new(9.0f32, 0.0f32, 0.0f32));
                frame.physics.teleport(id, Vec3F32::new(5.0f32, 0.0f32, 0.0f32));
            }
            if mode == 2 { frame.world.despawn(id); }
        }
    }
}
"#;

#[test]
fn walks_add_up_in_system_order() {
    let mut game = play(COMMANDS);
    let player = entity(&state(&game, "Setup", "player"));
    game.step(1);
    let x = 3.0f32 * dt();
    let z = 0.5f32 * dt();
    let [px, _, pz] = at(&game, player);
    assert_eq!((px, pz), (x, z));
    assert_eq!(game.world().skipped_commands(), 0);
}

#[test]
fn the_last_teleport_wins_and_puts_the_body_at_rest() {
    let source = COMMANDS.replace("state mode = 0;", "state mode = 1;");
    let mut game = play(&source);
    let player = entity(&state(&game, "Setup", "player"));
    game.step(1);
    // Late runs after Early, so its teleport commits last; the player then
    // falls from rest onto the block.
    let rest = -1.4f32 + (0.9 + 0.5);
    assert_eq!(at(&game, player), [7.0, rest, 0.0]);
    let mut drawn = Vec::new();
    game.world().extract(0.5, &mut drawn);
    let start = drawn.iter().find(|e| e.id == player).expect("drawn");
    assert_eq!(
        start.position,
        Vec3::new(7.0, 0.0, 0.0).lerp(Vec3::new(7.0, rest, 0.0), 0.5),
        "the frame interpolates from the teleport, not across it"
    );
}

#[test]
fn a_removal_ends_the_entity_at_the_commit_after_the_later_walk() {
    let source = COMMANDS.replace("state mode = 0;", "state mode = 2;");
    let mut game = play(&source);
    let player = entity(&state(&game, "Setup", "player"));
    game.step(1);
    assert!(!game.world().is_alive(player));
    assert_eq!(game.world().entities().len(), 1, "the block remains");
    // Late's walk wrote the still living player in place; the removal ended
    // it at the commit, with every component.
    assert_eq!(game.world().skipped_commands(), 0);
}

#[test]
fn a_spawned_entity_exists_from_the_commit_and_slots_reuse_with_the_next_generation() {
    let mut game = play(
        r#"
system Spawner implements FixedUpdate {
    state ids: List<EntityId> = [];
    state seen_at_once = true;
    state first: Option<EntityId> = Option::None;

    action fixed_update(frame: FixedFrame) {
        let w = frame.world;
        if frame.tick() == 0 {
            let a = w.spawn(Bundle::sensor(Vec3F32::new(1.0f32, 1.0f32, 1.0f32)).tag(GameTag::coin));
            let b = w.spawn(Bundle::sensor(Vec3F32::new(1.0f32, 1.0f32, 1.0f32)));
            let c = w.spawn(Bundle::sensor(Vec3F32::new(1.0f32, 1.0f32, 1.0f32)).tag(GameTag::coin));
            seen_at_once = w.is_alive(a);
            first = Option::Some(b);
            ids = [a, b, c];
        }
        if frame.tick() == 1 {
            w.despawn(ids[1]);
        }
        if frame.tick() == 2 {
            let d = w.spawn(Bundle::sensor(Vec3F32::new(1.0f32, 1.0f32, 1.0f32)).tag(GameTag::coin));
            ids = [ids[0], ids[2], d];
        }
    }
}
"#,
    );
    game.step(1);
    assert_eq!(state(&game, "Spawner", "seen_at_once"), Value::bool(false));
    let b = entity(&state(&game, "Spawner", "first"));
    assert!(game.world().is_alive(b));
    game.step(2);
    let Value::List(ids) = state(&game, "Spawner", "ids") else {
        panic!("a list");
    };
    let ids: Vec<EntityId> = ids.iter().map(entity).collect();
    assert_eq!(game.world().entities(), ids, "allocation order");
    let d = ids[2];
    assert_eq!((d.index(), d.generation()), (b.index(), b.generation() + 1));
    assert!(
        !game.world().is_alive(b),
        "a stale id never names the new entity"
    );
}

#[test]
fn queries_list_tagged_entities_in_allocation_order() {
    let mut game = play(
        r#"
system Census implements Startup + FixedUpdate {
    state coins: List<EntityId> = [];
    state all: List<EntityId> = [];
    state tagged = false;

    action startup(cx: GameStart) {
        let size = Vec3F32::new(1.0f32, 1.0f32, 1.0f32);
        cx.spawn(Bundle::sensor(size).tag(GameTag::coin));
        cx.spawn(Bundle::sensor(size).tag(GameTag::hazard));
        cx.spawn(Bundle::sensor(size).tag(GameTag::hazard).tag(GameTag::coin));
    }

    action fixed_update(frame: FixedFrame) {
        coins = frame.world.tagged(GameTag::coin);
        all = frame.world.entities();
        tagged = frame.world.has_tag(all[2], GameTag::hazard) && !frame.world.has_tag(all[0], GameTag::hazard);
    }
}
"#,
    );
    game.step(1);
    let list = |name| match state(&game, "Census", name) {
        Value::List(ids) => ids.iter().map(entity).collect::<Vec<_>>(),
        other => panic!("{other:?}"),
    };
    let all = list("all");
    assert_eq!(list("coins"), vec![all[0], all[2]]);
    assert_eq!(state(&game, "Census", "tagged"), Value::bool(true));
}

#[test]
fn a_package_derives_its_own_tags() {
    let source = r#"
import viso::game::{Startup, GameStart, FixedUpdate, FixedFrame, EntityId, Bundle};
import viso::math::Vec3F32;

@derive(Eq, GameTag)
export enum Kind { Coin; Spike; }

system Level implements Startup + FixedUpdate {
    state spikes = 0;

    action startup(cx: GameStart) {
        cx.spawn(Bundle::sensor(Vec3F32::new(1.0f32, 1.0f32, 1.0f32)).tag(Kind::Spike));
    }

    action fixed_update(frame: FixedFrame) {
        for id in frame.world.tagged(Kind::Spike) { spikes += 1; }
    }
}
"#;
    let mut game = start(source);
    game.step(1);
    assert_eq!(state(&game, "Level", "spikes"), Value::Int(1));

    let standard = source
        .replace("Bundle};", "Bundle, GameTag};")
        .replace("tagged(Kind::Spike)", "tagged(GameTag::hazard)");
    assert!(
        codes(&standard).contains(&"E2103".to_owned()),
        "{:?}",
        codes(&standard)
    );

    let second = source.replace(
        "export enum Kind { Coin; Spike; }",
        "export enum Kind { Coin; Spike; }\n@derive(GameTag)\nexport enum More { Wall; }",
    );
    assert_eq!(codes(&second), ["E2202"]);

    let variants: Vec<String> = (0..65).map(|i| format!("V{i};")).collect();
    let wide = source.replace(
        "Coin; Spike;",
        &format!("Coin; Spike; {}", variants.join(" ")),
    );
    assert!(
        codes(&wide).contains(&"E2201".to_owned()),
        "{:?}",
        codes(&wide)
    );

    let payload = source.replace("Coin; Spike;", "Coin(I64); Spike;");
    assert!(
        codes(&payload).contains(&"E2201".to_owned()),
        "{:?}",
        codes(&payload)
    );
}

const COINS: &str = r#"
system Collector implements Startup + FixedUpdate + CollisionListener {
    state player: Option<EntityId> = Option::None;
    state score = 0;
    state events = 0;

    action startup(cx: GameStart) {
        player = Option::Some(cx.spawn(Bundle::player()));
        cx.spawn(Bundle::block(Vec3F32::new(40.0f32, 1.0f32, 40.0f32)).at(Vec3F32::new(0.0f32, -1.4f32, 0.0f32)));
        cx.spawn(Bundle::sensor(Vec3F32::new(1.0f32, 1.0f32, 1.0f32)).at(Vec3F32::new(2.0f32, 0.0f32, 0.0f32)).tag(GameTag::coin));
        cx.spawn(Bundle::sensor(Vec3F32::new(1.0f32, 1.0f32, 1.0f32)).at(Vec3F32::new(4.0f32, 0.0f32, 0.0f32)).tag(GameTag::hazard));
    }

    action fixed_update(frame: FixedFrame) {
        match player {
            Option::Some(id) => { frame.physics.walk(id, 6.0, 0.0); },
            Option::None => {},
        }
    }

    action collision(event: CollisionEvent) {
        events += 1;
        match player {
            Option::Some(id) => {
                match event.other_of(id) {
                    Option::Some(other) => {
                        if event.world.has_tag(other, GameTag::coin) {
                            event.world.despawn(other);
                            score += 1;
                        }
                    },
                    Option::None => {},
                }
            },
            Option::None => {},
        }
    }
}
"#;

#[test]
fn contacts_that_begin_reach_the_listeners_once() {
    let mut game = play(COINS);
    game.step(60);
    assert_eq!(state(&game, "Collector", "score"), Value::Int(1));
    // The coin, then the hazard the player walks through: one event each.
    assert_eq!(state(&game, "Collector", "events"), Value::Int(2));
    assert_eq!(game.world().entities().len(), 3, "the coin was removed");
}

#[test]
fn a_faulting_hook_discards_its_world_commands_and_draws() {
    let faulting = r#"
system Gambler implements FixedUpdate {
    state drawn = 0.0;
    state n = 0;
    action fixed_update(frame: FixedFrame) {
        let r = frame.world.random();
        if frame.tick() == 0 {
            frame.world.spawn(Bundle::player());
            frame.world.random();
            let xs = [1];
            n = xs[5];
        }
        if frame.tick() == 1 { drawn = r; }
    }
}
"#;
    let mut game = play(faulting);
    game.step(1);
    assert_eq!(game.take_faults().len(), 1);
    assert!(
        game.world().entities().is_empty(),
        "the spawn was discarded"
    );
    game.step(1);
    // The faulting tick's draws were rolled back: tick 1 drew the first
    // number of the sequence.
    let mut reference = play(
        &faulting
            .replace("frame.tick() == 0", "false")
            .replace("frame.tick() == 1", "frame.tick() == 0"),
    );
    reference.step(1);
    assert_eq!(
        state(&game, "Gambler", "drawn"),
        state(&reference, "Gambler", "drawn")
    );
    assert_ne!(state(&game, "Gambler", "drawn"), Value::Float(0.0));
}

#[test]
fn the_seed_fixes_the_random_sequence() {
    let source = format!(
        "{IMPORTS}{}",
        r#"
system Dice implements FixedUpdate {
    state roll = 0;
    state unit = true;
    action fixed_update(frame: FixedFrame) {
        roll = frame.world.random_range(-3, 4);
        let r = frame.world.random();
        unit = unit && r >= 0.0 && r < 1.0;
    }
}
"#
    );
    let rolls = |seed| {
        let mut game = seeded(module(&source), seed).expect("game");
        let rolls: Vec<i64> = (0..64)
            .map(|_| {
                game.step(1);
                state(&game, "Dice", "roll").as_int().expect("an int")
            })
            .collect();
        assert_eq!(state(&game, "Dice", "unit"), Value::bool(true));
        rolls
    };
    let a = rolls(1);
    assert_eq!(a, rolls(1));
    assert_ne!(a, rolls(2));
    assert!(a.iter().all(|r| (-3..4).contains(r)), "{a:?}");
    assert!(
        (-3..4).all(|v| a.contains(&v)),
        "every value comes up: {a:?}"
    );
}

#[test]
fn a_snapshot_carries_the_world_and_the_random_state() {
    let source = COINS.replace(
        "events += 1;",
        "events += 1; score = score + event.world.random_range(0, 100) * 1000;",
    );
    let mut game = play(&source);
    game.step(10);
    let snapshot = game.snapshot();
    assert_eq!(snapshot.entities(), 4);
    let blob = snapshot.encode();
    assert_eq!(GameSnapshot::decode(&blob).expect("decodes"), snapshot);
    game.step(40);
    let after = game.snapshot();
    let mut drawn = Vec::new();
    game.world().extract(0.25, &mut drawn);

    game.restore(&snapshot);
    assert_eq!(game.world().entities().len(), 4);
    game.step(40);
    assert_eq!(game.snapshot().hash(), after.hash());
    let mut again: Vec<Extracted> = Vec::new();
    game.world().extract(0.25, &mut again);
    assert_eq!(again, drawn);

    let mut fresh = start(&format!("{IMPORTS}{source}"));
    fresh.restore(&GameSnapshot::decode(&blob).expect("decodes"));
    fresh.step(40);
    assert_eq!(
        fresh.snapshot().hash(),
        after.hash(),
        "a saved game resumes tick for tick"
    );
    assert_ne!(snapshot.hash(), after.hash());
    assert_ne!(snapshot.rng_state(), after.rng_state());

    let mut truncated = blob.clone();
    truncated.truncate(blob.len() / 2);
    assert!(GameSnapshot::decode(&truncated).is_err());
}

#[test]
fn the_frame_reads_the_world_interpolated_and_cannot_write_it() {
    let source = r#"
system Setup implements Startup {
    state player: Option<EntityId> = Option::None;
    action startup(cx: GameStart) {
        player = Option::Some(cx.spawn(Bundle::player()));
    }
}

export system Camera implements FrameUpdate {
    @local state y = 0.0f32;
    @local state cheat = false;
    action frame_update(frame: RenderFrame) {
        for id in frame.world.entities() {
            y = frame.position(id).y;
            if cheat { frame.physics.jump(id, 5.0); }
        }
    }
}
"#;
    let mut game = play(source);
    let player = entity(&state(&game, "Setup", "player"));
    game.frame(dt() as f64 * 2.5);
    let alpha = game.clock().alpha();
    let mut drawn = Vec::new();
    game.world().extract(alpha, &mut drawn);
    assert_eq!(drawn[0].kind, BodyKind::Character);
    assert_eq!(
        state(&game, "Camera", "y"),
        Value::Float(f64::from(drawn[0].position.y))
    );
    assert!(
        drawn[0].position.y > at(&game, player)[1],
        "drawn between the ticks"
    );

    let mut game = start(&format!("{IMPORTS}{source}").replace("cheat = false", "cheat = true"));
    game.frame(dt() as f64);
    let faults = game.take_faults();
    assert_eq!(faults.first().map(|f| f.code), Some("E7106"), "{faults:?}");
}

/// The specification's example games, as it writes them.
#[test]
fn the_specification_games_run() {
    let tiny = r#"
import viso::game::quick::{QuickGame, QuickStart, QuickFrame};
import viso::game::{EntityId, Bundle};
import viso::input::{InputAction, InputAxis};

export system TinyGame implements QuickGame {
    state player: Option<EntityId> = Option::None;
    state score: I64 = 0;

    action start(cx: QuickStart) {
        player = Option::Some(cx.spawn(Bundle::player()));
    }

    action fixed(frame: QuickFrame) {
        match player {
            Option::Some(id) => {
                let move = frame.input.axis(InputAxis::move_x);
                frame.physics.walk(id, move * 6.0f32, 0.0f32);

                if frame.input.pressed(InputAction::jump)
                    && frame.world.on_floor(id) {
                    frame.physics.jump(id, 10.0f32);
                }
            },
            Option::None => {},
        }
    }
}
"#;
    let mut game = start(tiny);
    game.key(Key::D, true);
    game.step(2);
    let player = entity(&state(&game, "TinyGame", "player"));
    assert!(at(&game, player)[0] > 0.0);

    let full = r#"
import viso::game::{Startup, GameStart, FixedUpdate, FixedFrame, CollisionListener, CollisionEvent, EntityId, Bundle, GameTag};
import viso::input::InputAction;
import viso::math::Vec3F32;

export system PlayerController implements Startup + FixedUpdate + CollisionListener {
    state player: Option<EntityId> = Option::None;
    state move_speed: F32 = 6.0f32;
    state jump_speed: F32 = 10.0f32;
    state score: I64 = 0;
    state respawn_point: Vec3F32 = Vec3F32::new(0.0f32, 4.0f32, 0.0f32);

    action startup(cx: GameStart) {
        player = Option::Some(cx.spawn(Bundle::player().at(respawn_point).tag(GameTag::player)));
        cx.spawn(Bundle::block(Vec3F32::new(20.0f32, 1.0f32, 20.0f32)));
        cx.spawn(
            Bundle::sensor(Vec3F32::new(1.0f32, 1.0f32, 1.0f32))
                .at(Vec3F32::new(3.0f32, 1.4f32, 0.0f32))
                .tag(GameTag::coin),
        );
    }

    action fixed_update(frame: FixedFrame) {
        match player {
            Option::Some(id) => {
                let world = frame.world;
                let movement = frame.input.move_axes();
                frame.physics.walk(id, movement.x * move_speed, movement.y * move_speed);

                if frame.input.pressed(InputAction::jump) && world.on_floor(id) {
                    frame.physics.jump(id, jump_speed);
                }

                if world.position(id).y < -20.0f32 {
                    frame.physics.teleport(id, respawn_point);
                }
            },
            Option::None => {},
        }
    }

    action collision(event: CollisionEvent) {
        match player {
            Option::Some(id) => {
                match event.other_of(id) {
                    Option::Some(other) => {
                        if event.world.has_tag(other, GameTag::coin) {
                            event.world.despawn(other);
                            score += 1;
                        }
                    },
                    Option::None => {},
                }
            },
            Option::None => {},
        }
    }
}
"#;
    let mut game = start(full);
    game.key(Key::D, true);
    game.step(120);
    assert_eq!(state(&game, "PlayerController", "score"), Value::Int(1));
    let player = entity(&state(&game, "PlayerController", "player"));
    let respawned = (0..360).any(|_| {
        let before = at(&game, player);
        game.step(1);
        let after = at(&game, player);
        // The teleport commits before the tick's step moves the body on.
        before[1] < -19.0 && after[0] < 1.0 && after[1] > 3.9
    });
    assert!(respawned, "walked off the block, fell and respawned");
}

const LIFE: &str = r#"
import viso::game::quick::{QuickGame, QuickStart, QuickFrame};
import viso::game::Bundle;

export system Life implements QuickGame {
    state ticks = 0;
    state roll = 0;

    action start(cx: QuickStart) {
        cx.spawn(Bundle::player());
        roll = cx.world.random_range(0, 1000000);
    }

    action fixed(frame: QuickFrame) {
        ticks += 1;
    }
}
"#;

fn linked(module: Rc<Module>) -> Vm {
    let mut vm = Vm::new(module, Budget::default());
    vm.link(&viso_game::natives(), &[]).expect("link");
    vm
}

#[test]
fn a_logic_reload_keeps_the_running_game_and_skips_the_start() {
    let mut game = start(LIFE);
    let roll = state(&game, "Life", "roll");
    game.step(5);
    let rng = game.snapshot().rng_state();

    let faster = module(&LIFE.replace("ticks += 1;", "ticks += 10;"));
    let restored = game.reload(linked(faster)).expect("reloads");
    assert_eq!(
        (restored.states, restored.mismatched, restored.missing),
        (2, 0, 0)
    );
    assert_eq!(game.clock().tick(), 5);
    assert_eq!(
        game.world().entities().len(),
        1,
        "the start did not run again"
    );
    assert_eq!(game.snapshot().rng_state(), rng);
    assert_eq!(state(&game, "Life", "roll"), roll);
    game.step(1);
    assert_eq!(
        state(&game, "Life", "ticks"),
        Value::Int(15),
        "the new logic runs"
    );

    let retyped = module(
        &LIFE
            .replace("state roll = 0;", "state roll = 0.5;")
            .replace(
                "roll = cx.world.random_range(0, 1000000);",
                "roll = cx.world.random();",
            ),
    );
    let restored = game.reload(linked(retyped)).expect("reloads");
    assert_eq!((restored.states, restored.mismatched), (1, 1));
    assert_eq!(state(&game, "Life", "roll"), Value::Float(0.5));

    let slower = Rc::new((*module(LIFE)).clone().with_tick_rate(30).expect("a rate"));
    game.reload(linked(slower)).expect("reloads");
    assert_eq!(game.clock().fixed_dt(), 1.0 / 30.0);
    assert_eq!(game.clock().tick(), 6);
}

#[test]
fn a_world_rebuild_reruns_the_start_from_tick_zero() {
    let mut game = start(LIFE);
    let roll = state(&game, "Life", "roll");
    game.step(5);
    game.rebuild_world(Rebuild::Fresh).expect("rebuilds");
    assert_eq!(game.clock().tick(), 0);
    assert_eq!(state(&game, "Life", "ticks"), Value::Int(0));
    assert_eq!(
        game.world().entities().len(),
        1,
        "an empty world, started once"
    );
    assert_eq!(
        state(&game, "Life", "roll"),
        roll,
        "reseeded, so the start draws the same"
    );

    // A build whose start faults reloads, since a reload does not start, but
    // cannot rebuild: the last good game stays.
    let broken = module(&LIFE.replace(
        "cx.spawn(Bundle::player());",
        "cx.spawn(Bundle::player()); let xs = [1]; roll = xs[3];",
    ));
    game.reload(linked(broken)).expect("reloads");
    game.step(3);
    let before = game.snapshot();
    let fault = game
        .rebuild_world(Rebuild::Fresh)
        .expect_err("the start faults");
    assert_eq!(fault.tick, 0);
    assert_eq!(game.snapshot(), before);
    game.step(1);
    assert_eq!(state(&game, "Life", "ticks"), Value::Int(4));
}

const HUD: &str = r#"
import viso::game::{FixedUpdate, FixedFrame, FrameUpdate, RenderFrame};

export system Hud implements FixedUpdate + FrameUpdate {
    state ticks = 0;
    @local state frames = 0;
    @local state label = "";

    action fixed_update(frame: FixedFrame) {
        ticks += 1;
    }

    action frame_update(frame: RenderFrame) {
        frames += 1;
        label = "ticks";
    }
}
"#;

#[test]
fn a_reload_carries_local_states_it_kept() {
    let mut game = start(HUD);
    for _ in 0..3 {
        game.frame(1.0 / 60.0);
    }
    assert_eq!(state(&game, "Hud", "frames"), Value::Int(3));
    let presented = HUD.replace("label = \"ticks\";", "label = \"steps\";");
    let restored = game.reload(linked(module(&presented))).expect("reloads");
    assert_eq!((restored.states, restored.locals), (1, 2));
    assert_eq!(state(&game, "Hud", "frames"), Value::Int(3));
    game.frame(1.0 / 60.0);
    assert_eq!(state(&game, "Hud", "frames"), Value::Int(4));
    assert_eq!(state(&game, "Hud", "label"), Value::str("steps"));

    let retyped = presented
        .replace("@local state frames = 0;", "@local state frames = 0.0;")
        .replace("frames += 1;", "frames += 1.0;");
    let restored = game.reload(linked(module(&retyped))).expect("reloads");
    assert_eq!(restored.locals, 1, "the retyped local starts over");
    assert_eq!(state(&game, "Hud", "frames"), Value::Float(0.0));
}

const ARENA: &str = r#"
system Setup implements Startup {
    state player: Option<EntityId> = Option::None;
    action startup(cx: GameStart) {
        cx.spawn(Bundle::block(Vec3F32::new(40.0f32, 1.0f32, 40.0f32)).at(Vec3F32::new(0.0f32, -1.4f32, 0.0f32)));
        player = Option::Some(cx.spawn(Bundle::player().tag(GameTag::player).at(Vec3F32::new(0.0f32, 2.0f32, 0.0f32))));
    }
}

@after(Setup)
system Walk implements FixedUpdate {
    state ticks = 0;
    action fixed_update(frame: FixedFrame) {
        ticks += 1;
        for id in frame.world.tagged(GameTag::player) {
            frame.physics.walk(id, 1.0, 0.0);
        }
    }
}
"#;

#[test]
fn a_rebuild_swaps_the_build_and_keeps_characters_by_stable_key() {
    let mut game = play(ARENA);
    game.step(30);
    let old = entity(&state(&game, "Setup", "player"));
    let walked = at(&game, old);
    assert!(walked[0] > 0.4, "{walked:?}");

    // The new start spawns a coin first and the player elsewhere: the player
    // keeps its key, the first character tagged `player`.
    let respawned = format!(
        "{IMPORTS}{}",
        ARENA.replace(
            "        player = Option::Some(",
            "        cx.spawn(Bundle::sensor(Vec3F32::new(0.5f32, 0.5f32, 0.5f32)).tag(GameTag::coin));\n        player = Option::Some(",
        )
        .replace("0.0f32, 2.0f32, 0.0f32", "9.0f32, 2.0f32, 0.0f32")
    );
    let carried = game
        .rebuild(linked(module(&respawned)), Rebuild::KeepPlaces)
        .expect("rebuilds");
    assert_eq!(carried, 1);
    assert_eq!(game.clock().tick(), 0);
    assert_eq!(
        state(&game, "Walk", "ticks"),
        Value::Int(0),
        "no smoke tick shows"
    );
    assert_eq!(game.world().entities().len(), 3);
    let player = entity(&state(&game, "Setup", "player"));
    assert_eq!(at(&game, player), walked);

    game.rebuild(linked(module(&respawned)), Rebuild::Fresh)
        .expect("rebuilds");
    let player = entity(&state(&game, "Setup", "player"));
    assert_eq!(at(&game, player), [9.0, 2.0, 0.0]);
}

#[test]
fn a_rebuild_whose_smoke_tick_faults_keeps_the_last_good_game() {
    let mut game = play(ARENA);
    game.step(4);
    let before = game.snapshot();
    let broken = format!(
        "{IMPORTS}{}",
        ARENA.replace(
            "ticks += 1;",
            "ticks += 1; let xs = [1]; ticks = xs[ticks];"
        )
    );
    let Err(GameError::Fault(fault)) = game.rebuild(linked(module(&broken)), Rebuild::KeepPlaces)
    else {
        panic!("the smoke tick faults")
    };
    assert_eq!((fault.tick, fault.code), (0, "E7104"));
    assert_eq!(game.snapshot(), before);
    assert!(game.faults().is_empty());
    game.step(1);
    assert_eq!(
        state(&game, "Walk", "ticks"),
        Value::Int(5),
        "the old build runs"
    );

    let fault = game
        .rebuild_world(Rebuild::Fresh)
        .map(|_| ())
        .map_err(GameError::from)
        .and_then(|()| {
            game.reload(linked(module(&broken))).map(|_| ())?;
            Ok(game.rebuild_world(Rebuild::Fresh).map(|_| ())?)
        })
        .expect_err("the reloaded build's smoke tick faults");
    assert_eq!(fault.code(), "E7104");
}

#[test]
fn a_reload_maps_held_input_through_the_new_map_without_an_edge() {
    let source = r#"
import viso::game::{FixedUpdate, FixedFrame};
import viso::input::InputAction;

export system Pad implements FixedUpdate {
    state held = false;
    state presses = 0;

    action fixed_update(frame: FixedFrame) {
        held = frame.input.held(InputAction::jump);
        if frame.input.pressed(InputAction::jump) { presses += 1; }
    }
}
"#;
    let mut game = start(source);
    game.key(Key::Space, true);
    game.step(1);
    assert_eq!(state(&game, "Pad", "presses"), Value::Int(1));
    let remapped = source
        .replace(
            "import viso::game::{FixedUpdate, FixedFrame};\nimport viso::input::InputAction;",
            "import viso::game::{FixedUpdate, FixedFrame};\nimport viso::input::{InputMap, Key};\n\
             @derive(Eq, Hash, InputAction)\nexport enum Act { Leap; }\n\
             export const CONTROLS: InputMap<Act> = InputMap::new().key(Key::Space, Act::Leap);",
        )
        .replace("InputAction::jump", "Act::Leap");
    game.reload(linked(module(&remapped))).expect("reloads");
    game.step(1);
    assert_eq!(state(&game, "Pad", "held"), Value::bool(true));
    assert_eq!(
        state(&game, "Pad", "presses"),
        Value::Int(1),
        "no edge from the remap"
    );
    game.key(Key::Space, false);
    game.step(1);
    assert_eq!(state(&game, "Pad", "held"), Value::bool(false));
}

/// Characters spread over the ground, walking out and bumping into each
/// other and the walls.
const ROAMERS: &str = "
export system Roam implements Startup + FixedUpdate {
    action startup(cx: GameStart) {
        cx.spawn(Bundle::block(Vec3F32::new(60.0f32, 1.0f32, 1.0f32)).at(Vec3F32::new(0.0f32, 0.5f32, 9.0f32)));
        for i in 0..40 {
            let at = Vec3F32::new(((i * 7) % 23) as F32 - 11.0f32, 0.9f32, ((i * 5) % 17) as F32 - 8.0f32);
            cx.spawn(Bundle::player().at(at).tag(GameTag::enemy));
        }
    }

    action fixed_update(frame: FixedFrame) {
        let s = if (frame.tick() / 50) % 2 == 0 { 4.0f32 } else { -4.0f32 };
        for id in frame.world.tagged(GameTag::enemy) {
            frame.physics.walk(id, s, s * 0.5);
        }
    }
}
";

fn roamers(cell: Option<f32>) -> Scheduler {
    let cell = cell.map(|c| viso_behavior::CellSize::new(c).expect("a cell size"));
    let module = Rc::unwrap_or_clone(module(&format!("{IMPORTS}{ROAMERS}"))).with_cell_size(cell);
    seeded(Rc::new(module), 7).expect("a started game")
}

/// Each entity's position, by id.
fn poses(game: &Scheduler) -> Vec<(EntityId, [u32; 3])> {
    let mut out: Vec<_> = game
        .world()
        .entities()
        .into_iter()
        .filter_map(|id| Some((id, game.world().position(id)?.to_array().map(f32::to_bits))))
        .collect();
    out.sort_by_key(|(id, _)| (id.index(), id.generation()));
    out
}

#[test]
fn regions_group_rows_and_the_game_stays_deterministic() {
    let (mut one, mut cells, mut twin) = (roamers(None), roamers(Some(4.0)), roamers(Some(4.0)));
    let mut moves = 0;
    for _ in 0..240 {
        one.step(1);
        cells.step(1);
        twin.step(1);
        assert_eq!(one.counters().region_moves, 0, "one region");
        moves += cells.counters().region_moves;
        assert_eq!(cells.counters().region_moves, twin.counters().region_moves);
        assert_eq!(cells.snapshot().hash(), twin.snapshot().hash());
    }
    // Their walks do not hang on the order a query lists them in, so the
    // regions change nothing they do.
    assert_eq!(poses(&one), poses(&cells));
    assert!(moves > 40, "they crossed cells: {moves}");
    assert!(cells.counters().tables > one.counters().tables);
    // A snapshot carries the regions: restored, the game goes on alike.
    let snapshot = cells.snapshot();
    cells.step(60);
    let after = cells.snapshot().hash();
    cells.restore(&snapshot);
    cells.step(60);
    assert_eq!(cells.snapshot().hash(), after);
    let mut fresh = roamers(Some(4.0));
    fresh.restore(&GameSnapshot::decode(&snapshot.encode()).expect("decodes"));
    fresh.step(60);
    assert_eq!(fresh.snapshot().hash(), after, "a saved game resumes");
    // The same game regrouped by another build: the next tick regroups it.
    let mut wider = roamers(Some(16.0));
    wider.restore(&snapshot);
    wider.step(60);
    one.step(60);
    assert_eq!(poses(&wider), poses(&one));
    let store = wider.world().store();
    let grid = store.grid().expect("a grid");
    assert_eq!(grid.cell, 16.0);
    for id in wider.world().entities() {
        let [x, _, z] = at(&wider, id);
        let region = store.region_of(id).expect("alive");
        assert!(grid.stays(region, x, z), "{id:?} at {x} {z} in {region}");
    }
}

#[test]
fn a_bundle_drawn_as_a_model_carries_its_resource_to_the_frame() {
    use viso_dsl::assets::{AssetCatalog, AssetFormat, ResourceId};
    use viso_dsl::frontend::compile_file_for;
    use viso_dsl::hir::TargetProfile;

    let catalog = AssetCatalog::of(
        "/nonexistent/assets".into(),
        [("models/crate.glb".to_owned(), AssetFormat::Gltf)],
    );
    let profile = TargetProfile {
        assets: Some(Rc::new(catalog)),
        ..TargetProfile::default()
    };
    let source = format!(
        "{IMPORTS}
system Setup implements Startup {{
    state boxed: Option<EntityId> = Option::None;
    state plain: Option<EntityId> = Option::None;

    action startup(cx: GameStart) {{
        boxed = Option::Some(cx.spawn(Bundle::block(Vec3F32::new(1.0f32, 1.0f32, 1.0f32)).asset(asset(\"models/crate.glb\"))));
        plain = Option::Some(cx.spawn(Bundle::block(Vec3F32::new(1.0f32, 1.0f32, 1.0f32)).at(Vec3F32::new(3.0f32, 0.0f32, 0.0f32))));
    }}
}}
"
    );
    let compiled = compile_file_for(&source, &origin(), viso_game::natives(), profile);
    let errors: Vec<_> = compiled.errors().collect();
    assert!(errors.is_empty(), "{errors:#?}");
    let module = compiled.behavior.bytecode().expect("verified bytecode");
    let module = Rc::new(module.with_tick_rate(60).expect("a tick rate"));
    let mut game = seeded(module, 7).expect("a started game");
    game.step(1);
    let boxed = entity(&state(&game, "Setup", "boxed"));
    let plain = entity(&state(&game, "Setup", "plain"));
    let mut drawn = Vec::new();
    game.world().extract(1.0, &mut drawn);
    let of = |id| drawn.iter().find(|e| e.id == id).expect("drawn").asset;
    assert_eq!(of(boxed), ResourceId::of("models/crate.glb").0);
    assert_eq!(of(plain), 0, "no model: the kit draws it");
}

const SCENE_IMPORTS: &str = "
import viso::game::kit::Prefab;
import viso::game::scene::{Scene, SceneKey};
";

const TOWN: &str = r#"
const YARD: Scene = Scene::new()
    .static_box(Vec3F32::new(0.0f32, -0.5f32, 0.0f32), Vec3F32::new(40.0f32, 1.0f32, 40.0f32))
    .static_mesh(Prefab::wall, Vec3F32::new(10.0f32, 1.5f32, 0.0f32));

const TOWN: Scene = Scene::new()
    .include(YARD)
    .prefab(Prefab::villager, Vec3F32::new(4.0f32, 0.85f32, 2.0f32))
    .entity(Bundle::player().tag(GameTag::player).at(Vec3F32::new(0.0f32, 0.9f32, 0.0f32)), SceneKey::new("hero"));

system Setup implements Startup {
    state spawned = 0;
    action startup(cx: GameStart) {
        spawned = cx.spawn_scene(TOWN);
    }
}

@after(Setup)
system Walk implements FixedUpdate {
    action fixed_update(frame: FixedFrame) {
        for id in frame.world.tagged(GameTag::player) {
            frame.physics.walk(id, 1.0, 0.0);
        }
    }
}
"#;

fn town(source: &str) -> String {
    format!("{IMPORTS}{SCENE_IMPORTS}{source}")
}

/// The entity spawned under `key`.
fn keyed(game: &Scheduler, key: &str) -> Option<EntityId> {
    let world = game.world();
    let store = world.store();
    let key = viso_game::SceneKey::new(key).0;
    world.entities().into_iter().find(|&id| {
        store
            .get::<viso_game::Keyed>(id)
            .is_some_and(|k| k.key == key)
    })
}

#[test]
fn a_start_spawns_a_scene_its_keyed_entities_under_their_keys() {
    let mut game = start(&town(TOWN));
    assert_eq!(state(&game, "Setup", "spawned"), Value::Int(4));
    let world = game.world();
    assert_eq!(
        world.entities().len(),
        2,
        "the static items are no entities"
    );
    let mut frame = Vec::new();
    world.extract(1.0, &mut frame);
    let kinds: Vec<_> = frame.iter().map(|e| e.kind).collect();
    assert_eq!(kinds, [BodyKind::Character, BodyKind::Character]);
    let hero = keyed(&game, "hero").expect("the hero is keyed");
    let tagged: Vec<_> = frame.iter().filter(|e| e.tags != 0).map(|e| e.id).collect();
    assert_eq!(tagged, [hero]);
    assert_eq!(at(&game, hero), [0.0, 0.9, 0.0]);

    // The ground and the wall, in the one cell of a world without a cell
    // size, in scene order.
    let cells = world.static_cells();
    assert_eq!(cells.len(), 1);
    let (cell, _, data) = &cells[0];
    assert_eq!(*cell, Some((0, 0)));
    let data = data.as_ref().expect("the data");
    let places: Vec<_> = data.boxes.iter().map(|b| b.at).collect();
    assert_eq!(places, [[0.0, -0.5, 0.0], [10.0, 1.5, 0.0]]);
    // The hero walks on the ground and into the wall.
    game.step(600);
    let stop = at(&game, hero);
    assert_eq!(stop[1], 0.9, "on the ground: {stop:?}");
    assert!(
        (stop[0] - (10.0 - 2.0 - 0.4)).abs() < 1e-3,
        "at the wall: {stop:?}"
    );
    assert_eq!(
        keyed(&game, "villager"),
        None,
        "a prefab placed without a key"
    );
}

/// The errors compiling `source` reports, with the text each points at.
fn errors_at(source: &str) -> Vec<(String, String, String)> {
    compiled(source)
        .errors()
        .map(|d| {
            let range = std::ops::Range::<usize>::from(d.primary);
            (
                d.code.to_string(),
                d.message.clone(),
                source[range].to_string(),
            )
        })
        .collect()
}

#[test]
fn a_scene_naming_one_key_twice_is_an_error_where_it_names_it_again() {
    let twice = TOWN.replace(
        ".prefab(Prefab::villager,",
        ".entity(Bundle::player(), SceneKey::new(\"hero\"))\n    .prefab(Prefab::villager,",
    );
    let errors = errors_at(&town(&twice));
    assert_eq!(errors.len(), 1, "{errors:#?}");
    let (code, message, at) = &errors[0];
    assert_eq!(code, "E2112");
    assert!(message.contains("each `SceneKey` names one"), "{message}");
    assert!(at.ends_with("SceneKey::new(\"hero\"))"), "{at}");
}

/// Constants naming constants, each evaluated once: a chain of 24 scenes
/// each including the one before compiles, deeper than one evaluation
/// follows names; including a keyed scene twice is an error where it
/// includes it again.
#[test]
fn chained_scene_constants_evaluate_once_each() {
    let nested = |key: &str| {
        let mut source = String::from(
            "import viso::game::Bundle;\nimport viso::game::scene::{Scene, SceneKey};\n\
             import viso::math::Vec3F32;\nimport viso::game::{Startup, GameStart};\n\
             system Setup implements Startup { action startup(cx: GameStart) {} }\n",
        );
        source.push_str(&format!("const C0: Scene = Scene::new(){key};\n"));
        for i in 1..=24 {
            source.push_str(&format!(
                "const C{i}: Scene = Scene::new().include(C{p}){again};\n",
                p = i - 1,
                again = if i == 1 {
                    format!(".include(C{})", i - 1)
                } else {
                    String::new()
                },
            ));
        }
        source
    };
    let boxed = nested(
        ".static_box(Vec3F32::new(0.0f32, 0.5f32, 0.0f32), Vec3F32::new(0.5f32, 0.5f32, 0.5f32))",
    );
    assert!(errors_at(&boxed).is_empty());
    let keyed = nested(".entity(Bundle::player(), SceneKey::new(\"hero\"))");
    let errors = errors_at(&keyed);
    assert_eq!(errors.len(), 1, "{errors:#?}");
    assert_eq!(errors[0].0, "E2112");
    assert_eq!(errors[0].2, "Scene::new().include(C0).include(C0)");
}

#[test]
fn a_static_mesh_of_a_moving_prefab_is_an_error_in_the_scene_it_is_in() {
    let moving = TOWN.replace("static_mesh(Prefab::wall", "static_mesh(Prefab::car");
    let errors = errors_at(&town(&moving));
    // `YARD` reports it; `TOWN`, which includes it, leaves it to `YARD`.
    assert_eq!(errors.len(), 1, "{errors:#?}");
    let (code, message, at) = &errors[0];
    assert_eq!(code, "E2112");
    assert!(message.contains("places a static prefab"), "{message}");
    assert!(at.contains("static_mesh(Prefab::car"), "{at}");
}

#[test]
fn a_rebuild_carries_a_scene_entity_by_its_key_whatever_its_tags() {
    let mut game = start(&town(TOWN));
    game.step(30);
    let walked = at(&game, keyed(&game, "hero").expect("the hero"));
    assert!(walked[0] > 0.4, "{walked:?}");

    // The new build spawns the hero first and untagged: by tags and rank it
    // would be a stranger, by its key it is the hero.
    let renamed = TOWN
        .replace(
            "    .include(YARD)\n",
            "    .entity(Bundle::player().at(Vec3F32::new(0.0f32, 0.9f32, 0.0f32)), SceneKey::new(\"hero\"))\n    .include(YARD)\n",
        )
        .replace(
            "\n    .entity(Bundle::player().tag(GameTag::player).at(Vec3F32::new(0.0f32, 0.9f32, 0.0f32)), SceneKey::new(\"hero\"));",
            ";",
        );
    let carried = game
        .rebuild(linked(module(&town(&renamed))), Rebuild::KeepPlaces)
        .expect("rebuilds");
    assert_eq!(carried, 2, "the hero by its key, the villager by its rank");
    let hero = keyed(&game, "hero").expect("the hero");
    assert_eq!(at(&game, hero), walked);
    let mut frame = Vec::new();
    game.world().extract(1.0, &mut frame);
    assert!(frame.iter().all(|e| e.tags == 0), "no entity is tagged now");
}
