//! `.vs` queries: `world.query::<T>()` with its filters, `for` over a
//! query, `count`, and `update` with a closure compiled to a column kernel,
//! against the same writes made row by row with `each` / `get` / `set`.

use std::rc::Rc;

use viso_behavior::{Budget, Module, Vm};
use viso_dsl::frontend::{Compiled, Origin, compile_file_for};
use viso_dsl::hir::TargetProfile;
use viso_game::storage::{ComponentId, FieldKind, Store};
use viso_game::{EntityId, Scheduler};

const PRELUDE: &str = r#"
import viso::game::{Startup, GameStart, FixedUpdate, FixedFrame, GameTag}
import viso::math::Vec3F32

@derive(Component)
record Pos { x: F32; y: F32 }

@derive(Component)
record Vel { x: F32; y: F32 }

@derive(Component)
record Spin { at: Vec3F32; rate: F32; on: Bool; n: I64 }

@derive(Component)
record Seen { n: I64 }
"#;

const STARTUP: &str = r#"
    action startup(cx: GameStart) {
        for i in 0..1000 {
            let id = cx.world.create()
            cx.world.set(id, Pos { x: i as F32, y: 0.5f32 })
            if i % 2 == 0 {
                cx.world.set(id, Vel { x: 1.0f32, y: (i as F32) * 0.001f32 })
            }
            if i % 3 == 0 {
                cx.world.set(id, Spin { at: Vec3F32::new(i as F32, 1.0f32, 2.0f32), rate: 0.25f32, on: i % 2 == 0, n: i })
            }
        }
    }
"#;

/// The moves through `update`.
const BY_QUERY: &str = r#"
export system Move implements Startup + FixedUpdate {
    STARTUP

    action fixed_update(frame: FixedFrame) {
        let dt = 0.5f32
        frame.world.query::<(Pos, Vel)>().update(|(p, v)| Pos { x: p.x + v.x * dt, y: p.y + v.y * dt })
        frame.world.query::<Spin>().update(|s| Spin {
            at: s.at.add(Vec3F32::new(s.rate, 0.0f32, s.at.x * 0.0f32)),
            rate: if s.on { s.rate * 2.0f32 } else { s.rate - 0.125f32 },
            on: !s.on,
            n: s.n + 1
        })
    }
}
"#;

/// The same moves, row by row.
const BY_ROW: &str = r#"
export system Move implements Startup + FixedUpdate {
    STARTUP

    action fixed_update(frame: FixedFrame) {
        let dt = 0.5f32
        for (id, v) in frame.world.each::<Vel>() {
            match frame.world.get::<Pos>(id) {
                Option::Some(p) => { frame.world.set(id, Pos { x: p.x + v.x * dt, y: p.y + v.y * dt }) }
                Option::None => {}
            }
        }
        for (id, s) in frame.world.each::<Spin>() {
            frame.world.set(id, Spin {
                at: s.at.add(Vec3F32::new(s.rate, 0.0f32, s.at.x * 0.0f32)),
                rate: if s.on { s.rate * 2.0f32 } else { s.rate - 0.125f32 },
                on: !s.on,
                n: s.n + 1
            })
        }
    }
}
"#;

/// The same moves as `for` loops over queries: each lowers as its query's
/// update, the `Spin` one through `let`s.
const BY_FOR: &str = r#"
export system Move implements Startup + FixedUpdate {
    STARTUP

    action fixed_update(frame: FixedFrame) {
        let dt = 0.5f32
        for (id, (p, v)) in frame.world.query::<(Pos, Vel)>() {
            frame.world.set(id, Pos { x: p.x + v.x * dt, y: p.y + v.y * dt })
        }
        for (id, s) in frame.world.query::<Spin>() {
            let rate = if s.on { s.rate * 2.0f32 } else { s.rate - 0.125f32 }
            let at = s.at.add(Vec3F32::new(s.rate, 0.0f32, s.at.x * 0.0f32))
            frame.world.set(id, Spin { at: at, rate: rate, on: !s.on, n: s.n + 1 })
        }
    }
}
"#;

/// The same moves as a loop through a function, which its kernel inlines,
/// and one reading its id past the `set`, which stays a loop.
const BY_LOOP: &str = r#"
fn step(p: Pos, v: Vel, dt: F32) -> Pos {
    Pos { x: p.x + v.x * dt, y: p.y + v.y * dt }
}

export system Move implements Startup + FixedUpdate {
    STARTUP

    action fixed_update(frame: FixedFrame) {
        let dt = 0.5f32
        for (id, (p, v)) in frame.world.query::<(Pos, Vel)>() {
            frame.world.set(id, step(p, v, dt))
        }
        for (id, s) in frame.world.query::<Spin>() {
            let rate = if s.on { s.rate * 2.0f32 } else { s.rate - 0.125f32 }
            let at = s.at.add(Vec3F32::new(s.rate, 0.0f32, s.at.x * 0.0f32))
            let me = id
            frame.world.set(me, Spin { at: at, rate: rate, on: !s.on, n: s.n + 1 })
        }
    }
}
"#;

/// Loops a kernel cannot run, walking their queries' cursors: a `continue`,
/// a `break`, a write before the reads (which see the row as the loop
/// began), a lane of a vector field, a part a closure captures, a dropped
/// id and part, and a loop inside another.
const BY_CURSOR: &str = r#"
export system Move implements Startup + FixedUpdate {
    STARTUP

    action fixed_update(frame: FixedFrame) {
        let mut sum = 0
        let mut seen = 0
        for (id, (p, s)) in frame.world.query::<(Pos, Spin)>() {
            if s.n % 5 == 0 {
                continue
            }
            frame.world.set(id, Pos { x: p.x + s.at.y, y: p.y })
            frame.world.set(id, Spin { at: s.at, rate: s.rate, on: s.on, n: s.n + 3 })
            let scale = |k: I64| k * (s.n % 7)
            sum = sum + (p.x as I64) + scale(s.n)
            seen = seen + 1
            if seen == 200 {
                break
            }
        }
        for (_, v) in frame.world.query::<Vel>() {
            if v.x > 100.0f32 {
                for (id, _) in frame.world.query::<Pos>() {
                    frame.world.set(id, Seen { n: 0 })
                }
            }
        }
        for (id, p) in frame.world.query::<Pos>() {
            if p.x < 1.0f32 {
                frame.world.set(id, Seen { n: sum + seen })
            }
        }
    }
}
"#;

/// The same, through `each` and `get`.
const BY_EACH: &str = r#"
export system Move implements Startup + FixedUpdate {
    STARTUP

    action fixed_update(frame: FixedFrame) {
        let mut sum = 0
        let mut seen = 0
        for (id, s) in frame.world.each::<Spin>() {
            if s.n % 5 == 0 {
                continue
            }
            let p = match frame.world.get::<Pos>(id) {
                Option::Some(p) => p,
                Option::None => Pos { x: 0.0f32, y: 0.0f32 },
            }
            frame.world.set(id, Pos { x: p.x + s.at.y, y: p.y })
            frame.world.set(id, Spin { at: s.at, rate: s.rate, on: s.on, n: s.n + 3 })
            let scale = |k: I64| k * (s.n % 7)
            sum = sum + (p.x as I64) + scale(s.n)
            seen = seen + 1
            if seen == 200 {
                break
            }
        }
        for (id, p) in frame.world.each::<Pos>() {
            if p.x < 1.0f32 {
                frame.world.set(id, Seen { n: sum + seen })
            }
        }
    }
}
"#;

/// A cursor loop's `set`s of its row's records: a record whole, one built
/// in the call with its fields out of order, and, from a loop inside, one
/// of a row that loop is not on.
const SETS_BY_CURSOR: &str = r#"
export system Move implements Startup + FixedUpdate {
    STARTUP

    action fixed_update(frame: FixedFrame) {
        for (id, (p, s)) in frame.world.query::<(Pos, Spin)>() {
            if s.n % 2 == 0 {
                let q = Pos { x: p.x * 2.0f32, y: p.y }
                frame.world.set(id, q)
            } else {
                frame.world.set(id, Pos { y: p.y + 1.0f32, x: p.x - 1.0f32 })
            }
            frame.world.set(id, Spin { at: s.at, rate: s.rate, on: s.on, n: s.n + 1 })
            if s.n % 50 == 0 {
                for (_, q) in frame.world.query::<Pos>() {
                    if q.y > 0.6f32 {
                        frame.world.set(id, Pos { x: q.x, y: q.y + 0.25f32 })
                        break
                    }
                }
            }
        }
    }
}
"#;

/// The same, through `each` and `get`.
const SETS_BY_EACH: &str = r#"
export system Move implements Startup + FixedUpdate {
    STARTUP

    action fixed_update(frame: FixedFrame) {
        for (id, s) in frame.world.each::<Spin>() {
            let p = match frame.world.get::<Pos>(id) {
                Option::Some(p) => p,
                Option::None => Pos { x: 0.0f32, y: 0.0f32 },
            }
            if s.n % 2 == 0 {
                let q = Pos { x: p.x * 2.0f32, y: p.y }
                frame.world.set(id, q)
            } else {
                frame.world.set(id, Pos { y: p.y + 1.0f32, x: p.x - 1.0f32 })
            }
            frame.world.set(id, Spin { at: s.at, rate: s.rate, on: s.on, n: s.n + 1 })
            if s.n % 50 == 0 {
                for (_, q) in frame.world.each::<Pos>() {
                    if q.y > 0.6f32 {
                        frame.world.set(id, Pos { x: q.x, y: q.y + 0.25f32 })
                        break
                    }
                }
            }
        }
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

fn compile(system: &str) -> Compiled {
    let source = format!("{PRELUDE}{}", system.replace("STARTUP", STARTUP));
    compile_file_for(
        &source,
        &origin(),
        viso_game::natives(),
        TargetProfile::default(),
    )
}

fn module(system: &str) -> Rc<Module> {
    let compiled = compile(system);
    let errors: Vec<_> = compiled.errors().collect();
    assert!(errors.is_empty(), "{errors:#?}");
    Rc::new(compiled.behavior.bytecode().expect("verified bytecode"))
}

fn game(system: &str) -> Scheduler {
    let budget = Budget {
        native_calls: 1 << 20,
        ..Budget::default()
    };
    let mut vm = Vm::new(module(system), budget);
    vm.link(&viso_game::natives(), &[]).expect("link");
    Scheduler::new(vm).expect("start")
}

/// Every holder of `name` and its record's bytes, field by field, in
/// query order.
fn records(store: &Store, name: &str) -> Vec<(EntityId, Vec<u64>)> {
    let c: ComponentId = store.component_named(name).expect("registered");
    let mut out = Vec::new();
    for t in store.matching(&[c], &[]).collect::<Vec<_>>() {
        let table = store.table(t);
        for p in 0..table.pages() {
            for &id in table.entities(p) {
                let fields = store
                    .layout(c)
                    .fields
                    .iter()
                    .enumerate()
                    .flat_map(|(i, f)| match f.kind {
                        FieldKind::F32 => {
                            vec![u64::from(store.field::<f32>(id, c, i).unwrap().to_bits())]
                        }
                        FieldKind::I64 => vec![store.field::<i64>(id, c, i).unwrap() as u64],
                        FieldKind::Bool => vec![u64::from(store.field::<bool>(id, c, i).unwrap())],
                        FieldKind::Vec3 => store
                            .field::<viso_math::Vec3>(id, c, i)
                            .unwrap()
                            .to_array()
                            .map(|x| u64::from(x.to_bits()))
                            .to_vec(),
                        k => panic!("a field of kind {k:?}"),
                    })
                    .collect();
                out.push((id, fields));
            }
        }
    }
    out
}

fn faults(game: &mut Scheduler) {
    let faults = game.take_faults();
    assert!(faults.is_empty(), "{faults:#?}");
}

#[test]
fn update_writes_what_the_same_writes_row_by_row_do() {
    let (mut kernel, mut rows) = (game(BY_QUERY), game(BY_ROW));
    for _ in 0..5 {
        kernel.step(1);
        rows.step(1);
        faults(&mut kernel);
        faults(&mut rows);
        for name in ["main::Pos", "main::Vel", "main::Spin"] {
            let (a, b) = (
                records(&kernel.world().store(), name),
                records(&rows.world().store(), name),
            );
            assert_eq!(a, b, "{name}");
        }
        // The same pages and stamps: the world hashes the same (a snapshot's
        // hash covers the build too, which differs).
        assert_eq!(kernel.world().store().hash(), rows.world().store().hash());
    }
    // Something moved: the even entities by their velocity.
    let mut pos = records(&kernel.world().store(), "main::Pos");
    pos.sort_by_key(|(id, _)| id.index());
    assert_eq!(f32::from_bits(pos[0].1[0] as u32), 2.5);
    assert_eq!(f32::from_bits(pos[1].1[0] as u32), 1.0);
}

#[test]
fn a_loop_setting_its_rows_writes_what_update_does() {
    // Both loops of `BY_FOR` became kernels; the first of `BY_LOOP`'s did.
    assert_eq!(module(BY_FOR).kernels().len(), 2);
    assert_eq!(module(BY_LOOP).kernels().len(), 1);
    let mut games = [game(BY_QUERY), game(BY_FOR), game(BY_LOOP)];
    for _ in 0..5 {
        for g in &mut games {
            g.step(1);
            faults(g);
        }
        for name in ["main::Pos", "main::Spin"] {
            let a = records(&games[0].world().store(), name);
            for g in &games[1..] {
                assert_eq!(a, records(&g.world().store(), name), "{name}");
            }
        }
        let hash = games[0].world().store().hash();
        assert!(games.iter().all(|g| g.world().store().hash() == hash));
    }
}

/// A `continue` nested in an `if` skips what follows that `if` too: the
/// first loop, where something does, stays a loop; the second, where the
/// nested `if` ends the body, lowers.
const NESTED: &str = r#"
export system Move implements Startup + FixedUpdate {
    STARTUP

    action fixed_update(frame: FixedFrame) {
        for (id, (p, v)) in frame.world.query::<(Pos, Vel)>() {
            if p.x > 100.0f32 {
                if v.y < 0.3f32 { continue }
                frame.world.set(id, Vel { x: v.x + 1.0f32, y: v.y })
            }
            frame.world.set(id, Pos { x: p.x + v.x, y: p.y })
        }
        for (id, (p, v)) in frame.world.query::<(Pos, Vel)>() {
            frame.world.set(id, Pos { x: p.x, y: p.y + 1.0f32 })
            if p.x > 50.0f32 {
                if v.y < 0.2f32 { continue }
                frame.world.set(id, Vel { x: v.x, y: v.y + 1.0f32 })
            }
        }
    }
}
"#;

#[test]
fn a_nested_continue_skips_the_rest_of_the_body() {
    // Reading the id past its `set`s keeps both loops loops.
    let looped = NESTED.replace("frame.world.set(id,", "let me = id\n frame.world.set(me,");
    assert_eq!(module(NESTED).kernels().len(), 1);
    assert_eq!(module(&looped).kernels().len(), 0);
    let mut games = [game(NESTED), game(&looped)];
    for _ in 0..3 {
        for g in &mut games {
            g.step(1);
            faults(g);
        }
        for name in ["main::Pos", "main::Vel"] {
            let a = records(&games[0].world().store(), name);
            assert_eq!(a, records(&games[1].world().store(), name), "{name}");
        }
    }
    // An entity past 100 with a slow `y` kept its place.
    let pos = records(&games[0].world().store(), "main::Pos");
    let at = |i: u32| pos.iter().find(|(id, _)| id.index() == i).unwrap().1[0];
    assert_eq!(f32::from_bits(at(102) as u32), 102.0);
    assert_eq!(f32::from_bits(at(400) as u32), 406.0);
}

#[test]
fn a_query_compiles_its_update_closures_to_kernels() {
    let module = module(BY_QUERY);
    assert_eq!(module.kernels().len(), 2);
    let pos = &module.kernels()[0];
    assert_eq!((pos.inputs, pos.outputs), (2, 1));
    // No branch: every row costs the closure's instructions alike; the
    // spin's `if` bills each arm to the rows that take it.
    assert!(
        pos.bill.arms.is_empty() && pos.bill.base > 0,
        "{:?}",
        pos.bill
    );
    let spin = &module.kernels()[1];
    assert_eq!(spin.bill.arms.len(), 2, "{:?}", spin.bill);
    let round = Module::decode(&module.encode()).expect("decodes");
    assert_eq!(round.kernels(), module.kernels());
}

/// A dear arm and a cheap one, each row taking one.
const DEAR: &str = r#"
export system Move implements Startup + FixedUpdate {
    STARTUP

    action fixed_update(frame: FixedFrame) {
        frame.world.query::<Spin>().update(|s| Spin {
            at: s.at,
            rate: if s.on { s.rate * 1.5f32 * 1.5f32 * 1.5f32 * 1.5f32 * 1.5f32 * 1.5f32 } else { s.rate },
            on: s.on,
            n: s.n
        })
    }
}
"#;

/// A row pays for the arm it takes, not both: the more rows take the dear
/// arm, the more the tick costs.
#[test]
fn a_kernel_bills_a_row_the_arm_it_takes() {
    let fuel = |on: &str| {
        let mut g = game(&DEAR.replace("STARTUP", &STARTUP.replace("on: i % 2 == 0", on)));
        g.step(1);
        faults(&mut g);
        g.counters().tick_fuel
    };
    let (none, half, all) = (fuel("on: false"), fuel("on: i % 2 == 0"), fuel("on: true"));
    assert!(none < half && half < all, "{none} {half} {all}");
    // The same rows, each arm's cost apart: half the dear rows, half the
    // difference.
    assert_eq!(all - half, half - none, "{none} {half} {all}");
}

const FILTERS: &str = r#"
export system Move implements Startup + FixedUpdate {
    STARTUP

    action fixed_update(frame: FixedFrame) {
        frame.world.query::<(Pos, Vel)>().update(|(p, v)| Pos { x: p.x + v.x, y: p.y })
    }
}

export system Count implements FixedUpdate {
    action fixed_update(frame: FixedFrame) {
        let world = frame.world
        let moving = world.query::<Pos>().with::<Vel>().count()
        let still = world.query::<Pos>().without::<Vel>().count()
        let mut both = 0
        let mut sum = 0
        for (id, row) in world.query::<(Pos, Spin)>().with::<Vel>() {
            let (p, s) = row
            both += 1
            sum += s.n
        }
        let changed = world.query::<Pos>().changed().count()
        if world.query::<Seen>().count() == 0 {
            let id = world.create()
            world.set(id, Seen { n: moving * 1000000 + still * 1000 + both })
        } else {
            world.query::<Seen>().update(|s| Seen { n: changed * 1000000 + sum })
        }
    }
}
"#;

#[test]
fn filters_count_and_iterate_the_rows_they_keep() {
    let mut game = game(FILTERS);
    game.step(1);
    faults(&mut game);
    {
        let store = game.world().store();
        let seen = records(&store, "main::Seen");
        // 500 move, 500 do not; of the multiples of 6 (both even and of 3),
        // 167 hold all three.
        assert_eq!(seen[0].1, [500_000_000 + 500_000 + 167]);
    }
    game.step(1);
    faults(&mut game);
    let store = game.world().store();
    let seen = records(&store, "main::Seen");
    // On the second tick, `changed` counts the 500 `Pos` `Move` moved since
    // `Count` last ran; the sum of `n` over the multiples of 6 below 1000 is
    // 83166.
    assert_eq!(seen[0].1, [500 * 1_000_000 + 83166]);
}

const EVERY_OTHER: &str = r#"
@every(2)
export system Count implements FixedUpdate {
    action fixed_update(frame: FixedFrame) {
        let world = frame.world
        let changed = world.query::<Pos>().changed().count()
        if world.query::<Seen>().count() == 0 {
            let id = world.create()
            world.set(id, Seen { n: changed })
        } else {
            world.query::<Seen>().update(|s| Seen { n: changed })
        }
    }
}

export system Bump implements Startup + FixedUpdate {
    state t = 0

    STARTUP

    action fixed_update(frame: FixedFrame) {
        let at = t as F32
        frame.world.query::<Pos>().update(|p| Pos { x: p.x, y: if p.x == at { p.y + 1.0f32 } else { p.y } })
        t += 1
    }
}
"#;

/// A system of `@every(2)` sees the rows changed on both ticks since it
/// last ran, the one it skipped too.
#[test]
fn changed_of_a_system_every_other_tick_looks_back_to_its_last_run() {
    let mut game = game(EVERY_OTHER);
    game.step(8);
    faults(&mut game);
    let store = game.world().store();
    let seen = records(&store, "main::Seen");
    // `Bump` runs after it and moves one row a tick.
    assert_eq!(seen[0].1, [2]);
}

fn errors(system: &str) -> Vec<String> {
    compile(system)
        .errors()
        .map(|d| format!("{} {}", d.code, d.message))
        .collect()
}

#[test]
fn an_update_closure_with_no_kernel_form_is_e2201() {
    let cases = [
        (
            "frame.world.query::<Pos>().update(|p| Pos { x: viso::math::clamp(p.x as F64, 0.0, 1.0) as F32, y: p.y })",
            "has no lane form",
        ),
        (
            "let f = |p: Pos| p\n        frame.world.query::<Pos>().update(f)",
            "pass the closure itself",
        ),
        (
            "frame.world.query::<Pos>().update(|p| Vel { x: p.x, y: p.y })",
            "which its row does not hold",
        ),
        (
            "frame.world.query::<Pos>().update(|p| Pos { x: helper(p.x), y: p.y })",
            "",
        ),
        (
            "frame.world.query::<Pos>().update(|p| Pos { x: sine(p.x), y: p.y })",
            "has no lane form",
        ),
        (
            "frame.world.query::<(Pos, Pos)>().count()",
            "names `Pos` twice",
        ),
        (
            "frame.world.query::<Pos>().update(|p| Pos { x: p.x, y: if p.x > 0.0f32 { p.y } else { p.y } })",
            "",
        ),
    ];
    for (body, expect) in cases {
        let system = format!(
            "fn helper(x: F32) -> F32 {{ x * 2.0f32 }}\nfn sine(x: F32) -> F32 {{ viso::math::clamp(x as F64, 0.0, 1.0) as F32 }}\nexport system S implements FixedUpdate {{\n    action fixed_update(frame: FixedFrame) {{\n        {body}\n    }}\n}}\n"
        );
        let errors = errors(&system);
        if expect.is_empty() {
            assert!(errors.is_empty(), "{body} is a kernel: {errors:#?}");
            continue;
        }
        assert!(
            errors
                .iter()
                .any(|e| e.starts_with("E2") && e.contains(expect)),
            "{body}: {errors:#?}"
        );
    }
}

const OVERFLOW: &str = r#"
export system Bump implements Startup + FixedUpdate {
    STARTUP

    action fixed_update(frame: FixedFrame) {
        frame.world.query::<Pos>().update(|p| Pos { x: p.x + 1.0f32, y: p.y })
        frame.world.query::<Spin>().update(|s| Spin { at: s.at, rate: s.rate, on: s.on, n: s.n * 9223372036854775807 })
    }
}
"#;

#[test]
fn a_kernel_fault_undoes_the_hook() {
    let mut game = game(OVERFLOW);
    let before = records(&game.world().store(), "main::Pos");
    game.step(1);
    let faults = game.take_faults();
    assert_eq!(faults.len(), 1, "{faults:#?}");
    let message = format!("{:?}", faults[0]);
    assert!(message.contains("overflowed"), "{message}");
    // The first update of the faulting hook is undone too.
    assert_eq!(records(&game.world().store(), "main::Pos"), before);
}

#[test]
fn a_cursor_loop_reads_the_rows_as_the_loop_began() {
    let cursor = module(BY_CURSOR);
    assert_eq!(cursor.kernels().len(), 0);
    let imports: Vec<&str> = cursor.natives().iter().map(|n| &*n.path).collect();
    assert!(
        imports.contains(&"viso::game::QueryCursor::next"),
        "{imports:?}"
    );
    assert!(!imports.contains(&"viso::game::Query::rows"), "{imports:?}");
    let mut games = [game(BY_CURSOR), game(BY_EACH)];
    for _ in 0..4 {
        for g in &mut games {
            g.step(1);
            faults(g);
        }
        for name in ["main::Pos", "main::Spin", "main::Seen"] {
            let a = records(&games[0].world().store(), name);
            assert_eq!(a, records(&games[1].world().store(), name), "{name}");
        }
    }
    let seen = records(&games[0].world().store(), "main::Seen");
    assert_eq!(seen.len(), 1);
    assert!(seen[0].1[0] > 200, "{seen:?}");
}

#[test]
fn a_cursor_loop_sets_its_rows_through_the_cursor() {
    let cursor = module(SETS_BY_CURSOR);
    let imports: Vec<&str> = cursor.natives().iter().map(|n| &*n.path).collect();
    for path in [
        "viso::game::QueryCursor::set",
        "viso::game::QueryCursor::put2",
        "viso::game::QueryCursor::put4",
    ] {
        assert!(imports.contains(&path), "{path}: {imports:?}");
    }
    assert!(!imports.contains(&"viso::game::World::set"), "{imports:?}");
    // It writes `Pos` and `Spin` and reads them: no more.
    let system = &cursor.systems()[0];
    let at = system
        .hooks
        .iter()
        .position(|(_, chunk)| {
            cursor.chunks()[*chunk as usize]
                .name
                .ends_with("fixed_update")
        })
        .expect("the hook");
    let tick = &system.access[at];
    assert!(!tick.all);
    assert_eq!(tick.writes.len(), 2, "{tick:?}");
    let mut games = [game(SETS_BY_CURSOR), game(SETS_BY_EACH)];
    for _ in 0..6 {
        for g in &mut games {
            g.step(1);
            faults(g);
        }
        for name in ["main::Pos", "main::Spin"] {
            let a = records(&games[0].world().store(), name);
            assert_eq!(a, records(&games[1].world().store(), name), "{name}");
        }
        assert_eq!(
            games[0].world().store().hash(),
            games[1].world().store().hash()
        );
    }
}

#[test]
fn source_cannot_open_a_cursor() {
    let errors = errors(
        r#"
export system Peek implements FixedUpdate {
    action fixed_update(frame: FixedFrame) {
        let c = frame.world.query::<Pos>().cursor([0])
    }
}
"#,
    );
    assert!(
        errors.iter().any(|e| e.contains("no method `cursor`")),
        "{errors:?}"
    );
}

#[test]
fn each_hook_says_what_it_reaches() {
    let query = module(BY_QUERY);
    let system = &query.systems()[0];
    let named = |types: &[(viso_behavior::Text, u32)]| -> Vec<String> {
        types.iter().map(|(d, k)| format!("{d}:{k}")).collect()
    };
    let hook = |name: &str| {
        let i = system
            .hooks
            .iter()
            .position(|(_, chunk)| query.chunks()[*chunk as usize].name.ends_with(name))
            .expect("the hook");
        &system.access[i]
    };
    // The startup creates entities: anything.
    assert!(hook("startup").all);
    // The tick reads `Vel` and writes `Pos` and `Spin` (keys 0, 1, 2).
    let tick = hook("fixed_update");
    assert!(!tick.all);
    assert_eq!(named(&tick.reads), ["Component:1"]);
    assert_eq!(named(&tick.writes), ["Component:0", "Component:2"]);
    // A loop's reads and sets, through a function it calls.
    let looped = module(BY_LOOP);
    let tick = &looped.systems()[0].access[1];
    assert_eq!(named(&tick.reads), ["Component:1"]);
    assert_eq!(named(&tick.writes), ["Component:0", "Component:2"]);
}
