//! A warm world tick allocates nothing: the `.vs` start spawns blocks and
//! characters, a Rust system walks the characters every tick, and the
//! tick's physics sync, step, write-back, propagation and the frame's
//! extraction all keep their buffers; so does publishing each tick into a
//! ring of published ticks, as a simulation thread does.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::rc::Rc;

use viso_behavior::{Budget, Vm};
use viso_dsl::frontend::{Origin, compile_file_for};
use viso_game::schedule::{FixedUpdate, Query, Res, Startup, With, Without};
use viso_game::storage::Commands;
use viso_game::{Character, FixedTime, GlobalTransform, Parent, Rebuild, Scheduler, Transform};
use viso_math::Vec3;

struct Counting;

thread_local! {
    static MEASURING: Cell<bool> = const { Cell::new(false) };
    static ALLOCATIONS: Cell<u64> = const { Cell::new(0) };
}

fn count() {
    let _ = MEASURING.try_with(|measuring| {
        if measuring.get() {
            let _ = ALLOCATIONS.try_with(|n| n.set(n.get() + 1));
        }
    });
}

// SAFETY: every call is forwarded to the system allocator unchanged; the
// counting touches only `const`-initialized thread locals.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count();
        // SAFETY: the caller's contract, forwarded.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: the caller's contract, forwarded.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        count();
        // SAFETY: the caller's contract, forwarded.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

const LEVEL: &str = r#"
import viso::game::{Startup, GameStart, Bundle, GameTag}
import viso::math::Vec3F32

export system Level implements Startup {
    action startup(cx: GameStart) {
        let tile = Vec3F32::new(1.0f32, 1.0f32, 1.0f32)
        for i in 0..2000 {
            cx.spawn(Bundle::block(tile).at(Vec3F32::new((i % 50) as F32, 0.0f32, (i / 50) as F32)))
        }
        for i in 0..40 {
            let at = Vec3F32::new(((i * 7) % 50) as F32 + 0.25f32, 1.4f32, ((i * 11) % 40) as F32)
            cx.spawn(Bundle::player().at(at).tag(GameTag::enemy))
        }
    }
}
"#;

fn walk(mut q: Query<&mut Character>, time: Res<FixedTime>) {
    let speed = if time.tick % 120 < 60 { 1.5 } else { -1.5 };
    for mut c in q.iter_mut() {
        c.walk += Vec3::new(speed, 0.0, speed * 0.5);
    }
}

/// A chain of poses, each child of the one before: what propagation walks.
fn arm(cmds: &mut Commands) {
    let global = GlobalTransform {
        at: Vec3::ZERO,
        rot: viso_math::Quat::IDENTITY,
        scale: 1.0,
    };
    let mut parent = cmds.spawn((Transform::at(Vec3::ZERO), global));
    for _ in 0..16 {
        parent = cmds.spawn((Transform::at(Vec3::X), global, Parent { entity: parent }));
    }
}

/// Swings the chain's root, so every pose below it changes each tick.
fn swing(
    mut q: Query<&mut Transform, (With<GlobalTransform>, Without<Parent>)>,
    time: Res<FixedTime>,
) {
    for mut t in q.iter_mut() {
        t.at.y = (time.tick % 30) as f32 * 0.1;
    }
}

fn game() -> Scheduler {
    let origin = Origin {
        package: "app".to_owned(),
        module: vec!["main".to_owned()],
        language: None,
        ..Default::default()
    };
    let compiled = compile_file_for(LEVEL, &origin, viso_game::natives(), Default::default());
    let errors: Vec<_> = compiled.errors().collect();
    assert!(errors.is_empty(), "{errors:#?}");
    let module = Rc::new(compiled.behavior.bytecode().expect("bytecode"));
    let budget = Budget {
        instructions: 1 << 32,
        native_calls: u32::MAX,
        ..Budget::default()
    };
    let mut vm = Vm::new(module, budget);
    vm.link(&viso_game::natives(), &[]).expect("link");
    let mut game = Scheduler::new(vm).expect("start");
    game.add_systems(Startup, arm);
    game.add_systems(FixedUpdate, walk);
    game.add_systems(FixedUpdate, swing);
    game.rebuild_world(Rebuild::Fresh).expect("restarts");
    game
}

#[test]
fn a_warm_world_tick_and_frame_extraction_allocate_nothing() {
    let mut game = game();
    let mut drawn = Vec::new();
    for _ in 0..240 {
        game.step(1);
        game.world().extract(0.5, &mut drawn);
    }
    assert!(game.faults().is_empty(), "{:?}", game.faults());
    MEASURING.with(|m| m.set(true));
    for _ in 0..120 {
        game.step(1);
        game.world().extract(0.5, &mut drawn);
    }
    MEASURING.with(|m| m.set(false));
    let n = ALLOCATIONS.with(Cell::get);
    assert_eq!(n, 0, "{n} allocations over 120 warm ticks");
    assert_eq!(drawn.len(), 2040);
    let store = game.world().store();
    let mut tip = 0.0;
    store.each::<GlobalTransform>(|_, g| tip = g.at.x.max(tip));
    assert_eq!(tip, 16.0, "the chain's poses propagated");
}

#[test]
fn a_warm_publish_into_a_tick_shown_allocates_nothing() {
    let mut game = game();
    // The ticks in flight and the one shown, as a simulation thread keeps
    // them.
    let mut ring: Vec<_> = (0..3).map(|_| viso_game::Published::empty()).collect();
    for i in 0..240 {
        game.step(1);
        game.publish_into(&mut ring[i % 3]);
    }
    let (mut stepping, mut publishing) = (0, 0);
    for i in 0..120 {
        let at = ALLOCATIONS.with(Cell::get);
        MEASURING.with(|m| m.set(true));
        game.step(1);
        let mid = ALLOCATIONS.with(Cell::get);
        game.publish_into(&mut ring[i % 3]);
        MEASURING.with(|m| m.set(false));
        stepping += mid - at;
        publishing += ALLOCATIONS.with(Cell::get) - mid;
    }
    assert_eq!(
        publishing, 0,
        "{publishing} allocations over 120 warm publishes"
    );
    assert_eq!(
        stepping, 0,
        "{stepping} allocations over 120 warm ticks, revisions held"
    );
    assert_eq!(ring[119 % 3].tick(), game.clock().tick());
}

const READER: &str = r#"
import viso::game::{Startup, GameStart, FixedUpdate, FixedFrame, Bundle}

@derive(Component)
record Health { hp: I64 }

@derive(Event)
record Hit { hp: I64 }

export system Reader implements Startup + FixedUpdate {
    state sum = 0

    action startup(cx: GameStart) {
        for i in 0..8 {
            let id = cx.spawn(Bundle::player())
            cx.world.set(id, Health { hp: i })
        }
    }

    action fixed_update(frame: FixedFrame) {
        let mut s = 0
        for (id, h) in frame.world.each::<Health>() {
            s += h.hp
        }
        for hit in frame.world.events::<Hit>() {
            s += hit.hp
        }
        frame.world.emit(Hit { hp: 1 })
        sum = s
    }
}
"#;

/// What a `.vs` `each` over eight rows and an `events` read allocate a tick:
/// the lists and their values, and no buffer of the world's.
#[test]
fn a_vs_each_and_events_allocate_only_their_values() {
    let origin = Origin {
        package: "app".to_owned(),
        module: vec!["main".to_owned()],
        language: None,
        ..Default::default()
    };
    let compiled = compile_file_for(READER, &origin, viso_game::natives(), Default::default());
    let errors: Vec<_> = compiled.errors().collect();
    assert!(errors.is_empty(), "{errors:#?}");
    let module = Rc::new(compiled.behavior.bytecode().expect("bytecode"));
    let mut vm = Vm::new(module, Budget::default());
    vm.link(&viso_game::natives(), &[]).expect("link");
    let mut game = Scheduler::new(vm).expect("start");
    game.step(30);
    assert!(game.faults().is_empty(), "{:?}", game.faults());
    ALLOCATIONS.with(|n| n.set(0));
    MEASURING.with(|m| m.set(true));
    game.step(10);
    MEASURING.with(|m| m.set(false));
    let per_tick = ALLOCATIONS.with(Cell::get) / 10;
    println!("{per_tick} allocations a tick");
    assert!(per_tick <= 22, "{per_tick} allocations a tick");
}

const MOVER: &str = r#"
import viso::game::{Startup, GameStart, FixedUpdate, FixedFrame}

@derive(Component)
record Pos { x: F32; y: F32 }

@derive(Component)
record Vel { x: F32; y: F32 }

export system Mover implements Startup + FixedUpdate {
    action startup(cx: GameStart) {
        for i in 0..ROWS {
            let id = cx.world.create()
            cx.world.set(id, Pos { x: i as F32, y: 0.0f32 })
            cx.world.set(id, Vel { x: 1.0f32, y: 0.5f32 })
        }
    }

    action fixed_update(frame: FixedFrame) {
        let dt = 0.25f32
        for (id, (p, v)) in frame.world.query::<(Pos, Vel)>() {
            let x = p.x + v.x * dt
            frame.world.set(id, Pos { x: x, y: p.y + v.y * dt })
        }
    }
}
"#;

/// A `for` over a query whose body branches and calls, which no kernel
/// runs: it walks the query's cursor, setting a row only past a bound no
/// row reaches.
const WRAPPER: &str = r#"
import viso::game::{Startup, GameStart, FixedUpdate, FixedFrame}

@derive(Component)
record Pos { x: F32; y: F32 }

@derive(Component)
record Vel { x: F32; y: F32 }

// A loop has no lane form: the system's loop stays off a kernel.
fn wrap(x: F32) -> F32 {
    let mut y = x
    while y > 1000000000.0f32 {
        y = y - 1000000000.0f32
    }
    y
}

export system Wrapper implements Startup + FixedUpdate {
    action startup(cx: GameStart) {
        for i in 0..ROWS {
            let id = cx.world.create()
            cx.world.set(id, Pos { x: i as F32, y: 0.0f32 })
            cx.world.set(id, Vel { x: 1.0f32, y: 0.5f32 })
        }
    }

    action fixed_update(frame: FixedFrame) {
        for (id, (p, v)) in frame.world.query::<(Pos, Vel)>() {
            if p.x + v.x > 1000000000.0f32 {
                frame.world.set(id, Pos { x: wrap(p.x), y: p.y })
            }
        }
    }
}
"#;

/// What a warm tick of a `for` over a query setting its rows allocates,
/// over `rows` rows.
fn mover_allocations(rows: usize) -> u64 {
    loop_allocations(MOVER, rows, 1)
}

/// What a warm tick of the system `source` allocates over `rows` rows,
/// its module holding `kernels` column kernels.
fn loop_allocations(source: &str, rows: usize, kernels: usize) -> u64 {
    let origin = Origin {
        package: "app".to_owned(),
        module: vec!["main".to_owned()],
        language: None,
        ..Default::default()
    };
    let source = source.replace("ROWS", &rows.to_string());
    let compiled = compile_file_for(&source, &origin, viso_game::natives(), Default::default());
    let errors: Vec<_> = compiled.errors().collect();
    assert!(errors.is_empty(), "{errors:#?}");
    let module = Rc::new(compiled.behavior.bytecode().expect("bytecode"));
    assert_eq!(module.kernels().len(), kernels, "the loop's kernels");
    let budget = Budget {
        native_calls: u32::MAX,
        instructions: 1 << 32,
        ..Budget::default()
    };
    let mut vm = Vm::new(module, budget);
    vm.link(&viso_game::natives(), &[]).expect("link");
    let mut game = Scheduler::new(vm).expect("start");
    game.step(30);
    assert!(game.faults().is_empty(), "{:?}", game.faults());
    ALLOCATIONS.with(|n| n.set(0));
    MEASURING.with(|m| m.set(true));
    game.step(10);
    MEASURING.with(|m| m.set(false));
    ALLOCATIONS.with(Cell::get) / 10
}

/// A row loop builds no row: a tick allocates the same over 8 rows as over
/// 100k.
#[test]
fn a_row_loop_allocates_nothing_per_row() {
    let (few, many) = (mover_allocations(8), mover_allocations(100_000));
    println!("{few} allocations a tick over 8 rows, {many} over 100k");
    assert!(many <= few, "{few} over 8 rows, {many} over 100k");
}

/// A loop no kernel runs walks a cursor that builds no row: a tick
/// allocates the same over 8 rows as over 100k.
#[test]
fn a_cursor_loop_allocates_nothing_per_row() {
    let (few, many) = (
        loop_allocations(WRAPPER, 8, 0),
        loop_allocations(WRAPPER, 100_000, 0),
    );
    println!("{few} allocations a tick over 8 rows, {many} over 100k");
    assert!(many <= few, "{few} over 8 rows, {many} over 100k");
}
