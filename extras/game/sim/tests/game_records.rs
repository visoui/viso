//! `.vs` records as components and events: `@derive(Component)` and
//! `@derive(Event)` records, the world's `set` / `get` / `has` / `unset` /
//! `each` / `emit` / `events`, their type inference and diagnostics, and a
//! Rust system reading them by path.

use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use viso_behavior::{Budget, Module, Vm};
use viso_dsl::frontend::{Compiled, Origin, compile_file_for};
use viso_dsl::hir::TargetProfile;
use viso_game::ecs::{Query, Token};
use viso_game::{EntityId, GameSnapshot, RustSystem, Scheduler, SystemCx, SystemPhase};

const SOURCE: &str = r#"
import viso::game::{FixedUpdate, FixedFrame, EntityId, SpawnDesc}
import viso::math::Vec3F32

@derive(Component)
record Health { hp: I64; regen: F32; alive: Bool }

@derive(Component)
record Seek { target: EntityId; at: Vec3F32 }

@derive(Event)
record Hit { target: EntityId; damage: I64 }

system Combat implements FixedUpdate {
    state ticks = 0
    state total = 0
    state hits = 0
    state seeking = 0

    action fixed_update(frame: FixedFrame) {
        let world = frame.world
        ticks += 1
        if ticks == 1 {
            let a = world.spawn(SpawnDesc::player())
            let b = world.spawn(SpawnDesc::player())
            world.set(a, Health { hp: 10, regen: 0.5f32, alive: true })
            world.set(b, Health { hp: 3, regen: 0.0f32, alive: true })
            world.set(b, Seek { target: a, at: Vec3F32::new(1.0f32, 2.0f32, 3.0f32) })
        } else {
            for hit in world.events::<Hit>() {
                hits += hit.damage
            }
            for (id, h) in world.each::<Health>() {
                if h.alive {
                    world.set(id, Health { hp: h.hp - 1, regen: h.regen, alive: h.hp > 1 })
                    world.emit(Hit { target: id, damage: 1 })
                } else if world.has::<Seek>(id) {
                    world.unset::<Seek>(id)
                }
            }
        }
        let mut sum = 0
        let mut seekers = 0
        for (id, h) in world.each::<Health>() {
            sum += h.hp
            let seek: Option<Seek> = world.get(id)
            match seek {
                Option::Some(_) => { seekers += 1 }
                Option::None => {}
            }
        }
        total = sum
        seeking = seekers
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

fn compile(source: &str) -> Compiled {
    compile_file_for(
        source,
        &origin(),
        viso_game::natives(),
        TargetProfile::default(),
    )
}

fn module(source: &str) -> Rc<Module> {
    let compiled = compile(source);
    let errors: Vec<_> = compiled.errors().collect();
    assert!(errors.is_empty(), "{errors:#?}");
    Rc::new(compiled.behavior.bytecode().expect("verified bytecode"))
}

fn vm(module: Rc<Module>) -> Vm {
    let mut vm = Vm::new(module, Budget::default());
    vm.link(&viso_game::natives(), &[]).expect("link");
    vm
}

fn game() -> Scheduler {
    Scheduler::new(vm(module(SOURCE))).expect("start")
}

/// Every entity's `Health` value, in query order.
fn healths(game: &Scheduler) -> Vec<(EntityId, Vec<Token>)> {
    let store = game.world().components();
    let health = store.component("main::Health").expect("Health");
    let mut query = Query::new(&[health], &[]);
    let mut out = Vec::new();
    for chunk in query.chunks(&store) {
        for &id in chunk.entities() {
            let mut tokens = Vec::new();
            assert!(store.read(id, health, &mut tokens));
            out.push((id, tokens));
        }
    }
    out
}

#[test]
fn records_register_by_path_with_flattened_fields() {
    let game = game();
    let store = game.world().components();
    let seek = store.component("main::Seek").expect("registered by path");
    let fields: Vec<&str> = store
        .info(seek)
        .fields
        .iter()
        .map(|(n, _)| n.as_str())
        .collect();
    assert_eq!(fields, ["target", "at.x", "at.y", "at.z"]);
    assert!(store.event("main::Hit").is_some());
    assert!(store.component("main::Hit").is_none());
}

#[test]
fn vs_systems_set_read_and_unset_components() {
    let mut game = game();
    game.step(1);
    let faults = game.take_faults();
    assert!(faults.is_empty(), "{faults:#?}");
    let h = healths(&game);
    assert_eq!(h.len(), 2);
    assert_eq!(h[0].1, [Token::I64(10), Token::F32(0.5), Token::Bool(true)]);
    assert_eq!(h[1].1, [Token::I64(3), Token::F32(0.0), Token::Bool(true)]);
    {
        let store = game.world().components();
        let seek = store.component("main::Seek").expect("Seek");
        let mut tokens = Vec::new();
        assert!(store.read(h[1].0, seek, &mut tokens));
        assert_eq!(
            tokens,
            [
                Token::Entity(h[0].0),
                Token::F32(1.0),
                Token::F32(2.0),
                Token::F32(3.0)
            ]
        );
    }
    // Each tick lowers every living entity's hp by one; at zero it dies,
    // and a dead one drops its `Seek`.
    game.step(4);
    let h = healths(&game);
    assert_eq!(h[0].1[0], Token::I64(6));
    assert_eq!(h[1].1, [Token::I64(0), Token::F32(0.0), Token::Bool(false)]);
    let store = game.world().components();
    let seek = store.component("main::Seek").expect("Seek");
    assert!(!store.has(h[1].0, seek));
}

#[test]
fn record_components_snapshot_and_rerun() {
    let mut game = game();
    game.step(2);
    let snapshot = game.snapshot();
    game.step(3);
    let (after, hash) = (healths(&game), game.snapshot().hash());
    game.restore(&snapshot);
    game.step(3);
    assert_eq!(healths(&game), after);
    assert_eq!(game.snapshot().hash(), hash);
    let back = GameSnapshot::decode(&snapshot.encode()).expect("decodes");
    assert_eq!(back, snapshot);
}

/// Reads the `.vs` `Health` records and `Hit` events by path: the living
/// after each tick, and every hit once.
#[derive(Default)]
struct Census {
    living: AtomicUsize,
    hits: AtomicUsize,
}

impl RustSystem for Census {
    fn name(&self) -> &str {
        "census"
    }

    fn phase(&self) -> SystemPhase {
        SystemPhase::PostPhysics
    }

    fn run(&self, cx: &mut SystemCx<'_>) -> Result<(), String> {
        let store = cx.components();
        let health = store.component("main::Health").ok_or("no Health")?;
        let hit = store.event("main::Hit").ok_or("no Hit")?;
        let alive = store.field::<bool>(health, "alive").ok_or("no alive")?;
        let mut query = Query::new(&[health], &[]);
        let living = query
            .chunks(store)
            .filter_map(|c| c.get(alive))
            .flatten()
            .filter(|&&a| a)
            .count();
        self.living.store(living, Ordering::Relaxed);
        self.hits
            .fetch_add(cx.events(hit).count(), Ordering::Relaxed);
        Ok(())
    }
}

#[test]
fn a_rust_system_reads_vs_components_and_events_by_path() {
    let mut game = game();
    let census = Arc::new(Census::default());
    game.add_system(census.clone()).expect("added");
    game.step(1);
    assert_eq!(census.living.load(Ordering::Relaxed), 2);
    assert_eq!(census.hits.load(Ordering::Relaxed), 0);
    // Ticks 2..=5 hit both while they live: the second dies at tick 4.
    game.step(4);
    assert_eq!(census.living.load(Ordering::Relaxed), 1);
    assert_eq!(census.hits.load(Ordering::Relaxed), 4 + 3);
}

fn errors(source: &str) -> Vec<(String, String)> {
    compile(source)
        .errors()
        .map(|d| (d.code.to_string(), d.message.clone()))
        .collect()
}

const PRELUDE: &str = r#"
import viso::game::{FixedUpdate, FixedFrame, SpawnDesc}
"#;

#[test]
fn a_record_field_a_component_cannot_hold_is_e2201() {
    let errors = errors(&format!(
        "{PRELUDE}@derive(Component)\nrecord Named {{ name: String }}\n"
    ));
    assert!(
        errors
            .iter()
            .any(|(c, m)| c == "E2201" && m.contains("`name` is not")),
        "{errors:?}"
    );
}

#[test]
fn component_on_an_enum_is_e2201() {
    let errors = errors(&format!(
        "{PRELUDE}@derive(Component)\nenum Mode {{ a, b }}\n"
    ));
    assert!(
        errors
            .iter()
            .any(|(c, m)| c == "E2201" && m.contains("for records, not enums")),
        "{errors:?}"
    );
}

#[test]
fn an_unknown_derive_on_a_record_is_e2001() {
    let errors = errors(&format!(
        "{PRELUDE}@derive(Componnent)\nrecord R {{ x: I64 }}\n"
    ));
    assert!(
        errors
            .iter()
            .any(|(c, m)| c == "E2001" && m.contains("no derive `Componnent`")),
        "{errors:?}"
    );
}

fn in_system(body: &str) -> String {
    format!(
        "{PRELUDE}@derive(Component)\nrecord Hp {{ hp: I64 }}\nrecord Plain {{ x: I64 }}\n\
         system S implements FixedUpdate {{\n    action fixed_update(frame: FixedFrame) {{\n        \
         let world = frame.world\n        let id = world.spawn(SpawnDesc::player())\n        \
         {body}\n    }}\n}}\n"
    )
}

#[test]
fn a_type_argument_not_deriving_the_bound_is_e2201() {
    let errors = errors(&in_system("let p = world.get::<Plain>(id)"));
    assert!(
        errors
            .iter()
            .any(|(c, m)| c == "E2201" && m.contains("`Plain` does not derive `Component`")),
        "{errors:?}"
    );
}

#[test]
fn an_uninferable_type_argument_asks_for_turbofish() {
    let errors = errors(&in_system("let h = world.get(id)"));
    assert!(
        errors
            .iter()
            .any(|(c, m)| c == "E2103" && m.contains("the type of `T` cannot be inferred")),
        "{errors:?}"
    );
}

#[test]
fn the_type_argument_comes_from_the_value_or_the_expected_type() {
    let errors = errors(&in_system(
        "world.set(id, Hp { hp: 1 })\n        let h: Option<Hp> = world.get(id)\n        \
         let n = world.each::<Hp>().len()",
    ));
    assert!(errors.is_empty(), "{errors:?}");
}

#[test]
fn turbofish_on_a_native_that_is_not_generic_is_e2103() {
    let errors = errors(&in_system("let a = world.is_alive::<Hp>(id)"));
    assert!(
        errors
            .iter()
            .any(|(c, m)| c == "E2103" && m.contains("takes no type arguments")),
        "{errors:?}"
    );
}

#[test]
fn a_field_typed_by_its_full_path_binds_and_runs() {
    const FULL: &str = r#"
import viso::game::{FixedUpdate, FixedFrame, SpawnDesc}

@derive(Component)
record Spot { at: viso::math::Vec3F32 }

system Place implements FixedUpdate {
    action fixed_update(frame: FixedFrame) {
        let world = frame.world
        let id = world.spawn(SpawnDesc::player())
        world.set(id, Spot { at: viso::math::Vec3F32::new(1.0f32, 2.0f32, 3.0f32) })
    }
}
"#;
    let mut game = Scheduler::new(vm(module(FULL))).expect("start");
    game.step(2);
    let faults = game.take_faults();
    assert!(faults.is_empty(), "{faults:#?}");
    let store = game.world().components();
    let spot = store.component("main::Spot").expect("Spot");
    assert_eq!(store.info(spot).fields.len(), 3);
    assert_eq!(Query::new(&[spot], &[]).count(&store), 2);
}

const RETYPED: &str = r#"
import viso::game::{FixedUpdate, FixedFrame}

@derive(Component)
record Health { hp: F64; shield: I64 }

system Combat implements FixedUpdate {
    state ticks = 0

    action fixed_update(frame: FixedFrame) {
        ticks += 1
    }
}
"#;

fn health_fields(game: &Scheduler) -> Vec<String> {
    let store = game.world().components();
    let health = store.component("main::Health").expect("Health");
    store
        .info(health)
        .fields
        .iter()
        .map(|(n, _)| n.clone())
        .collect()
}

#[test]
fn a_reload_changing_a_record_migrates_its_values_by_field_name() {
    let mut game = game();
    game.step(2);
    let before = healths(&game);
    game.reload(vm(module(RETYPED))).expect("reloads");
    assert_eq!(health_fields(&game), ["hp", "shield"]);
    let after = healths(&game);
    assert_eq!(after.len(), before.len());
    for ((id, old), (same, new)) in before.iter().zip(&after) {
        assert_eq!(id, same);
        let Token::I64(hp) = old[0] else {
            panic!("an I64 hp")
        };
        assert_eq!(new, &[Token::F64(hp as f64), Token::I64(0)]);
    }
    game.step(2);
    assert!(game.take_faults().is_empty());
}

#[test]
fn restoring_an_older_snapshot_migrates_it_to_the_current_records() {
    let mut game = game();
    game.step(2);
    let old = game.snapshot();
    let before = healths(&game);
    game.reload(vm(module(RETYPED))).expect("reloads");
    game.step(3);
    game.restore(&old);
    assert_eq!(health_fields(&game), ["hp", "shield"]);
    let after = healths(&game);
    assert_eq!(after.len(), before.len());
    assert!(
        after
            .iter()
            .all(|(_, t)| matches!(t[..], [Token::F64(_), Token::I64(0)]))
    );
}

/// Writes `field` of every `component` holder in place, by `by` each tick,
/// and spawns a `Mark` entity through commands, drawing from its stream.
struct InPlace {
    name: &'static str,
    component: &'static str,
    field: &'static str,
    by: f32,
}

impl RustSystem for InPlace {
    fn name(&self) -> &str {
        self.name
    }
    fn init(&self, components: &mut viso_game::ecs::ComponentStore) -> Result<(), String> {
        let fields = [(self.field, viso_game::ecs::FieldKind::F32)];
        if components.component(self.component).is_none() {
            components
                .register(self.component, &fields)
                .map_err(|e| e.to_string())?;
        }
        components
            .register(
                &format!("Mark{}", self.name),
                &[("r", viso_game::ecs::FieldKind::F64)],
            )
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
    fn access(&self, components: &viso_game::ecs::ComponentStore) -> viso_game::ecs::Access {
        viso_game::ecs::Access::new().write(components.component(self.component).unwrap())
    }
    fn start(&self, cx: &mut SystemCx<'_>) -> Result<(), String> {
        let c = cx.components().component(self.component).unwrap();
        if cx.components().component("main::Health") != Some(c) {
            for _ in 0..8 {
                cx.commands()
                    .spawn(&[(c, &[Token::F32(0.0)])])
                    .map_err(|e| e.to_string())?;
            }
        }
        Ok(())
    }
    fn run(&self, cx: &mut SystemCx<'_>) -> Result<(), String> {
        let store = cx.components();
        let c = store.component(self.component).unwrap();
        let field = store.field::<f32>(c, self.field).unwrap();
        let mark = store.component(&format!("Mark{}", self.name)).unwrap();
        let mut query = Query::new(&[c], &[]);
        for chunk in query.chunks(store) {
            for x in cx.write(&chunk, field).ok_or("not lent")? {
                *x += self.by;
            }
        }
        let r = cx.random();
        cx.commands()
            .spawn(&[(mark, &[Token::F64(r)])])
            .map_err(|e| e.to_string())?;
        Ok(())
    }
}

/// A tick's snapshot hash and `Health` values.
type Tick = (u64, Vec<(EntityId, Vec<Token>)>);

#[test]
fn rust_systems_beside_the_vs_hooks_match_the_serial_run() {
    // Hooks heavy enough for the Rust systems to run beside them.
    let busy = format!(
        "{SOURCE}\nsystem Busy implements FixedUpdate {{\n    state n = 0\n    \
         action fixed_update(frame: FixedFrame) {{ for i in 0..3000 {{ n = (n + i) % 1000 }} }}\n}}\n"
    );
    let run = |threads: usize| -> Vec<Tick> {
        let mut game = Scheduler::new(vm(module(&busy))).expect("start");
        game.set_threads(threads);
        // Its own component: it runs beside `Combat`.
        game.add_system(Arc::new(InPlace {
            name: "Spin",
            component: "Spin",
            field: "a",
            by: 0.25,
        }))
        .expect("added");
        // A component `Combat` reads: it runs after the hooks.
        game.add_system(Arc::new(InPlace {
            name: "Regen",
            component: "main::Health",
            field: "regen",
            by: 1.0,
        }))
        .expect("added");
        (0..12)
            .map(|_| {
                game.step(1);
                assert!(game.faults().is_empty(), "{:?}", game.faults());
                (game.snapshot().hash(), healths(&game))
            })
            .collect()
    };
    let serial = run(1);
    assert_eq!(run(4), serial);
    assert_eq!(run(2), serial);
    // `Regen` wrote what `Combat` then read and kept.
    let (_, last) = serial.last().unwrap();
    assert!(
        last.iter()
            .any(|(_, t)| matches!(t[1], Token::F32(r) if r >= 5.0)),
        "{last:?}"
    );
}
