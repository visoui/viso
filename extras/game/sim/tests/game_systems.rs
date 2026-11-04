//! Rust systems on the scheduler beside `.vs` systems: their start, their
//! phase, their faults, and the components they write through snapshots,
//! restores, rebuilds and reloads.

use std::rc::Rc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use viso_behavior::{Budget, Module, Vm};
use viso_dsl::frontend::{Origin, compile_file_for};
use viso_dsl::hir::TargetProfile;
use viso_game::ecs::{
    Component, ComponentStore, FieldKind, GlobalTransform, Hierarchy, Moment, Pose, Propagation,
    Query, Token, Transform,
};
use viso_game::{BODY, BODY_COMPONENT, BodyKind, EntityId, SpawnDesc, Tag};
use viso_game::{GameSnapshot, Rebuild, RustSystem, Scheduler, SystemCx, SystemPhase};
use viso_math::{Quat, Vec3};

const SOURCE: &str = r#"
import viso::game::{FixedUpdate, FixedFrame};

system Count implements FixedUpdate {
    state ticks = 0;

    action fixed_update(frame: FixedFrame) {
        ticks += 1;
    }
}
"#;

fn module(source: &str) -> Rc<Module> {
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

const MOVERS: usize = 8;

/// Spawns movers at the start and moves each by its velocity every tick;
/// faults on `fail_at`.
struct Move {
    /// The tick it faults at, `u64::MAX` for never.
    fail_at: AtomicU64,
}

impl Move {
    fn new() -> Arc<Move> {
        Arc::new(Move {
            fail_at: AtomicU64::new(u64::MAX),
        })
    }
}

fn fields() -> &'static [(&'static str, FieldKind)] {
    &[("x", FieldKind::F32), ("y", FieldKind::F32)]
}

impl RustSystem for Move {
    fn name(&self) -> &str {
        "Move"
    }

    fn init(&self, components: &mut ComponentStore) -> Result<(), String> {
        components
            .register("Pos", fields())
            .map_err(|e| e.to_string())?;
        components
            .register("Vel", fields())
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    fn start(&self, cx: &mut SystemCx<'_>) -> Result<(), String> {
        let store = cx.components();
        let (pos, vel) = (
            store.component("Pos").unwrap(),
            store.component("Vel").unwrap(),
        );
        for i in 0..MOVERS {
            let speed = cx.random() as f32;
            cx.commands()
                .spawn(&[
                    (pos, &[Token::F32(i as f32), Token::F32(0.0)]),
                    (vel, &[Token::F32(1.0), Token::F32(speed)]),
                ])
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    fn run(&self, cx: &mut SystemCx<'_>) -> Result<(), String> {
        let store = cx.components();
        let (pos, vel) = (
            store.component("Pos").unwrap(),
            store.component("Vel").unwrap(),
        );
        let (px, py) = (
            store.field::<f32>(pos, "x").unwrap(),
            store.field::<f32>(pos, "y").unwrap(),
        );
        let (vx, vy) = (
            store.field::<f32>(vel, "x").unwrap(),
            store.field::<f32>(vel, "y").unwrap(),
        );
        let mut query = Query::new(&[pos, vel], &[]);
        for chunk in query.chunks(store) {
            let (ids, dx, dy) = (
                chunk.entities(),
                chunk.get(vx).unwrap(),
                chunk.get(vy).unwrap(),
            );
            for row in 0..chunk.len() {
                cx.commands().add(ids[row], px, dx[row]);
                cx.commands().add(ids[row], py, dy[row]);
            }
        }
        if self.fail_at.load(Ordering::Relaxed) == cx.tick() {
            return Err("asked to fail".to_owned());
        }
        Ok(())
    }
}

/// The movers' `x`, summed.
fn sum_x(game: &Scheduler) -> f32 {
    let store = game.world().components();
    let pos = store.component("Pos").unwrap();
    let x = store.field::<f32>(pos, "x").unwrap();
    let mut query = Query::new(&[pos], &[]);
    query
        .chunks(&store)
        .flat_map(|c| c.get(x).unwrap().iter().copied())
        .sum()
}

fn base_x() -> f32 {
    (0..MOVERS).map(|i| i as f32).sum()
}

#[test]
fn a_rust_system_starts_and_runs_every_tick_beside_the_module() {
    let mut game = game();
    let build = game.build();
    game.add_system(Move::new()).expect("added");
    assert_ne!(game.build(), build, "the build hash takes the Rust system");
    assert_eq!(game.world().components().len(), MOVERS);
    assert_eq!(sum_x(&game), base_x());
    game.step(5);
    assert_eq!(sum_x(&game), base_x() + 5.0 * MOVERS as f32);
    assert!(game.faults().is_empty());
}

#[test]
fn a_fault_discards_the_rust_systems_writes_of_its_tick() {
    let mut game = game();
    let mover = Move::new();
    mover.fail_at.store(2, Ordering::Relaxed);
    game.add_system(mover).expect("added");
    game.step(4);
    // Ticks 0, 1 and 3 moved; tick 2 faulted.
    assert_eq!(sum_x(&game), base_x() + 3.0 * MOVERS as f32);
    let faults = game.take_faults();
    assert_eq!(faults.len(), 1);
    assert_eq!(faults[0].tick, 2);
    assert_eq!(faults[0].system, game.vm().module().systems().len());
    assert!(faults[0].fault.message.contains("`Move`"));
}

#[test]
fn a_failed_registration_adds_nothing() {
    struct Clash;
    impl RustSystem for Clash {
        fn name(&self) -> &str {
            "Clash"
        }
        fn init(&self, components: &mut ComponentStore) -> Result<(), String> {
            components
                .register("Pos", &[("x", FieldKind::I64)])
                .map(|_| ())
                .map_err(|e| e.to_string())
        }
        fn run(&self, _: &mut SystemCx<'_>) -> Result<(), String> {
            Ok(())
        }
    }
    let mut game = game();
    game.add_system(Move::new()).expect("added");
    let build = game.build();
    let fault = game.add_system(Arc::new(Clash)).expect_err("conflicts");
    assert!(fault.fault.message.contains("Pos"));
    assert_eq!(game.rust_systems().len(), 1);
    assert_eq!(game.build(), build);
    assert_eq!(game.world().components().len(), MOVERS);
}

#[test]
fn components_restore_with_a_snapshot_and_rerun_tick_for_tick() {
    let mut game = game();
    game.add_system(Move::new()).expect("added");
    game.step(3);
    let snapshot = game.snapshot();
    assert_eq!(snapshot.components().len(), MOVERS);
    game.step(4);
    let (after, hash) = (sum_x(&game), game.snapshot().hash());
    game.restore(&snapshot);
    assert_eq!(sum_x(&game), base_x() + 3.0 * MOVERS as f32);
    game.step(4);
    assert_eq!(sum_x(&game), after);
    assert_eq!(game.snapshot().hash(), hash);
    // The blob carries them.
    let back = GameSnapshot::decode(&snapshot.encode()).expect("decodes");
    assert_eq!(back, snapshot);
    assert_eq!(back.hash(), snapshot.hash());
}

#[test]
fn a_game_without_systems_holds_only_its_bodies() {
    let game = game();
    let snapshot = game.snapshot();
    let store = snapshot.components();
    assert_eq!(store.component(BODY_COMPONENT), Some(BODY));
    assert_eq!(store.len(), game.world().entities().len());
    let back = GameSnapshot::decode(&snapshot.encode()).expect("decodes");
    assert_eq!(back, snapshot);
}

#[test]
fn a_rebuild_starts_the_components_over_and_a_reload_keeps_them() {
    let mut game = game();
    game.add_system(Move::new()).expect("added");
    game.step(3);
    game.reload(vm(module(SOURCE))).expect("reloads");
    assert_eq!(sum_x(&game), base_x() + 3.0 * MOVERS as f32);
    game.step(1);
    assert_eq!(sum_x(&game), base_x() + 4.0 * MOVERS as f32);
    game.rebuild_world(Rebuild::Fresh).expect("rebuilds");
    assert_eq!(game.world().components().len(), MOVERS);
    assert_eq!(sum_x(&game), base_x());
    let build = game.build();
    game.rebuild(vm(module(SOURCE)), Rebuild::Fresh)
        .expect("rebuilds");
    assert_eq!(game.build(), build, "the shadow runs the Rust systems too");
    assert_eq!(sum_x(&game), base_x());
    game.step(2);
    assert_eq!(sum_x(&game), base_x() + 2.0 * MOVERS as f32);
}

#[test]
fn a_physics_phase_rust_system_runs_without_physics_hooks() {
    struct Post(Arc<AtomicU32>);
    impl RustSystem for Post {
        fn name(&self) -> &str {
            "Post"
        }
        fn phase(&self) -> SystemPhase {
            SystemPhase::PostPhysics
        }
        fn run(&self, _: &mut SystemCx<'_>) -> Result<(), String> {
            self.0.fetch_add(1, Ordering::Relaxed);
            Ok(())
        }
    }
    let runs = Arc::new(AtomicU32::new(0));
    let mut game = game();
    game.add_system(Arc::new(Post(runs.clone())))
        .expect("added");
    game.step(3);
    assert_eq!(runs.load(Ordering::Relaxed), 3);
}

/// Sends `Ping { tick }` at its phase every tick.
struct Ping(SystemPhase);

impl RustSystem for Ping {
    fn name(&self) -> &str {
        "Ping"
    }
    fn phase(&self) -> SystemPhase {
        self.0
    }
    fn init(&self, components: &mut ComponentStore) -> Result<(), String> {
        components
            .register_event("Ping", &[("tick", FieldKind::I64)])
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
    fn start(&self, cx: &mut SystemCx<'_>) -> Result<(), String> {
        let ping = cx.components().event("Ping").unwrap();
        cx.commands()
            .emit(ping, &[Token::I64(-1)])
            .map_err(|e| e.to_string())
    }
    fn run(&self, cx: &mut SystemCx<'_>) -> Result<(), String> {
        let ping = cx.components().event("Ping").unwrap();
        let tick = cx.tick() as i64;
        cx.commands()
            .emit(ping, &[Token::I64(tick)])
            .map_err(|e| e.to_string())
    }
}

/// Records the `Ping`s it reads, by tick read.
struct Listen(SystemPhase, Arc<Mutex<Vec<(u64, i64)>>>);

impl RustSystem for Listen {
    fn name(&self) -> &str {
        "Listen"
    }
    fn phase(&self) -> SystemPhase {
        self.0
    }
    fn run(&self, cx: &mut SystemCx<'_>) -> Result<(), String> {
        let ping = cx.components().event("Ping").unwrap();
        let tick = cx.tick();
        for value in cx.events(ping) {
            let [Token::I64(sent)] = *value else {
                return Err("not a ping".to_owned());
            };
            self.1.lock().unwrap().push((tick, sent));
        }
        Ok(())
    }
}

#[test]
fn every_reader_reads_each_event_once_whatever_the_phases() {
    use SystemPhase::{Fixed, PostPhysics, PrePhysics};
    for (send, read) in [
        (Fixed, PostPhysics),
        (PostPhysics, Fixed),
        (PrePhysics, PrePhysics),
    ] {
        let mut game = game();
        let seen = Arc::new(Mutex::new(Vec::new()));
        game.add_system(Arc::new(Ping(send))).expect("added");
        game.add_system(Arc::new(Listen(read, seen.clone())))
            .expect("added");
        game.step(4);
        let sent: Vec<i64> = seen.lock().unwrap().iter().map(|s| s.1).collect();
        // Each ping once, in order; the last one waits for tick 4 when the
        // reader runs at or before the sender.
        let expected: Vec<i64> = if read.point() > send.point() {
            (-1..4).collect()
        } else {
            (-1..3).collect()
        };
        assert_eq!(sent, expected, "{send:?} -> {read:?}");
        assert!(game.faults().is_empty());
    }
}

#[test]
fn events_restore_with_a_snapshot() {
    let mut game = game();
    let seen = Arc::new(Mutex::new(Vec::new()));
    game.add_system(Arc::new(Ping(SystemPhase::PostPhysics)))
        .expect("added");
    game.add_system(Arc::new(Listen(SystemPhase::Fixed, seen.clone())))
        .expect("added");
    game.step(2);
    let snapshot = game.snapshot();
    game.step(2);
    let after: Vec<_> = seen.lock().unwrap()[..].to_vec();
    game.restore(&snapshot);
    seen.lock().unwrap().truncate(2);
    game.step(2);
    assert_eq!(*seen.lock().unwrap(), after);
    let back = GameSnapshot::decode(&snapshot.encode()).expect("decodes");
    assert_eq!(back, snapshot);
}

/// Spawns a parent at x = 1 turning about y, and a child 2 along x from it,
/// then a grandchild; moves the parent along z each tick.
struct Arm;

impl RustSystem for Arm {
    fn name(&self) -> &str {
        "Arm"
    }
    fn init(&self, components: &mut ComponentStore) -> Result<(), String> {
        Hierarchy::register(components)
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
    fn start(&self, cx: &mut SystemCx<'_>) -> Result<(), String> {
        let h = Hierarchy::find(cx.components()).unwrap();
        let turn = Pose {
            rotation: Quat::from_axis_angle(Vec3::new(0.0, 1.0, 0.0), std::f32::consts::FRAC_PI_2),
            scale: 2.0,
            ..Pose::at(Vec3::new(1.0, 0.0, 0.0))
        };
        let w = cx.commands();
        let mut tokens = Vec::new();
        let mut spawn =
            |w: &mut viso_game::ecs::Writer<'_>, pose: Pose, parent: Option<EntityId>| {
                tokens.clear();
                Transform(pose).write(&mut tokens);
                let local = tokens.clone();
                tokens.clear();
                GlobalTransform::default().write(&mut tokens);
                let mut parts = vec![(h.transform, &local[..]), (h.global, &tokens[..])];
                let up = parent.map(|p| [Token::Entity(p)]);
                if let Some(up) = &up {
                    parts.push((h.parent, &up[..]));
                }
                w.spawn(&parts).unwrap()
            };
        let root = spawn(w, turn, None);
        let child = spawn(w, Pose::at(Vec3::new(2.0, 0.0, 0.0)), Some(root));
        // Spawned before its parent's commit lands, named by its reserved id.
        spawn(w, Pose::at(Vec3::new(1.0, 0.0, 0.0)), Some(child));
        Ok(())
    }
    fn run(&self, cx: &mut SystemCx<'_>) -> Result<(), String> {
        let h = Hierarchy::find(cx.components()).unwrap();
        let z = cx.components().field::<f32>(h.transform, "z").unwrap();
        let root = EntityId::new(0, 0);
        cx.commands().add(root, z, 1.0);
        Ok(())
    }
}

fn global(game: &Scheduler, slot: u32) -> Vec3 {
    let store = game.world().components();
    let h = Hierarchy::find(&store).unwrap();
    store
        .get_type::<GlobalTransform>(EntityId::new(slot, 0), h.global)
        .unwrap()
        .0
        .translation
}

fn near(a: Vec3, b: Vec3) -> bool {
    (a - b).length() < 1e-5
}

#[test]
fn global_transforms_propagate_parents_first_once_a_tick() {
    let mut game = game();
    game.add_system(Arc::new(Arm)).expect("added");
    // The quarter turn about y maps +x to -z; the scale doubles the offsets.
    assert!(near(global(&game, 0), Vec3::new(1.0, 0.0, 0.0)));
    assert!(
        near(global(&game, 1), Vec3::new(1.0, 0.0, -4.0)),
        "{:?}",
        global(&game, 1)
    );
    assert!(
        near(global(&game, 2), Vec3::new(1.0, 0.0, -6.0)),
        "{:?}",
        global(&game, 2)
    );
    game.step(3);
    assert!(
        near(global(&game, 2), Vec3::new(1.0, 0.0, -3.0)),
        "{:?}",
        global(&game, 2)
    );
    let snapshot = game.snapshot();
    game.step(1);
    assert_ne!(game.snapshot().hash(), snapshot.hash());
    game.restore(&snapshot);
    assert!(near(global(&game, 2), Vec3::new(1.0, 0.0, -3.0)));
}

#[test]
fn a_dead_parent_or_a_cycle_makes_a_root() {
    let mut store = ComponentStore::new();
    let h = Hierarchy::register(&mut store).unwrap();
    let mut commands = viso_game::ecs::Commands::new();
    let pose = |x: f32| {
        let mut t = Vec::new();
        Transform(Pose::at(Vec3::new(x, 0.0, 0.0))).write(&mut t);
        t
    };
    let g = {
        let mut t = Vec::new();
        GlobalTransform::default().write(&mut t);
        t
    };
    let (a, b) = (EntityId::new(0, 0), EntityId::new(1, 0));
    {
        let mut w = commands.writer(&store, 0);
        let (pa, pb) = (pose(1.0), pose(10.0));
        let (to_b, to_a) = ([Token::Entity(b)], [Token::Entity(a)]);
        w.spawn(&[(h.transform, &pa), (h.global, &g), (h.parent, &to_b)])
            .unwrap();
        w.spawn(&[(h.transform, &pb), (h.global, &g), (h.parent, &to_a)])
            .unwrap();
    }
    store.commit(&mut commands, Moment::default());
    let mut p = Propagation::default();
    assert!(store.propagate(&h, &mut p, 0));
    let x = |store: &ComponentStore, id| {
        store
            .get_type::<GlobalTransform>(id, h.global)
            .unwrap()
            .0
            .translation
            .x
    };
    // The walk starts at `a` and climbs to `b`, whose parent closes the
    // cycle: `b` is the root.
    assert_eq!((x(&store, a), x(&store, b)), (11.0, 10.0));
    assert!(!store.propagate(&h, &mut p, 0), "nothing changes twice");
    {
        let mut w = commands.writer(&store, 0);
        w.despawn(b);
    }
    store.commit(&mut commands, Moment::new(1, 0));
    assert!(store.propagate(&h, &mut p, 1));
    assert_eq!(x(&store, a), 1.0);
    assert_eq!(store.changed_at(a, h.global), Some(1));
}

/// One of several systems each moving its own swarm: it spawns, despawns,
/// links new entities to ones spawned the same tick, draws random numbers
/// and sends events, so its result depends on every part a parallel run
/// must keep serial.
struct Swarm(usize);

impl Swarm {
    fn names(&self) -> (String, String) {
        (format!("Swarm{}", self.0), format!("Born{}", self.0))
    }
}

impl RustSystem for Swarm {
    fn name(&self) -> &str {
        ["S0", "S1", "S2", "S3", "S4", "S5"][self.0]
    }
    fn init(&self, components: &mut ComponentStore) -> Result<(), String> {
        let (swarm, born) = self.names();
        let fields = [
            ("x", FieldKind::F32),
            ("v", FieldKind::F32),
            ("link", FieldKind::Entity),
        ];
        components
            .register(&swarm, &fields)
            .map_err(|e| e.to_string())?;
        components
            .register_event(&born, &[("who", FieldKind::Entity)])
            .map_err(|e| e.to_string())?;
        Ok(())
    }
    fn start(&self, cx: &mut SystemCx<'_>) -> Result<(), String> {
        let swarm = cx.components().component(&self.names().0).unwrap();
        let mut last = EntityId::default();
        for _ in 0..50 {
            let v = cx.random() as f32;
            last = cx
                .commands()
                .spawn(&[(
                    swarm,
                    &[Token::F32(0.0), Token::F32(v), Token::Entity(last)],
                )])
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }
    fn run(&self, cx: &mut SystemCx<'_>) -> Result<(), String> {
        let (swarm_name, born_name) = self.names();
        let store = cx.components();
        let swarm = store.component(&swarm_name).unwrap();
        let born = store.event(&born_name).unwrap();
        let x = store.field::<f32>(swarm, "x").unwrap();
        let v = store.field::<f32>(swarm, "v").unwrap();
        let mut query = Query::new(&[swarm], &[]);
        let mut members = Vec::new();
        for chunk in query.chunks(store) {
            let (ids, vs) = (chunk.entities(), chunk.get(v).unwrap());
            for row in 0..chunk.len() {
                cx.commands().add(ids[row], x, vs[row]);
                members.push(ids[row]);
            }
        }
        let doomed = cx.random_range(0, members.len() as i64)? as usize;
        cx.commands().despawn(members[doomed]);
        let v0 = cx.random() as f32;
        let a = cx
            .commands()
            .spawn(&[(
                swarm,
                &[Token::F32(0.0), Token::F32(v0), Token::Entity(members[0])],
            )])
            .map_err(|e| e.to_string())?;
        let b = cx
            .commands()
            .spawn(&[(swarm, &[Token::F32(1.0), Token::F32(-v0), Token::Entity(a)])])
            .map_err(|e| e.to_string())?;
        cx.commands()
            .emit(born, &[Token::Entity(b)])
            .map_err(|e| e.to_string())?;
        Ok(())
    }
}

#[test]
fn parallel_rust_systems_match_the_serial_run_bit_for_bit() {
    let run = |threads: usize| -> Vec<u64> {
        let mut game = game();
        game.set_threads(threads);
        for k in 0..6 {
            game.add_system(Arc::new(Swarm(k))).expect("added");
        }
        (0..20)
            .map(|_| {
                game.step(1);
                assert!(game.faults().is_empty());
                game.snapshot().hash()
            })
            .collect()
    };
    let serial = run(1);
    assert_eq!(run(4), serial);
    assert_eq!(run(3), serial);
    assert_eq!(run(8), serial);
}

/// What the readers saw: the reader and the sum it read.
type Seen = Arc<Mutex<Vec<(usize, f32)>>>;

/// Moves `P{k}` by its velocity in place; with `read_other`, reads the
/// position of swarm `k - 1` too, declaring it or not.
struct InPlace {
    k: usize,
    read_other: Option<bool>,
    seen: Arc<Mutex<Vec<(usize, f32)>>>,
}

impl RustSystem for InPlace {
    fn name(&self) -> &str {
        ["P0", "P1", "P2", "P3"][self.k]
    }
    fn init(&self, components: &mut ComponentStore) -> Result<(), String> {
        let fields = [("x", FieldKind::F32), ("v", FieldKind::F32)];
        components
            .register(&format!("P{}", self.k), &fields)
            .map_err(|e| e.to_string())?;
        Ok(())
    }
    fn access(&self, components: &ComponentStore) -> viso_game::ecs::Access {
        let mine = components.component(&format!("P{}", self.k)).unwrap();
        let access = viso_game::ecs::Access::new().write(mine);
        match (self.read_other, self.k.checked_sub(1)) {
            (Some(true), Some(o)) => access.read(components.component(&format!("P{o}")).unwrap()),
            _ => access,
        }
    }
    fn start(&self, cx: &mut SystemCx<'_>) -> Result<(), String> {
        let mine = cx.components().component(&format!("P{}", self.k)).unwrap();
        for i in 0..100 {
            let v = cx.random() as f32 + i as f32;
            cx.commands()
                .spawn(&[(mine, &[Token::F32(0.0), Token::F32(v)])])
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }
    fn run(&self, cx: &mut SystemCx<'_>) -> Result<(), String> {
        let store = cx.components();
        let mine = store.component(&format!("P{}", self.k)).unwrap();
        let (x, v) = (
            store.field::<f32>(mine, "x").unwrap(),
            store.field::<f32>(mine, "v").unwrap(),
        );
        let mut query = Query::new(&[mine], &[]);
        for chunk in query.chunks(store) {
            let [xs, vs] = cx.write_n(&chunk, [x, v]).ok_or("not lent")?;
            for (x, v) in xs.iter_mut().zip(vs.iter()) {
                *x += *v;
            }
        }
        if let (Some(_), Some(o)) = (self.read_other, self.k.checked_sub(1)) {
            let other = store.component(&format!("P{o}")).unwrap();
            let ox = store.field::<f32>(other, "x").unwrap();
            let mut query = Query::new(&[other], &[]);
            for chunk in query.chunks(store) {
                let xs = chunk.get(ox).ok_or("the other swarm is lent")?;
                self.seen.lock().unwrap().push((self.k, xs.iter().sum()));
            }
        }
        Ok(())
    }
}

fn in_place_game(threads: usize, read_other: Option<bool>) -> (Scheduler, Seen) {
    let mut game = game();
    game.set_threads(threads);
    let seen = Arc::new(Mutex::new(Vec::new()));
    for k in 0..4 {
        game.add_system(Arc::new(InPlace {
            k,
            read_other,
            seen: seen.clone(),
        }))
        .expect("added");
    }
    (game, seen)
}

#[test]
fn in_place_writes_land_and_match_across_threads() {
    let hashes = |threads| {
        let (mut game, _) = in_place_game(threads, None);
        (0..5)
            .map(|_| {
                game.step(1);
                assert!(game.faults().is_empty(), "{:?}", game.faults());
                game.snapshot().hash()
            })
            .collect::<Vec<_>>()
    };
    let serial = hashes(1);
    assert_eq!(hashes(4), serial);
    let (mut game, _) = in_place_game(1, None);
    game.step(3);
    let store = game.world().components();
    let p0 = store.component("P0").unwrap();
    let (x, v) = (
        store.field::<f32>(p0, "x").unwrap(),
        store.field::<f32>(p0, "v").unwrap(),
    );
    let mut query = Query::new(&[p0], &[]);
    for chunk in query.chunks(&store) {
        let (xs, vs) = (chunk.get(x).unwrap(), chunk.get(v).unwrap());
        assert!(xs.iter().zip(vs).all(|(x, v)| *x == 3.0 * v));
        assert!(chunk.changed_since(p0, 2).count() == chunk.len());
    }
}

#[test]
fn a_declared_reader_waits_for_the_writer_and_an_undeclared_one_finds_nothing() {
    let (mut game, seen) = in_place_game(4, Some(true));
    game.step(2);
    assert!(game.faults().is_empty(), "{:?}", game.faults());
    // Each reader ran after the writer it reads: it saw this tick's moves.
    let serial = {
        let (mut g, s) = in_place_game(1, Some(true));
        g.step(2);
        s.lock().unwrap().clone()
    };
    assert_eq!(*seen.lock().unwrap(), serial);
    let (mut game, _) = in_place_game(4, Some(false));
    game.step(1);
    // Undeclared, P1..P3 run beside the writer of what they read.
    assert_eq!(game.take_faults().len(), 3);
}

/// Spawns `HERD` tagged bodies holding a `Herd{k}` component at its start;
/// each tick walks every body tagged `k` and teleports the one it holds
/// whose `x` passed [`EDGE`] back; faults on `fail_at`.
struct Herder {
    k: usize,
    fail_at: u64,
}

const HERD: usize = 6;
/// Where a herd's walk ends: the last body of a herd starts past it.
const EDGE: f32 = 14.0;

impl Herder {
    fn component(&self) -> String {
        format!("Herd{}", self.k)
    }
}

impl RustSystem for Herder {
    fn name(&self) -> &str {
        ["H0", "H1", "H2", "H3"][self.k]
    }
    fn init(&self, components: &mut ComponentStore) -> Result<(), String> {
        components
            .register(&self.component(), &[("speed", FieldKind::F32)])
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
    fn start(&self, cx: &mut SystemCx<'_>) -> Result<(), String> {
        let herd = cx.components().component(&self.component()).unwrap();
        for i in 0..HERD {
            let at = Vec3::new(i as f32 * 3.0, 0.5, self.k as f32 * 3.0);
            let desc = SpawnDesc::new(BodyKind::Character, Vec3::splat(1.0))
                .at(at)
                .tag(Tag(self.k as u32));
            let id = cx.spawn_body(desc)?;
            let speed = 1.0 + cx.random() as f32;
            cx.commands()
                .insert(id, herd, &[Token::F32(speed)])
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }
    fn run(&self, cx: &mut SystemCx<'_>) -> Result<(), String> {
        let bodies = cx.bodies();
        let store = cx.components();
        let herd = store.component(&self.component()).unwrap();
        let speed = store.field::<f32>(herd, "speed").unwrap();
        let mut query = Query::new(&[herd, BODY], &[]);
        for chunk in query.chunks(store) {
            for (&id, &s) in chunk.entities().iter().zip(chunk.get(speed).unwrap()) {
                assert!(bodies.has_tag(id, Tag(self.k as u32)));
                assert_eq!(bodies.kind(id), Some(BodyKind::Character));
                assert_eq!(bodies.half_extents(id), Some([0.5; 3]));
                let [x, y, z] = bodies.position(id).unwrap();
                if x > EDGE {
                    cx.teleport(id, [0.0, y, z]);
                } else {
                    cx.walk(id, s, 0.0);
                }
            }
        }
        if cx.tick() == self.fail_at {
            return Err("asked to fail".to_owned());
        }
        Ok(())
    }
}

/// The bodies' positions, in allocation order.
fn positions(game: &Scheduler) -> Vec<(EntityId, Vec3)> {
    let world = game.world();
    world
        .entities()
        .into_iter()
        .map(|id| (id, world.position(id).unwrap()))
        .collect()
}

#[test]
fn rust_systems_spawn_read_and_move_bodies_by_their_entity_ids() {
    let run = |threads: usize, fail_at: u64| {
        let mut game = game();
        game.set_threads(threads);
        let before = game.world().entities().len();
        for k in 0..4 {
            game.add_system(Arc::new(Herder { k, fail_at }))
                .expect("added");
        }
        // Each spawned body is an entity holding its herd component.
        assert_eq!(game.world().entities().len(), before + 4 * HERD);
        let hashes: Vec<u64> = (0..30)
            .map(|_| {
                game.step(1);
                game.snapshot().hash()
            })
            .collect();
        (game, hashes)
    };
    let (game, serial) = run(1, u64::MAX);
    assert!(game.faults().is_empty());
    let moved = positions(&game);
    let herd0 = moved
        .iter()
        .filter(|(_, at)| at.z == 0.0)
        .map(|(_, at)| at.x)
        .collect::<Vec<_>>();
    assert_eq!(herd0.len(), HERD);
    assert!(herd0.iter().all(|&x| x > 0.0 && x <= EDGE), "{herd0:?}");
    // The first walked from the origin, the last went back there at once.
    assert_eq!(herd0.iter().filter(|&&x| x < 3.0).count(), 2, "{herd0:?}");
    let (_, parallel) = run(4, u64::MAX);
    assert_eq!(parallel, serial);
    // A faulting tick discards its body commands with its components'.
    let (mut faulty, _) = run(1, 7);
    assert_eq!(faulty.take_faults().len(), 4);
    assert_ne!(positions(&faulty), moved);
}
