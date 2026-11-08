//! Rust systems on the scheduler beside `.vs` systems: their phases, their
//! faults, the hierarchy, and the components they write through snapshots,
//! restores, rebuilds and reloads.

use std::rc::Rc;

use viso_behavior::{Budget, Module, Vm};
use viso_dsl::frontend::{Origin, compile_file_for};
use viso_dsl::hir::TargetProfile;
use viso_game::schedule::{
    EventWriter, Events, FixedUpdate, Physics, PostPhysics, Query, Res, ResMut, Startup,
    SystemError, With,
};
use viso_game::storage::{Commands, Resource};
use viso_game::{
    BodyKind, Character, EntityId, FixedTime, GlobalTransform, Parent, Rebuild, Scheduler, Tag,
    Tags, Transform,
};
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

viso_game::component! {
    "test::Mover",
    /// A Rust system's own component.
    pub struct Mover { pub x: f32, pub speed: f32 }
}

const MOVERS: usize = 8;

fn spawn_movers(cmds: &mut Commands) {
    for i in 0..MOVERS {
        cmds.spawn(Mover {
            x: 0.0,
            speed: 1.0 + i as f32,
        });
    }
}

fn move_all(mut q: Query<&mut Mover>, time: Res<FixedTime>) {
    for mut m in q.iter_mut() {
        m.x += m.speed * time.dt as f32;
    }
}

fn sum_x(game: &Scheduler) -> f32 {
    let mut sum = 0.0;
    game.world().store().each::<Mover>(|_, m| sum += m.x);
    sum
}

/// A game whose Rust systems spawn the movers at its start and move them
/// every tick.
fn movers() -> Scheduler {
    let mut game = game();
    game.add_systems(Startup, spawn_movers);
    game.add_systems(FixedUpdate, move_all);
    game.rebuild_world(Rebuild::Fresh).expect("restarts");
    game
}

#[test]
fn a_rust_system_starts_and_runs_every_tick_after_the_module() {
    let mut game = movers();
    assert_eq!(game.world().store().len(), MOVERS);
    assert_eq!(sum_x(&game), 0.0);
    game.step(60);
    assert!(game.faults().is_empty(), "{:?}", game.faults());
    let total: f32 = (0..MOVERS).map(|i| 1.0 + i as f32).sum();
    assert!((sum_x(&game) - total).abs() < 1e-3, "{}", sum_x(&game));
}

fn fails(mut q: Query<&mut Mover>, time: Res<FixedTime>) -> Result<(), SystemError> {
    for mut m in q.iter_mut() {
        m.x = -1.0;
    }
    match time.tick {
        3 => Err("asked to fail".into()),
        _ => Ok(()),
    }
}

#[test]
fn a_fault_is_recorded_and_keeps_what_the_system_did() {
    let mut game = movers();
    game.add_systems(PostPhysics, fails);
    game.step(5);
    let faults = game.take_faults();
    assert_eq!(faults.len(), 1);
    assert_eq!(faults[0].tick, 3);
    assert!(faults[0].fault.message.contains("asked to fail"));
    assert_eq!(sum_x(&game), -(MOVERS as f32));
}

#[test]
fn components_restore_with_a_snapshot_and_rerun_tick_for_tick() {
    let mut game = movers();
    game.step(10);
    let snapshot = game.snapshot();
    game.step(10);
    let (x, hash) = (sum_x(&game), game.snapshot().hash());
    game.restore(&snapshot);
    assert_ne!(sum_x(&game), x);
    game.step(10);
    assert_eq!(sum_x(&game).to_bits(), x.to_bits());
    assert_eq!(game.snapshot().hash(), hash);
    let decoded = viso_game::GameSnapshot::decode(&snapshot.encode()).expect("decodes");
    game.restore(&decoded);
    game.step(10);
    assert_eq!(game.snapshot().hash(), hash);
}

#[test]
fn a_rebuild_starts_the_components_over_and_a_reload_keeps_them() {
    let mut game = movers();
    game.step(10);
    let x = sum_x(&game);
    game.reload(vm(module(SOURCE))).expect("reloads");
    assert_eq!(sum_x(&game), x);
    game.rebuild_world(Rebuild::Fresh).expect("rebuilds");
    assert_eq!(sum_x(&game), 0.0);
    assert_eq!(game.world().store().len(), MOVERS);
}

#[derive(Debug, Clone, Default, PartialEq)]
struct Seen(Vec<(u64, i64)>);

impl Resource for Seen {
    const NAME: &'static str = "test::Seen";
}

viso_game::component! {
    "test::Ping",
    /// An event a Rust system sends.
    pub struct Ping { pub n: i64 }
}

fn ping(mut out: EventWriter<Ping>, time: Res<FixedTime>) {
    out.send(Ping {
        n: time.tick as i64,
    });
}

fn listen(pings: Events<Ping>, time: Res<FixedTime>, mut seen: ResMut<Seen>) {
    for p in pings.iter() {
        seen.0.push((time.tick, p.n));
    }
}

#[test]
fn every_reader_reads_each_event_once_whatever_the_phases() {
    // A reader in an earlier phase reads the next tick.
    for (send_late, read_late) in [(false, true), (true, false)] {
        let mut game = game();
        game.world().insert_resource(Seen::default());
        match send_late {
            true => game.add_systems(PostPhysics, ping),
            false => game.add_systems(FixedUpdate, ping),
        }
        match read_late {
            true => game.add_systems(PostPhysics, listen),
            false => game.add_systems(FixedUpdate, listen),
        }
        game.step(5);
        assert!(game.faults().is_empty(), "{:?}", game.faults());
        let seen = game.world().store().resource::<Seen>().unwrap().0.clone();
        let ns: Vec<i64> = seen.iter().map(|s| s.1).collect();
        match (send_late, read_late) {
            (false, true) => assert_eq!(ns, [0, 1, 2, 3, 4]),
            _ => assert_eq!(ns, [0, 1, 2, 3]),
        }
    }
}

#[test]
fn a_physics_phase_rust_system_runs_without_physics_hooks() {
    let mut game = movers();
    game.world().insert_resource(Seen::default());
    game.add_systems(Physics, ping);
    game.add_systems(PostPhysics, listen);
    game.step(3);
    let seen = game.world().store().resource::<Seen>().unwrap().0.clone();
    assert_eq!(seen, [(0, 0), (1, 1), (2, 2)]);
}

/// Spawns a parent at x = 1 turned a quarter about y and scaled twice, a
/// child 2 along x from it and a grandchild 1 along x from that.
fn arm(cmds: &mut Commands) {
    let pose = |at: Vec3| Transform::at(at);
    let global = GlobalTransform {
        at: Vec3::ZERO,
        rot: Quat::IDENTITY,
        scale: 1.0,
    };
    let mut root = pose(Vec3::new(1.0, 0.0, 0.0));
    root.rot =
        viso_behavior::native::axis_angle(Vec3::new(0.0, 1.0, 0.0), core::f32::consts::FRAC_PI_2);
    root.scale = 2.0;
    let root = cmds.spawn((root, global));
    let child = cmds.spawn((
        pose(Vec3::new(2.0, 0.0, 0.0)),
        global,
        Parent { entity: root },
    ));
    cmds.spawn((
        pose(Vec3::new(1.0, 0.0, 0.0)),
        global,
        Parent { entity: child },
    ));
}

fn lift(mut q: Query<&mut Transform, viso_game::schedule::Without<Parent>>) {
    for mut t in q.iter_mut() {
        t.at.z += 1.0;
    }
}

fn global(game: &Scheduler, slot: u32) -> Vec3 {
    let store = game.world().store();
    let mut out = None;
    store.each::<GlobalTransform>(|id, g| {
        if id.index() == slot {
            out = Some(g.at);
        }
    });
    out.expect("a global pose")
}

fn near(a: Vec3, b: Vec3) -> bool {
    (a - b).length() < 1e-5
}

#[test]
fn global_transforms_propagate_parents_first() {
    let mut game = game();
    game.add_systems(Startup, arm);
    game.add_systems(FixedUpdate, lift);
    game.rebuild_world(Rebuild::Fresh).expect("restarts");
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

fn cycle(cmds: &mut Commands) {
    let (a, b) = (EntityId::new(0, 0), EntityId::new(1, 0));
    let global = GlobalTransform {
        at: Vec3::ZERO,
        rot: Quat::IDENTITY,
        scale: 1.0,
    };
    cmds.spawn((
        Transform::at(Vec3::new(1.0, 0.0, 0.0)),
        global,
        Parent { entity: b },
    ));
    cmds.spawn((
        Transform::at(Vec3::new(10.0, 0.0, 0.0)),
        global,
        Parent { entity: a },
    ));
}

fn cut(cmds: &mut Commands, time: Res<FixedTime>) {
    if time.tick == 0 {
        cmds.despawn(EntityId::new(1, 0));
    }
}

#[test]
fn a_dead_parent_or_a_cycle_makes_a_root() {
    let mut game = game();
    game.add_systems(Startup, cycle);
    game.rebuild_world(Rebuild::Fresh).expect("restarts");
    // The walk starts at `a` and climbs to `b`, whose parent closes the
    // cycle: `b` is the root.
    assert_eq!((global(&game, 0).x, global(&game, 1).x), (11.0, 10.0));
    game.add_systems(FixedUpdate, cut);
    game.step(1);
    assert_eq!(global(&game, 0).x, 1.0);
}

/// Walks every character tagged `k` and teleports back the one past
/// [`EDGE`]: in place, through the `Character` and `Transform` components.
const HERD: usize = 6;
const EDGE: f32 = 14.0;

fn herd_start(cmds: &mut Commands) {
    for k in 0..4u32 {
        for i in 0..HERD {
            let at = Vec3::new(i as f32 * 3.0, 0.5, k as f32 * 3.0);
            cmds.spawn((
                Transform::at(at),
                viso_game::Body {
                    kind: BodyKind::Character as u16,
                    bullet: false,
                },
                viso_game::Collider::cuboid(Vec3::splat(0.5)),
                viso_game::Velocity {
                    linear: Vec3::ZERO,
                    angular: Vec3::ZERO,
                },
                Character::default(),
                Tags {
                    bits: Tag(k).0 as u64 + 1,
                },
            ));
        }
    }
}

fn herd(mut q: Query<(&mut Transform, &mut Character, &Tags), With<Character>>) {
    for (mut t, mut c, tags) in q.iter_mut() {
        if t.at.x > EDGE {
            t.at.x = 0.0;
        } else {
            c.walk.x += tags.bits as f32;
        }
    }
}

fn positions(game: &Scheduler) -> Vec<(EntityId, Vec3)> {
    let world = game.world();
    world
        .entities()
        .into_iter()
        .map(|id| (id, world.position(id).unwrap()))
        .collect()
}

#[test]
fn rust_systems_move_bodies_through_their_components_on_any_thread_count() {
    let run = |threads: usize| {
        let mut game = game();
        game.set_threads(threads);
        game.add_systems(Startup, herd_start);
        game.add_systems(FixedUpdate, herd);
        game.add_systems(FixedUpdate, move_all);
        game.rebuild_world(Rebuild::Fresh).expect("restarts");
        assert_eq!(game.world().entities().len(), 4 * HERD);
        let hashes: Vec<u64> = (0..30)
            .map(|_| {
                game.step(1);
                game.snapshot().hash()
            })
            .collect();
        (game, hashes)
    };
    let (game, serial) = run(1);
    assert!(game.faults().is_empty(), "{:?}", game.faults());
    let moved = positions(&game);
    let herd0: Vec<f32> = moved
        .iter()
        .filter(|(_, at)| at.z == 0.0)
        .map(|(_, at)| at.x)
        .collect();
    assert_eq!(herd0.len(), HERD);
    assert!(
        herd0.iter().all(|&x| (0.0..=EDGE + 1.0).contains(&x)),
        "{herd0:?}"
    );
    let (_, parallel) = run(4);
    assert_eq!(parallel, serial);
}

/// Lifts the root of the arm on even ticks only.
fn lift_even(
    mut q: Query<&mut Transform, viso_game::schedule::Without<Parent>>,
    time: Res<FixedTime>,
) {
    if time.tick.is_multiple_of(2) {
        for mut t in q.iter_mut() {
            t.at.z += 1.0;
        }
    }
}

/// The stamp of the `GlobalTransform` page the arm is on.
fn global_stamp(game: &Scheduler) -> viso_game::storage::Stamp {
    let store = game.world().store();
    let c = store.component::<GlobalTransform>().expect("registered");
    let t = store.matching(&[c], &[]).next().expect("the arm's table");
    store.table(t).stamp(c, 0).expect("a page")
}

#[test]
fn a_tick_that_moves_no_pose_writes_no_global_pose() {
    let mut game = game();
    game.add_systems(Startup, arm);
    game.add_systems(FixedUpdate, lift_even);
    game.rebuild_world(Rebuild::Fresh).expect("restarts");
    game.step(1);
    let moved = global_stamp(&game);
    assert!(
        near(global(&game, 2), Vec3::new(1.0, 0.0, -5.0)),
        "{:?}",
        global(&game, 2)
    );
    game.step(1);
    assert_eq!(global_stamp(&game), moved, "tick 1 moved nothing");
    game.step(1);
    assert_ne!(global_stamp(&game), moved);
    assert!(
        near(global(&game, 2), Vec3::new(1.0, 0.0, -4.0)),
        "{:?}",
        global(&game, 2)
    );
}

/// A character carrying a block as its child, 2 m above it.
fn carrier(cmds: &mut Commands) {
    let global = GlobalTransform {
        at: Vec3::ZERO,
        rot: Quat::IDENTITY,
        scale: 1.0,
    };
    let rider = cmds.spawn((
        Transform::at(Vec3::new(0.0, 0.9, 0.0)),
        global,
        viso_game::Body {
            kind: BodyKind::Character as u16,
            bullet: false,
        },
        viso_game::Collider::cuboid(Vec3::new(0.4, 0.9, 0.4)),
        viso_game::Velocity {
            linear: Vec3::ZERO,
            angular: Vec3::ZERO,
        },
        Character::default(),
    ));
    cmds.spawn((
        Transform::at(Vec3::new(0.0, 2.0, 0.0)),
        global,
        Parent { entity: rider },
        viso_game::Body {
            kind: BodyKind::Block as u16,
            bullet: false,
        },
        viso_game::Collider::cuboid(Vec3::splat(0.5)),
    ));
    cmds.spawn((
        Transform::at(Vec3::new(0.0, -0.5, 0.0)),
        viso_game::Body {
            kind: BodyKind::Block as u16,
            bullet: false,
        },
        viso_game::Collider::cuboid(Vec3::new(50.0, 0.5, 50.0)),
    ));
}

fn walk_x(mut q: Query<&mut Character>) {
    for mut c in q.iter_mut() {
        c.walk.x += 2.0;
    }
}

#[test]
fn a_child_body_follows_its_parent_and_no_step_moves_it() {
    let mut game = game();
    game.add_systems(Startup, carrier);
    game.add_systems(FixedUpdate, walk_x);
    game.rebuild_world(Rebuild::Fresh).expect("restarts");
    game.step(60);
    assert!(game.faults().is_empty(), "{:?}", game.faults());
    let world = game.world();
    let ids = world.entities();
    let rider = world.position(ids[0]).expect("the rider");
    assert!((rider.x - 2.0).abs() < 0.05, "{rider:?}");
    // The block's own pose stays 2 m up in the rider's space; its global
    // pose rides along.
    assert_eq!(world.position(ids[1]), Some(Vec3::new(0.0, 2.0, 0.0)));
    let carried = global(&game, 1);
    assert!(
        near(carried, rider + Vec3::new(0.0, 2.0, 0.0)),
        "{carried:?} {rider:?}"
    );
    let mut drawn = Vec::new();
    world.extract(1.0, &mut drawn);
    let block = drawn.iter().find(|e| e.id == ids[1]).expect("drawn");
    assert!(near(block.position, carried), "it draws where it rides");
}
