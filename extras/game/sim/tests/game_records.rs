//! `.vs` records as components and events: `@derive(Component)` and
//! `@derive(Event)` records, the world's `set` / `get` / `has` / `unset` /
//! `each` / `emit` / `events`, their type inference and diagnostics, and a
//! Rust system reading them by path.

use std::rc::Rc;

use viso_behavior::{Budget, Module, Vm};
use viso_dsl::frontend::{Compiled, Origin, compile_file_for};
use viso_dsl::hir::TargetProfile;
use viso_game::schedule::{Events, FixedUpdate, PostPhysics, Query, Res, ResMut, Startup};
use viso_game::storage::{Commands, ComponentId, FieldKind, Resource, Store};
use viso_game::{EntityId, FixedTime, GameSnapshot, Rebuild, Scheduler};

const SOURCE: &str = r#"
import viso::game::{FixedUpdate, FixedFrame, EntityId, Bundle}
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
            let a = world.spawn(Bundle::player())
            let b = world.spawn(Bundle::player())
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
    use viso_dsl::assets::{AssetCatalog, AssetFormat};
    let catalog = AssetCatalog::of(
        "/nonexistent/assets".into(),
        [("models/crate.glb".to_owned(), AssetFormat::Gltf)],
    );
    let profile = TargetProfile {
        assets: Some(Rc::new(catalog)),
        ..TargetProfile::default()
    };
    compile_file_for(source, &origin(), viso_game::natives(), profile)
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

/// A field's value, as a test compares it.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Token {
    Bool(bool),
    I64(i64),
    F32(f32),
    F64(f64),
    Entity(EntityId),
    Vec3([f32; 3]),
}

/// `id`'s record of `c`, field by field.
fn record(store: &Store, id: EntityId, c: ComponentId) -> Option<Vec<Token>> {
    if !store.has_component(id, c) {
        return None;
    }
    let layout = store.layout(c);
    Some(
        layout
            .fields
            .iter()
            .enumerate()
            .map(|(i, f)| match f.kind {
                FieldKind::Bool => Token::Bool(store.field::<bool>(id, c, i).unwrap()),
                FieldKind::I64 => Token::I64(store.field::<i64>(id, c, i).unwrap()),
                FieldKind::F32 => Token::F32(store.field::<f32>(id, c, i).unwrap()),
                FieldKind::F64 => Token::F64(store.field::<f64>(id, c, i).unwrap()),
                FieldKind::Entity => Token::Entity(store.field::<EntityId>(id, c, i).unwrap()),
                FieldKind::Vec3 => {
                    Token::Vec3(store.field::<viso_math::Vec3>(id, c, i).unwrap().to_array())
                }
                k => panic!("a field of kind {k:?}"),
            })
            .collect(),
    )
}

/// The holders of component `name`, in query order.
fn holders(store: &Store, name: &str) -> Vec<EntityId> {
    let c = store.component_named(name).expect("registered");
    let mut out = Vec::new();
    for t in store.matching(&[c], &[]).collect::<Vec<_>>() {
        let table = store.table(t);
        for p in 0..table.pages() {
            out.extend_from_slice(table.entities(p));
        }
    }
    out
}

/// Every entity's `Health` value, in query order.
fn healths(game: &Scheduler) -> Vec<(EntityId, Vec<Token>)> {
    let store = game.world().store();
    let health = store.component_named("main::Health").expect("Health");
    holders(&store, "main::Health")
        .into_iter()
        .map(|id| (id, record(&store, id, health).unwrap()))
        .collect()
}

#[test]
fn records_register_by_path_with_their_fields() {
    let game = game();
    let store = game.world().store();
    let seek = store
        .component_named("main::Seek")
        .expect("registered by path");
    let fields: Vec<(&str, FieldKind)> = store
        .layout(seek)
        .fields
        .iter()
        .map(|f| (&*f.name, f.kind))
        .collect();
    assert_eq!(
        fields,
        [("target", FieldKind::Entity), ("at", FieldKind::Vec3)]
    );
    assert!(store.event_named("main::Hit").is_some());
    assert!(store.component_named("main::Hit").is_none());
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
        let store = game.world().store();
        let seek = store.component_named("main::Seek").expect("Seek");
        assert_eq!(
            record(&store, h[1].0, seek).unwrap(),
            [Token::Entity(h[0].0), Token::Vec3([1.0, 2.0, 3.0])]
        );
    }
    // Each tick lowers every living entity's hp by one; at zero it dies,
    // and a dead one drops its `Seek`.
    game.step(4);
    let h = healths(&game);
    assert_eq!(h[0].1[0], Token::I64(6));
    assert_eq!(h[1].1, [Token::I64(0), Token::F32(0.0), Token::Bool(false)]);
    let store = game.world().store();
    let seek = store.component_named("main::Seek").expect("Seek");
    assert!(!store.has_component(h[1].0, seek));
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

viso_game::component! {
    "main::Health",
    /// The `.vs` `Health` record, read by path.
    pub struct Health { pub hp: i64, pub regen: f32, pub alive: bool }
}

viso_game::component! {
    "main::Hit",
    /// The `.vs` `Hit` event, read by path.
    pub struct Hit { pub target: EntityId, pub damage: i64 }
}

#[derive(Debug, Clone, Default, PartialEq)]
struct Census {
    living: usize,
    hits: usize,
}

impl Resource for Census {
    const NAME: &'static str = "test::Census";
}

/// Reads the `.vs` `Health` records and `Hit` events by path: the living
/// after each tick, and every hit once.
fn census(q: Query<&Health>, hits: Events<Hit>, mut out: ResMut<Census>) {
    out.living = q.iter().filter(|h| h.alive).count();
    out.hits += hits.iter().count();
}

#[test]
fn a_rust_system_reads_vs_components_and_events_by_path() {
    let mut game = game();
    game.world().insert_resource(Census::default());
    game.add_systems(PostPhysics, census);
    let read = |game: &Scheduler| game.world().store().resource::<Census>().unwrap().clone();
    game.step(1);
    assert!(game.faults().is_empty(), "{:?}", game.faults());
    assert_eq!(read(&game), Census { living: 2, hits: 0 });
    // Ticks 2..=5 hit both while they live: the second dies at tick 4.
    game.step(4);
    assert_eq!(
        read(&game),
        Census {
            living: 1,
            hits: 4 + 3
        }
    );
}

fn errors(source: &str) -> Vec<(String, String)> {
    compile(source)
        .errors()
        .map(|d| (d.code.to_string(), d.message.clone()))
        .collect()
}

const PRELUDE: &str = r#"
import viso::game::{FixedUpdate, FixedFrame, Bundle}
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
         let world = frame.world\n        let id = world.spawn(Bundle::player())\n        \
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
import viso::game::{FixedUpdate, FixedFrame, Bundle}

@derive(Component)
record Spot { at: viso::math::Vec3F32 }

system Place implements FixedUpdate {
    action fixed_update(frame: FixedFrame) {
        let world = frame.world
        let id = world.spawn(Bundle::player())
        world.set(id, Spot { at: viso::math::Vec3F32::new(1.0f32, 2.0f32, 3.0f32) })
    }
}
"#;
    let mut game = Scheduler::new(vm(module(FULL))).expect("start");
    game.step(2);
    let faults = game.take_faults();
    assert!(faults.is_empty(), "{faults:#?}");
    let store = game.world().store();
    let spot = store.component_named("main::Spot").expect("Spot");
    assert_eq!(store.layout(spot).fields.len(), 1);
    assert_eq!(holders(&store, "main::Spot").len(), 2);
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
    let store = game.world().store();
    let health = store.component_named("main::Health").expect("Health");
    store
        .layout(health)
        .fields
        .iter()
        .map(|f| f.name.to_string())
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

viso_game::component! {
    "test::Spin",
    /// A Rust system's own component.
    pub struct Spin { pub a: f32 }
}

viso_game::component! {
    "test::Mark",
    /// What a Rust system spawns each tick.
    pub struct Mark { pub r: f64 }
}

fn spin_start(cmds: &mut Commands) {
    for _ in 0..8 {
        cmds.spawn(Spin { a: 0.0 });
    }
}

/// Its own component: it runs in a batch of its own.
fn spin(mut q: Query<&mut Spin>, cmds: &mut Commands, time: Res<FixedTime>) {
    for mut s in q.iter_mut() {
        s.a += 0.25;
    }
    cmds.spawn(Mark {
        r: time.tick as f64,
    });
}

/// A component `Combat` reads, written in place after the hooks.
fn regen(mut q: Query<&mut Health>) {
    for mut h in q.iter_mut() {
        h.regen += 1.0;
    }
}

/// A tick's snapshot hash and `Health` values.
type Tick = (u64, Vec<(EntityId, Vec<Token>)>);

#[test]
fn rust_systems_on_any_thread_count_match_the_serial_run() {
    let busy = format!(
        "{SOURCE}\nsystem Busy implements FixedUpdate {{\n    state n = 0\n    \
         action fixed_update(frame: FixedFrame) {{ for i in 0..3000 {{ n = (n + i) % 1000 }} }}\n}}\n"
    );
    let run = |threads: usize| -> Vec<Tick> {
        let mut game = Scheduler::new(vm(module(&busy))).expect("start");
        game.set_threads(threads);
        game.add_systems(Startup, spin_start);
        game.add_systems(FixedUpdate, spin);
        game.add_systems(FixedUpdate, regen);
        game.rebuild_world(Rebuild::Fresh).expect("restarts");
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
    // `regen` wrote what `Combat` then read and kept.
    let (_, last) = serial.last().unwrap();
    assert!(
        last.iter()
            .any(|(_, t)| matches!(t[1], Token::F32(r) if r >= 5.0)),
        "{last:?}"
    );
}

const SIZED: &str = r#"
import viso::game::{FixedUpdate, FixedFrame, Bundle}

@derive(Component)
record Sized { small: I32; count: U32; bits: U64 }

system Counter implements FixedUpdate {
    state ticks = 0

    action fixed_update(frame: FixedFrame) {
        let world = frame.world
        ticks += 1
        if ticks == 1 {
            let a = world.spawn(Bundle::player())
            let half: U64 = 9223372036854775807
            world.set(a, Sized { small: -5, count: 4000000000, bits: half * 2 + 1 })
        } else {
            for (id, s) in world.each::<Sized>() {
                world.set(id, Sized { small: s.small - 1, count: s.count + 1, bits: s.bits - 1 })
            }
        }
    }
}
"#;

#[test]
fn sized_integer_fields_keep_their_ranges() {
    let mut game = Scheduler::new(vm(module(SIZED))).expect("start");
    game.step(3);
    let faults = game.take_faults();
    assert!(faults.is_empty(), "{faults:#?}");
    let store = game.world().store();
    let c = store.component_named("main::Sized").expect("registered");
    let kinds: Vec<FieldKind> = store.layout(c).fields.iter().map(|f| f.kind).collect();
    assert_eq!(kinds, [FieldKind::I32, FieldKind::U32, FieldKind::U64]);
    let id = holders(&store, "main::Sized")[0];
    assert_eq!(store.field::<i32>(id, c, 0), Some(-7));
    assert_eq!(store.field::<u32>(id, c, 1), Some(4_000_000_002));
    assert_eq!(store.field::<u64>(id, c, 2), Some(u64::MAX - 2));
}

const MOODS: &str = r#"
import viso::game::{FixedUpdate, FixedFrame, Bundle}

enum Mood { calm; wary; angry; }

@derive(Component)
record Temper { mood: Mood; level: I32 }

system Moods implements FixedUpdate {
    state ticks = 0

    action fixed_update(frame: FixedFrame) {
        let world = frame.world
        ticks += 1
        if ticks == 1 {
            let a = world.spawn(Bundle::player())
            world.set(a, Temper { mood: Mood::calm, level: 0 })
        } else {
            for (id, t) in world.each::<Temper>() {
                let next = match t.mood {
                    Mood::calm => Mood::wary
                    _ => Mood::angry
                }
                world.set(id, Temper { mood: next, level: t.level + 1 })
            }
        }
    }
}
"#;

#[test]
fn a_payload_free_enum_field_holds_its_variant() {
    let mut game = Scheduler::new(vm(module(MOODS))).expect("start");
    game.step(2);
    let faults = game.take_faults();
    assert!(faults.is_empty(), "{faults:#?}");
    let store = game.world().store();
    let c = store.component_named("main::Temper").expect("registered");
    let kinds: Vec<FieldKind> = store.layout(c).fields.iter().map(|f| f.kind).collect();
    assert_eq!(kinds, [FieldKind::U32, FieldKind::I32]);
    let id = holders(&store, "main::Temper")[0];
    assert_eq!(store.field::<u32>(id, c, 0), Some(1), "wary");
    drop(store);
    game.step(2);
    let store = game.world().store();
    assert_eq!(store.field::<u32>(id, c, 0), Some(2), "angry, and stays");
    assert_eq!(store.field::<i32>(id, c, 1), Some(3));
}

const PROPS: &str = r#"
import viso::game::{FixedUpdate, FixedFrame, Bundle}
import viso::game::kit::Model

@derive(Component)
record Look { model: Model; mesh: ModelAsset; scale: F32 }

system Props implements FixedUpdate {
    state ticks = 0

    action fixed_update(frame: FixedFrame) {
        let world = frame.world
        ticks += 1
        if ticks == 1 {
            let a = world.spawn(Bundle::player())
            world.set(a, Look { model: Model::tree, mesh: asset("models/crate.glb"), scale: 1.0f32 })
        } else {
            for (id, l) in world.each::<Look>() {
                let next = match l.model {
                    Model::tree => Model::rock
                    _ => Model::barrel
                }
                world.set(id, Look { model: next, mesh: l.mesh, scale: l.scale * 2.0f32 })
            }
        }
    }
}
"#;

#[test]
fn a_library_enum_field_and_an_asset_field_hold_their_values() {
    let mut game = Scheduler::new(vm(module(PROPS))).expect("start");
    game.step(1);
    let faults = game.take_faults();
    assert!(faults.is_empty(), "{faults:#?}");
    let store = game.world().store();
    let c = store.component_named("main::Look").expect("registered");
    let kinds: Vec<FieldKind> = store.layout(c).fields.iter().map(|f| f.kind).collect();
    assert_eq!(kinds, [FieldKind::U32, FieldKind::Asset, FieldKind::F32]);
    let id = holders(&store, "main::Look")[0];
    let tree = viso_game::kit::Model::Tree as u32;
    assert_eq!(store.field::<u32>(id, c, 0), Some(tree));
    let crate_glb = viso_dsl::assets::ResourceId::of("models/crate.glb");
    assert_eq!(
        store
            .field::<viso_game::storage::AssetId>(id, c, 1)
            .map(|a| a.0),
        Some(crate_glb.0)
    );
    drop(store);
    game.step(2);
    let faults = game.take_faults();
    assert!(faults.is_empty(), "{faults:#?}");
    let store = game.world().store();
    let barrel = viso_game::kit::Model::Barrel as u32;
    assert_eq!(
        store.field::<u32>(id, c, 0),
        Some(barrel),
        "a rock, then a barrel"
    );
    assert_eq!(
        store
            .field::<viso_game::storage::AssetId>(id, c, 1)
            .map(|a| a.0),
        Some(crate_glb.0)
    );
    assert_eq!(store.field::<f32>(id, c, 2), Some(4.0));
}

#[test]
fn an_enum_field_with_a_payload_is_e2201() {
    let errors = errors(&format!(
        "{PRELUDE}enum Shot {{ none; at(I64); }}\n@derive(Component)\nrecord Gun {{ shot: Shot }}\n"
    ));
    assert!(
        errors
            .iter()
            .any(|(c, m)| c == "E2201" && m.contains("`shot` is not")),
        "{errors:?}"
    );
}

/// Two spawns of one bundle but for a float's sign: the row template of the
/// first does not serve the second, whose row holds its own bits.
#[test]
fn a_bundle_like_another_but_for_a_zeros_sign_spawns_its_own_bits() {
    const SIGNED: &str = r#"
import viso::game::{Startup, GameStart, FixedUpdate, FixedFrame, Bundle}
import viso::math::Vec3F32

@derive(Component)
record Lean { by: F32 }

system Spawn implements Startup + FixedUpdate {
    action startup(cx: GameStart) {
        cx.spawn(Bundle::player().at(Vec3F32::new(0.0f32, 1.0f32, 0.0f32)).with(Lean { by: 0.0f32 }))
        cx.spawn(Bundle::player().at(Vec3F32::new(5.0f32, 1.0f32, 0.0f32)).with(Lean { by: -0.0f32 }))
        cx.spawn(Bundle::player().at(Vec3F32::new(9.0f32, 1.0f32, 0.0f32)).with(Lean { by: 0.0f32 }))
    }

    action fixed_update(frame: FixedFrame) {}
}
"#;
    let game = Scheduler::new(vm(module(SIGNED))).expect("start");
    let world = game.world();
    let store = world.store();
    let lean = store.component_named("main::Lean").expect("registered");
    let mut bits: Vec<(f32, u32)> = world
        .entities()
        .into_iter()
        .filter_map(|id| {
            let by = store.field::<f32>(id, lean, 0)?;
            Some((world.position(id)?.x, by.to_bits()))
        })
        .collect();
    bits.sort_by(|a, b| a.0.total_cmp(&b.0));
    let bits: Vec<u32> = bits.into_iter().map(|(_, b)| b).collect();
    assert_eq!(
        bits,
        [0.0f32.to_bits(), (-0.0f32).to_bits(), 0.0f32.to_bits()]
    );
}

/// A record a Rust component shares: a reload changing its fields is
/// refused, as Rust reads its rows by its type's layout; the game runs on
/// as it was.
#[test]
fn a_reload_changing_a_record_a_rust_component_shares_is_refused() {
    let mut game = game();
    game.world().insert_resource(Census::default());
    game.add_systems(PostPhysics, census);
    game.step(2);
    let before = healths(&game);
    let refused = game.reload(vm(module(RETYPED)));
    assert!(
        matches!(&refused, Err(viso_game::GameError::Fault(f)) if f.fault.message.contains("Rust type")),
        "{refused:?}"
    );
    assert_eq!(health_fields(&game), ["hp", "regen", "alive"]);
    assert_eq!(healths(&game), before);
    game.step(2);
    assert!(game.take_faults().is_empty());
    let read = game.world().store().resource::<Census>().unwrap().clone();
    assert!(read.living > 0, "{read:?}");
}

const FEELINGS: &str = r#"
import viso::game::{FixedUpdate, FixedFrame, Bundle}

enum Mood { calm; angry; sleepy }

@derive(Component)
record Feel { mood: Mood; level: I64 }

system Feelings implements FixedUpdate {
    state ticks = 0

    action fixed_update(frame: FixedFrame) {
        let world = frame.world
        ticks += 1
        if ticks == 1 {
            let a = world.spawn(Bundle::player())
            world.set(a, Feel { mood: Mood::angry, level: 1 })
            let b = world.spawn(Bundle::player())
            world.set(b, Feel { mood: Mood::sleepy, level: 2 })
            let c = world.spawn(Bundle::player())
            world.set(c, Feel { mood: Mood::calm, level: 3 })
        }
    }
}
"#;

/// Each `Feel`'s stored mood index and level, in query order.
fn feelings(game: &Scheduler) -> Vec<(u32, i64)> {
    let store = game.world().store();
    let feel = store.component_named("main::Feel").expect("Feel");
    holders(&store, "main::Feel")
        .into_iter()
        .map(|id| {
            (
                store.field::<u32>(id, feel, 0).unwrap(),
                store.field::<i64>(id, feel, 1).unwrap(),
            )
        })
        .collect()
}

/// A reload inserting, reordering and removing variants of an enum a
/// component stores keeps each value's variant by name: a removed one is
/// the first; failing, the reload leaves the indices as they were.
#[test]
fn a_reload_reordering_an_enums_variants_keeps_each_stored_value_by_name() {
    let mut game = Scheduler::new(vm(module(FEELINGS))).expect("start");
    game.step(2);
    // angry, sleepy, calm
    assert_eq!(feelings(&game), [(1, 1), (2, 2), (0, 3)]);
    let reordered = FEELINGS
        .replace(
            "enum Mood { calm; angry; sleepy }",
            "enum Mood { excited; sleepy; angry }",
        )
        .replace("Mood::calm", "Mood::excited");
    // A reload whose smoke tick faults is put back.
    let faulting = reordered.replace(
        "ticks += 1",
        "ticks += 1\n        let z = 0\n        ticks = ticks / z",
    );
    assert!(game.reload(vm(module(&faulting))).is_err());
    assert_eq!(feelings(&game), [(1, 1), (2, 2), (0, 3)]);
    game.reload(vm(module(&reordered))).expect("reloads");
    assert_eq!(feelings(&game), [(2, 1), (1, 2), (0, 3)], "calm is gone");
    // Back, the stored values move again.
    game.reload(vm(module(FEELINGS))).expect("reloads");
    assert_eq!(feelings(&game), [(1, 1), (2, 2), (0, 3)]);
    game.step(1);
    assert!(game.take_faults().is_empty());
}
