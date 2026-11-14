//! The nav server: agents sent with `kit.go_to` find their way round walls
//! and the blocks put down at run time, keep apart in a crowd, replay bit
//! for bit, and follow the regions' activity; `kit.path` answers where a
//! walk would go.

use std::rc::Rc;

use viso_behavior::{Budget, CellSize, Module, Vm};
use viso_dsl::frontend::{Origin, compile_file_in};
use viso_game::{ActivityConfig, BodyKind, NavAgent, Scheduler};

fn game(source: &str, cell: Option<f32>) -> Scheduler {
    let origin = Origin {
        package: "app".to_owned(),
        module: vec!["main".to_owned()],
        language: None,
        ..Default::default()
    };
    let compiled = compile_file_in(source, &origin, viso_game::natives());
    let errors: Vec<_> = compiled.errors().collect();
    assert!(errors.is_empty(), "{errors:#?}");
    let module: Module = compiled.behavior.bytecode().expect("bytecode");
    let mut module = module.with_tick_rate(30).expect("a tick rate");
    if let Some(cell) = cell {
        module = module
            .with_cell_size(CellSize::new(cell))
            .with_reduced_every(4);
    }
    let budget = Budget {
        native_calls: 1 << 20,
        ..Budget::default()
    };
    let mut vm = Vm::new(Rc::new(module), budget);
    vm.link(&viso_game::natives(), &[]).expect("link");
    Scheduler::new(vm).expect("a game")
}

/// The characters' positions, by entity.
fn agents(game: &Scheduler) -> Vec<[f32; 3]> {
    let world = game.world();
    let mut out = Vec::new();
    world.store().each::<NavAgent>(|id, _| {
        let p = world.position(id).expect("alive");
        out.push([p.x, p.y, p.z]);
    });
    out
}

const WALL: &str = r#"
import viso::game::{Startup, GameStart, FixedUpdate, FixedFrame, Bundle, EntityId};
import viso::math::Vec3F32;

export system Walk implements Startup + FixedUpdate {
    state agent: List<EntityId> = [];
    state ticks = 0;
    state straight = 0;
    state round = 0;
    state arrived_at = 0;

    action startup(cx: GameStart) {
        cx.spawn(Bundle::block(Vec3F32::new(40.0f32, 1.0f32, 40.0f32)).at(Vec3F32::new(0.0f32, -0.5f32, 0.0f32)));
        // A wall across x = 0 from z = -10 to 6.
        cx.spawn(Bundle::block(Vec3F32::new(1.0f32, 2.0f32, 16.0f32)).at(Vec3F32::new(0.0f32, 1.0f32, -2.0f32)));
        let a = cx.spawn(Bundle::character(Vec3F32::new(0.8f32, 1.8f32, 0.8f32)).at(Vec3F32::new(-5.0f32, 0.9f32, 0.0f32)));
        agent = [a];
    }

    action fixed_update(frame: FixedFrame) {
        ticks += 1;
        let a = agent[0];
        if ticks == 1 {
            // Past the wall's end and back: the straight line is no way.
            straight = frame.kit.path(Vec3F32::new(-5.0f32, 0.0f32, 12.0f32), Vec3F32::new(5.0f32, 0.0f32, 12.0f32)).len();
            round = frame.kit.path(Vec3F32::new(-5.0f32, 0.0f32, 0.0f32), Vec3F32::new(5.0f32, 0.0f32, 0.0f32)).len();
            frame.kit.go_to(a, Vec3F32::new(5.0f32, 0.0f32, 0.0f32), 4.0);
        }
        if ticks > 2 && arrived_at == 0 && frame.kit.arrived(a) {
            arrived_at = ticks;
        }
        if ticks == 200 {
            // A block put down across the way back is walked round.
            frame.world.spawn(Bundle::block(Vec3F32::new(1.0f32, 2.0f32, 8.0f32)).at(Vec3F32::new(5.0f32, 1.0f32, 8.0f32)));
        }
        if ticks == 201 {
            frame.kit.go_to(a, Vec3F32::new(5.0f32, 0.0f32, 14.0f32), 4.0);
        }
    }
}
"#;

fn state(game: &Scheduler, name: &str) -> i64 {
    let module = game.vm().module();
    let component = module.component("Walk").expect("system");
    let slot = module.layout(component).state(name).expect("state");
    game.instance(0).states()[slot]
        .as_int()
        .expect("an integer")
}

#[test]
fn an_agent_walks_round_a_wall_and_a_block_put_down_later() {
    let mut game = game(WALL, None);
    let mut track = Vec::new();
    for _ in 0..200 {
        game.step(1);
        track.push(agents(&game)[0]);
    }
    assert!(game.take_faults().is_empty());
    assert_eq!(
        state(&game, "straight"),
        1,
        "a straight walk is one waypoint"
    );
    assert!(state(&game, "round") >= 2, "round the wall");
    let arrived = state(&game, "arrived_at");
    // Some 17 m round the wall at 4 m/s: about 4.3 s, 130 ticks.
    assert!(arrived > 100 && arrived < 160, "arrived at tick {arrived}");
    let end = track.last().unwrap();
    assert!(
        (end[0] - 5.0).abs() < 0.15 && end[2].abs() < 0.15,
        "{end:?}"
    );
    for p in &track {
        assert!(p[0].abs() > 0.8 || p[2] > 6.3, "through the wall at {p:?}");
    }
    // Back past the wall's end, round the new block (x 4.5..5.5, z 4..12)
    // on the way to (5, 14).
    for _ in 0..200 {
        game.step(1);
        let p = agents(&game)[0];
        assert!(
            !(p[0] > 4.1 && p[0] < 5.9 && p[2] > 3.6 && p[2] < 12.4),
            "through the block at {p:?}"
        );
    }
    let end = agents(&game)[0];
    assert!(
        (end[0] - 5.0).abs() < 0.15 && (end[2] - 14.0).abs() < 0.15,
        "{end:?}"
    );
    let stats = game.world().nav_stats();
    assert!(stats.searches >= 4 && stats.tiles >= 4, "{stats:?}");
    assert_eq!(
        game.world()
            .store()
            .resource::<viso_game::Paths>()
            .unwrap()
            .len(),
        0
    );
}

const CROWD: &str = r#"
import viso::game::{Startup, GameStart, FixedUpdate, FixedFrame, Bundle, EntityId};
import viso::math::Vec3F32;

export system Crowd implements Startup + FixedUpdate {
    state ticks = 0;
    state people: List<EntityId> = [];

    action startup(cx: GameStart) {
        cx.spawn(Bundle::block(Vec3F32::new(80.0f32, 1.0f32, 80.0f32)).at(Vec3F32::new(0.0f32, -0.5f32, 0.0f32)));
        // A gap 3 m wide in a wall at x = 0 they all go through.
        cx.spawn(Bundle::block(Vec3F32::new(1.0f32, 2.0f32, 30.0f32)).at(Vec3F32::new(0.0f32, 1.0f32, -16.5f32)));
        cx.spawn(Bundle::block(Vec3F32::new(1.0f32, 2.0f32, 30.0f32)).at(Vec3F32::new(0.0f32, 1.0f32, 16.5f32)));
        let mut list: List<EntityId> = [];
        for i in 0..6 {
            for j in 0..6 {
                let at = Vec3F32::new(-12.0f32 + (i as F32) * 1.5f32, 0.9f32, -4.0f32 + (j as F32) * 1.5f32);
                list.push(cx.spawn(Bundle::character(Vec3F32::new(0.8f32, 1.8f32, 0.8f32)).at(at)));
            }
        }
        people = list;
    }

    action fixed_update(frame: FixedFrame) {
        ticks += 1;
        if ticks == 1 {
            for k in 0..people.len() {
                let i = k / 6;
                let j = k % 6;
                let goal = Vec3F32::new(4.5f32 + (i as F32) * 1.5f32, 0.0f32, -4.0f32 + (j as F32) * 1.5f32);
                frame.kit.go_to(people[k], goal, 3.0);
            }
        }
    }
}
"#;

#[test]
fn a_crowd_goes_through_a_gap_apart_and_replays_bit_for_bit() {
    let mut game = game(CROWD, None);
    game.step(30);
    let saved = game.snapshot();
    let mut closest = f32::INFINITY;
    for _ in 0..570 {
        game.step(1);
        let at = agents(&game);
        for (i, a) in at.iter().enumerate() {
            for b in &at[i + 1..] {
                let d = ((a[0] - b[0]).powi(2) + (a[2] - b[2]).powi(2)).sqrt();
                closest = closest.min(d);
            }
        }
    }
    assert!(game.take_faults().is_empty());
    let end = agents(&game);
    let across = end.iter().filter(|p| p[0] > 3.0).count();
    assert!(across >= 34, "{across} of 36 through the gap");
    // Bodies 0.8 m wide, which pass through each other: the push and the
    // queue keep them near apart, through the gap too.
    assert!(closest > 0.45, "closest {closest}");
    let hash = game.snapshot().hash();
    let built = game.world().nav_stats().tiles_built;
    game.restore(&saved);
    game.step(570);
    assert_eq!(game.snapshot().hash(), hash, "the same walk again");
    // The tiles outlive the restore: the same blocks stand where they did.
    let again = game.world().nav_stats().tiles_built;
    assert_eq!(again, built, "tiles built again after the restore");
    let walked = game.world().nav_stats().walked;
    assert!(walked <= 2, "{walked} still walking");
}

const SPREAD: &str = r#"
import viso::game::{Startup, GameStart, FixedUpdate, FixedFrame, Bundle, EntityId, GameTag};
import viso::math::Vec3F32;

export system Spread implements Startup + FixedUpdate {
    state ticks = 0;
    state people: List<EntityId> = [];

    action startup(cx: GameStart) {
        cx.spawn(Bundle::block(Vec3F32::new(400.0f32, 1.0f32, 40.0f32)).at(Vec3F32::new(180.0f32, -0.5f32, 0.0f32)));
        cx.spawn(Bundle::player().at(Vec3F32::new(5.0f32, 0.9f32, 5.0f32)).tag(GameTag::player));
        let mut list: List<EntityId> = [];
        // One walker in each 32 m cell along x.
        for i in 0..10 {
            let at = Vec3F32::new((i as F32) * 32.0f32 + 10.0f32, 0.9f32, 10.0f32);
            list.push(cx.spawn(Bundle::character(Vec3F32::new(0.8f32, 1.8f32, 0.8f32)).at(at)));
        }
        people = list;
    }

    action fixed_update(frame: FixedFrame) {
        ticks += 1;
        if ticks == 1 {
            for k in 0..people.len() {
                let goal = Vec3F32::new((k as F32) * 32.0f32 + 20.0f32, 0.0f32, 10.0f32);
                frame.kit.go_to(people[k], goal, 2.0);
            }
        }
    }
}
"#;

#[test]
fn agents_follow_the_regions_activity() {
    let mut game = game(SPREAD, Some(32.0));
    game.step(1);
    game.world()
        .set_activity(Some(ActivityConfig::for_cells(32.0)));
    let start = agents(&game);
    game.step(90);
    let end = agents(&game);
    let moved: Vec<f32> = start.iter().zip(&end).map(|(a, b)| b[0] - a[0]).collect();
    // Within 48 m active, within 96 m reduced, the rest dormant: the
    // active and reduced walk 2 m/s for 3 s, the reduced in strides, and
    // the dormant stand.
    for (k, m) in moved.iter().enumerate() {
        let x = start[k][0];
        if x < 48.0 {
            assert!((m - 6.0).abs() < 0.3, "active {k}: {m}");
        } else if x < 96.0 {
            assert!((m - 6.0).abs() < 1.0, "reduced {k}: {m}");
        } else if x > 128.0 {
            assert_eq!(*m, 0.0, "dormant {k}");
        }
    }
    let _ = BodyKind::Character;
}

const STILL: &str = r#"
import viso::game::{Startup, GameStart};

export system Still implements Startup {
    action startup(cx: GameStart) {}
}
"#;

const BLOCKED: &str = r#"
import viso::game::{Startup, GameStart, Bundle};
import viso::math::Vec3F32;

export system Blocked implements Startup {
    action startup(cx: GameStart) {
        cx.spawn(Bundle::block(Vec3F32::new(2.0f32, 2.0f32, 2.0f32)).at(Vec3F32::new(4.0f32, 1.0f32, 4.0f32)));
    }
}
"#;

/// A floor 48 m square and a wall across it, as one static cell.
fn walled() -> std::sync::Arc<viso_game::StaticCell> {
    use viso_game::Bundle;
    use viso_math::Vec3;
    let floor =
        Bundle::new(BodyKind::Block, Vec3::new(48.0, 1.0, 48.0)).at(Vec3::new(0.0, -0.5, 0.0));
    let wall =
        Bundle::new(BodyKind::Block, Vec3::new(1.0, 2.0, 30.0)).at(Vec3::new(0.0, 1.0, -6.0));
    std::sync::Arc::new(viso_game::StaticCell::of([&floor, &wall]))
}

#[test]
fn baked_tiles_stand_in_for_built_ones_until_something_else_reaches_them() {
    use viso_math::Vec3;
    let cell = walled();
    let baked = cell.bake_nav();
    assert!(!baked.is_empty());
    let (from, to) = (Vec3::new(-10.0, 0.0, 0.0), Vec3::new(10.0, 0.0, 0.0));
    let path = |source: &str, offer: bool| {
        let mut game = game(source, None);
        game.step(1);
        let world = game.world();
        world.load_static(Some((0, 0)), cell.clone());
        if offer {
            world.offer_nav(Some((0, 0)), &baked);
        }
        let path = world.find_path(from, to);
        (path, world.nav_stats())
    };
    let (built, by_hand) = path(STILL, false);
    assert!(built.len() > 1, "round the wall: {built:?}");
    assert!(by_hand.tiles_built > 0 && by_hand.tiles_baked == 0);

    // Offered, the cell's tiles are taken, the same path found.
    let (taken, stats) = path(STILL, true);
    assert_eq!(taken, built);
    assert_eq!(stats.tiles_built, 0, "{stats:?}");
    assert_eq!(stats.tiles_baked, by_hand.tiles_built);
    assert_eq!(stats.offered, baked.len());

    // A block put down reaches a tile: that one is built, the path the
    // one built by hand.
    let (around, stats) = path(BLOCKED, true);
    let (by_hand_around, _) = path(BLOCKED, false);
    assert_eq!(around, by_hand_around);
    assert!(
        stats.tiles_built >= 1 && stats.tiles_baked >= 1,
        "{stats:?}"
    );

    // Withdrawn, none is offered.
    let game = game(STILL, None);
    game.world().offer_nav(Some((0, 0)), &baked);
    game.world().withdraw_nav(Some((0, 0)));
    assert_eq!(game.world().nav_stats().offered, 0);
}

/// Slabs and walls as blocks, `{BLOCKS}` of them, and one character sent
/// from `{FROM}` to `{TO}` at 4 m/s.
const COURSE: &str = r#"
import viso::game::{Startup, GameStart, FixedUpdate, FixedFrame, Bundle, EntityId};
import viso::math::Vec3F32;

export system Walk implements Startup + FixedUpdate {
    state agent: List<EntityId> = [];
    state ticks = 0;
    state arrived_at = 0;

    action startup(cx: GameStart) {
        {BLOCKS}
        let a = cx.spawn(Bundle::character(Vec3F32::new(0.8f32, 1.8f32, 0.8f32)).at({FROM}));
        agent = [a];
    }

    action fixed_update(frame: FixedFrame) {
        ticks += 1;
        if ticks == 1 {
            frame.kit.go_to(agent[0], {TO}, 4.0);
        }
        if ticks > 2 && arrived_at == 0 && frame.kit.arrived(agent[0]) {
            arrived_at = ticks;
        }
    }
}
"#;

/// A block between corners `min` and `max`, as `.vs`.
fn block(min: [f32; 3], max: [f32; 3]) -> String {
    let v = |p: [f32; 3]| format!("Vec3F32::new({:?}f32, {:?}f32, {:?}f32)", p[0], p[1], p[2]);
    let size: [f32; 3] = std::array::from_fn(|i| max[i] - min[i]);
    let at: [f32; 3] = std::array::from_fn(|i| 0.5 * (max[i] + min[i]));
    format!("cx.spawn(Bundle::block({}).at({}));", v(size), v(at))
}

fn course(blocks: &[([f32; 3], [f32; 3])], from: [f32; 3], to: [f32; 3]) -> Scheduler {
    let v = |p: [f32; 3]| format!("Vec3F32::new({:?}f32, {:?}f32, {:?}f32)", p[0], p[1], p[2]);
    let blocks: Vec<String> = blocks.iter().map(|&(a, b)| block(a, b)).collect();
    let source = COURSE
        .replace("{BLOCKS}", &blocks.join("\n        "))
        .replace("{FROM}", &v(from))
        .replace("{TO}", &v(to));
    game(&source, None)
}

fn path(game: &Scheduler, half: [f32; 3], from: [f32; 3], to: [f32; 3]) -> Vec<[f32; 3]> {
    let v = viso_math::Vec3::from_array;
    game.world()
        .find_path_for(v(half), v(from), v(to))
        .into_iter()
        .map(|p| p.to_array())
        .collect()
}

const SMALL: [f32; 3] = [0.4, 0.9, 0.4];

#[test]
fn an_agent_too_wide_for_a_gap_goes_round_on_the_grid_of_its_size() {
    // A wall across x = 0 but for a 2 m gap at z = 0.
    let game = course(
        &[
            ([-20.0, -1.0, -20.0], [20.0, 0.0, 20.0]),
            ([-0.5, 0.0, -10.0], [0.5, 2.0, -1.0]),
            ([-0.5, 0.0, 1.0], [0.5, 2.0, 10.0]),
        ],
        [-5.0, 0.9, 0.0],
        [-5.0, 0.9, 0.0],
    );
    game.world().set_nav_shapes(&[
        viso_game::NavAgentShape::sized(1.2, 2.4),
        viso_game::NavAgentShape::default(),
    ]);
    let (from, to) = ([-5.0, 0.0, 0.0], [5.0, 0.0, 0.0]);
    let small = path(&game, SMALL, from, to);
    assert!(small.iter().all(|p| p[2].abs() < 2.0), "{small:?}");
    assert_eq!(*small.last().unwrap(), to);
    let big = path(&game, [1.1, 1.1, 1.1], from, to);
    assert!(
        big.iter().any(|p| p[2].abs() > 9.0),
        "round the end: {big:?}"
    );
    assert_eq!(*big.last().unwrap(), to);
}

#[test]
fn an_agent_drops_off_a_ledge_it_cannot_climb_back() {
    let blocks = [
        ([-20.0, -1.0, -20.0], [20.0, 0.0, 20.0]),
        ([-20.0, 0.0, -20.0], [0.0, 2.0, 20.0]),
    ];
    let (high, low) = ([-5.0, 2.0, 0.0], [5.0, 0.0, 0.0]);
    let game = course(&blocks, [-5.0, 2.9, 0.0], low);
    // No drop: as near as the ledge.
    let stuck = path(&game, SMALL, high, low);
    assert!(stuck.last().unwrap()[0] < 0.0, "{stuck:?}");
    game.world()
        .set_nav_shapes(&[viso_game::NavAgentShape::default().with_drop(3.0)]);
    let down = path(&game, SMALL, high, low);
    assert_eq!(*down.last().unwrap(), low, "{down:?}");
    let up = path(&game, SMALL, low, high);
    assert!(up.last().unwrap()[1] < 1.0, "no way up: {up:?}");
    // Walked: off the edge and on to the goal.
    let mut game = game;
    game.step(150);
    assert!(game.take_faults().is_empty());
    let end = agents(&game)[0];
    assert!((end[0] - 5.0).abs() < 0.2 && end[1] < 1.5, "{end:?}");
}

#[test]
fn an_agent_jumps_a_gap_it_cannot_walk() {
    // Two slabs a 1.5 m pit apart, its floor far below.
    let blocks = [
        ([-20.0, -11.0, -20.0], [20.0, -10.0, 20.0]),
        ([-20.0, -1.0, -20.0], [-0.75, 0.0, 20.0]),
        ([0.75, -1.0, -20.0], [20.0, 0.0, 20.0]),
    ];
    let (from, to) = ([-5.0, 0.0, 0.0], [5.0, 0.0, 0.0]);
    let mut game = course(&blocks, [-5.0, 0.9, 0.0], to);
    let walked = path(&game, SMALL, from, to);
    assert!(walked.last().unwrap()[0] < 0.0, "{walked:?}");
    game.world()
        .set_nav_shapes(&[viso_game::NavAgentShape::default().with_jump(2.0)]);
    let jumped = path(&game, SMALL, from, to);
    assert_eq!(*jumped.last().unwrap(), to, "{jumped:?}");
    let mut lowest = f32::MAX;
    for _ in 0..150 {
        game.step(1);
        lowest = lowest.min(agents(&game)[0][1]);
    }
    assert!(game.take_faults().is_empty());
    let end = agents(&game)[0];
    assert!((end[0] - 5.0).abs() < 0.2 && end[2].abs() < 0.2, "{end:?}");
    assert!(lowest > 0.0, "fell into the pit: {lowest}");
}

#[test]
fn a_link_joins_what_the_grid_does_not_and_is_taken() {
    // Two slabs 6 m apart, too far to jump; a teleporter between.
    let blocks = [
        ([-20.0, -1.0, -20.0], [-3.0, 0.0, 20.0]),
        ([3.0, -1.0, -20.0], [20.0, 0.0, 20.0]),
    ];
    let (from, to) = ([-8.0, 0.0, 0.0], [8.0, 0.0, 0.0]);
    let mut game = course(&blocks, [-8.0, 0.9, 0.0], to);
    let v = viso_math::Vec3::from_array;
    game.world().set_nav_links(&[viso_game::NavLink {
        from: v([-4.0, 0.0, 0.0]),
        to: v([4.0, 0.0, 0.0]),
        cost: 1.0,
        two_way: false,
        kind: viso_game::NavLinkKind::Teleport,
    }]);
    let across = path(&game, SMALL, from, to);
    assert_eq!(*across.last().unwrap(), to, "{across:?}");
    assert!(
        across.contains(&[-4.0, 0.0, 0.0]) && across.contains(&[4.0, 0.0, 0.0]),
        "{across:?}"
    );
    // One way.
    let back = path(&game, SMALL, to, from);
    assert!(back.last().unwrap()[0] > 0.0, "{back:?}");
    game.step(150);
    assert!(game.take_faults().is_empty());
    let end = agents(&game)[0];
    assert!((end[0] - 8.0).abs() < 0.2 && end[1] > 0.0, "{end:?}");
    assert!(state(&game, "arrived_at") > 0);
}

/// Sends every agent's next waypoint past the end of its path, once.
fn overshoot(
    mut q: viso_game::schedule::Query<&mut NavAgent>,
    time: viso_game::schedule::Res<viso_game::FixedTime>,
) {
    if time.tick == 10 {
        for mut n in q.iter_mut() {
            n.next = 99;
        }
    }
}

#[test]
fn a_waypoint_past_the_end_of_its_path_is_its_last() {
    let mut game = game(WALL, None);
    game.add_systems(viso_game::schedule::FixedUpdate, overshoot);
    game.rebuild_world(viso_game::Rebuild::Fresh)
        .expect("restarts");
    for _ in 0..20 {
        game.step(1);
    }
    assert!(game.take_faults().is_empty());
    game.world()
        .store()
        .each::<NavAgent>(|_, n| assert!(n.next < 99, "{}", n.next));
}
