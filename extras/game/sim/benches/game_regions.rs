//! A store of 1M entities in two component sets, spread over a square of
//! regions: what a revision, the hash, holding a revision while writing one
//! row and hashing (directly, and from a Rust system's query), and
//! iterating every row cost as the region count grows; and a system moving
//! every row of 1M in 400 regions, every region active against 9 of them;
//! and a spatial query of a box in one region of 400, by the pages' cached
//! bounds against row by row.
//!
//! Run release: `cargo bench -p viso-game --bench game_regions`.

use std::alloc::{GlobalAlloc, Layout, System};
use std::hint::black_box;
use std::sync::atomic::{AtomicUsize, Ordering};

use criterion::{Criterion, criterion_group, criterion_main};
use viso_game::schedule::{FixedUpdate, IntoConfig, Query, Res, Schedule};
use viso_game::storage::{Activities, Activity, RegionGrid, Resource, Stamp, Store};
use viso_math::Vec3;

viso_game::component! {
    "bench::Pos",
    pub struct Pos { pub at: Vec3 }
}

viso_game::component! {
    "bench::Vel",
    pub struct Vel { pub v: Vec3 }
}

/// The entity the system writes.
#[derive(Clone)]
struct Target(viso_game::EntityId);

impl Resource for Target {
    const NAME: &'static str = "bench::Target";
}

fn nudge(mut q: Query<&mut Pos>, target: Res<Target>) {
    if let Some(mut p) = q.get_mut(target.0) {
        p.at.y += 1.0;
    }
}

fn drift(mut q: Query<&mut Pos>) {
    q.for_each(|p| p.at.y += 0.001);
}

/// The system allocator, counting the bytes live.
struct Counting;

static LIVE: AtomicUsize = AtomicUsize::new(0);

// SAFETY: forwards to the system allocator, counting what it hands out.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        LIVE.fetch_add(layout.size(), Ordering::Relaxed);
        // SAFETY: the caller's.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size(), Ordering::Relaxed);
        // SAFETY: the caller's.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOC: Counting = Counting;

const N: usize = 1_000_000;
const CELL: f32 = 64.0;

/// 1M entities over `side` × `side` cells (none when `side` is 0), every
/// other one moving.
fn world(side: u32) -> (Store, Vec<viso_game::EntityId>) {
    let mut s = Store::new();
    let pos = s.register::<Pos>().unwrap();
    s.register::<Vel>().unwrap();
    if side > 0 {
        s.set_grid(Some(RegionGrid::new(CELL, pos, 0)));
    }
    let cells = side.max(1) as usize;
    let ids = (0..N)
        .map(|i| {
            let cell = (i / 2) % (cells * cells);
            let (cx, cz) = ((cell % cells) as f32, (cell / cells) as f32);
            let at = Vec3::new((cx + 0.5) * CELL, 0.0, (cz + 0.5) * CELL);
            if i % 2 == 0 {
                s.spawn((Pos { at }, Vel { v: Vec3::ZERO }))
            } else {
                s.spawn((Pos { at },))
            }
        })
        .collect();
    s.set_stamp(Stamp(1));
    s.regroup();
    (s, ids)
}

fn bench(c: &mut Criterion) {
    let mut flat = 0;
    for (name, side) in [("none", 0), ("100", 10), ("400", 20), ("3600", 60)] {
        let before = LIVE.load(Ordering::Relaxed);
        let (mut s, ids) = world(side);
        // What the store holds, ids aside, beyond the world without regions.
        let held = LIVE.load(Ordering::Relaxed) - before - ids.capacity() * 8;
        if side == 0 {
            flat = held;
        } else {
            let regions = (side * side) as usize;
            eprintln!(
                "regions/{name}: {} MB held, {} bytes a region over none",
                held / 1_000_000,
                (held.saturating_sub(flat)) / regions
            );
        }
        let mut stamp = 1;
        s.hash();
        let mut g = c.benchmark_group(format!("regions/{name}"));
        g.bench_function("revision", |b| b.iter_with_large_drop(|| s.clone()));
        g.bench_function("hash", |b| b.iter(|| black_box(s.hash())));
        g.bench_function("hold_write_one_hash", |b| {
            b.iter_with_large_drop(|| {
                let held = s.clone();
                stamp += 1;
                s.set_stamp(Stamp(stamp));
                s.get_mut::<Pos>(ids[stamp as usize % N]).unwrap().at.y += 1.0;
                black_box(s.hash());
                held
            })
        });
        let mut sched = Schedule::new();
        sched.add_systems(FixedUpdate, nudge);
        g.bench_function("hold_system_write_one_hash", |b| {
            b.iter_with_large_drop(|| {
                let held = s.clone();
                stamp += 1;
                s.insert_resource(Target(ids[stamp as usize % N]));
                sched.run::<FixedUpdate>(&mut s, stamp).unwrap();
                black_box(s.hash());
                held
            })
        });
        g.bench_function("iterate", |b| {
            b.iter(|| {
                let mut acc = 0.0f32;
                s.each::<Pos>(|_, p| acc += p.at.x);
                black_box(acc)
            })
        });
        g.finish();
        eprintln!("regions/{name}: {} tables", s.tables());
    }
}

/// A system writing every row it yields, over 1M rows in 400 regions: all
/// active, 9 active, and 9 active with 16 reduced around them (one tick in 4).
fn activity(c: &mut Criterion) {
    let (mut s, _) = world(20);
    let mut sched = Schedule::new();
    sched.add_systems(FixedUpdate, drift);
    let around = |r: i32| {
        (10 - r..=10 + r)
            .flat_map(move |x| (10 - r..=10 + r).map(move |z| (x, z)))
            .map(|(x, z)| RegionGrid::region(x, z))
    };
    let mut g = c.benchmark_group("activity/400");
    let mut tick = 1;
    for (name, activity) in [
        ("all_active", None),
        (
            "9_active",
            Some((around(1).collect::<Vec<_>>(), Vec::new())),
        ),
        (
            "9_active_16_reduced",
            Some((
                around(1).collect(),
                around(2).filter(|r| !around(1).any(|a| a == *r)).collect(),
            )),
        ),
    ] {
        match activity {
            None => {
                s.remove_resource::<Activities>();
            }
            Some((active, reduced)) => {
                let mut a = Activities::new(Activity::Dormant, 4);
                a.set_all(
                    0,
                    active
                        .into_iter()
                        .map(|r| (r, Activity::Active))
                        .chain(reduced.into_iter().map(|r| (r, Activity::Reduced))),
                    Activity::Dormant,
                );
                s.insert_resource(a);
            }
        }
        g.bench_function(name, |b| {
            b.iter(|| {
                tick += 1;
                s.set_stamp(Stamp::at(tick, 1, 0));
                sched.run::<FixedUpdate>(&mut s, tick).unwrap();
            })
        });
    }
    g.finish();
}

/// The box the spatial benches look in: 40 m across, in one cell.
const BOX: (Vec3, Vec3) = (Vec3::new(650.0, -1.0, 650.0), Vec3::new(690.0, 1.0, 690.0));

fn in_box(at: Vec3) -> bool {
    let (min, max) = BOX;
    (min.x..=max.x).contains(&at.x)
        && (min.y..=max.y).contains(&at.y)
        && (min.z..=max.z).contains(&at.z)
}

fn near_by_pages(mut q: Query<&viso_game::Transform>) {
    let mut n = 0u32;
    q.for_each_within(BOX.0, BOX.1, |_| n += 1);
    black_box(n);
}

fn near_by_rows(mut q: Query<&viso_game::Transform>) {
    let mut n = 0u32;
    q.for_each(|t| n += u32::from(in_box(t.at)));
    black_box(n);
}

/// Moves one row of the box's cell a tick: its page's bounds go.
fn nudge_one(mut q: Query<&mut viso_game::Transform>, target: Res<Target>) {
    if let Some(mut t) = q.get_mut(target.0) {
        t.at.y = -t.at.y;
    }
}

/// A box query over 1M placed rows in 400 regions: through the pages'
/// cached bounds, warm and with one page written each time, against
/// testing every row.
fn spatial(c: &mut Criterion) {
    let mut s = Store::new();
    let pos = s.register::<viso_game::Transform>().unwrap();
    s.set_grid(Some(RegionGrid::new(CELL, pos, 0)));
    let cells = 20usize;
    let mut seed = 0x9e37_79b9_u32;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed as f32 / u32::MAX as f32
    };
    let ids: Vec<_> = (0..N)
        .map(|i| {
            let cell = i % (cells * cells);
            let (cx, cz) = ((cell % cells) as f32, (cell / cells) as f32);
            let at = Vec3::new((cx + next()) * CELL, 0.0, (cz + next()) * CELL);
            s.spawn((viso_game::Transform::at(at),))
        })
        .collect();
    s.set_stamp(Stamp(1));
    s.regroup();
    let target = ids
        .iter()
        .copied()
        .find(|&id| in_box(s.get::<viso_game::Transform>(id).unwrap().at))
        .expect("a row in the box");
    s.insert_resource(Target(target));
    let mut g = c.benchmark_group("spatial/400");
    let mut tick = 1;
    let mut by_pages = Schedule::new();
    by_pages.add_systems(FixedUpdate, near_by_pages);
    let mut by_rows = Schedule::new();
    by_rows.add_systems(FixedUpdate, near_by_rows);
    let mut written = Schedule::new();
    written.add_systems(FixedUpdate, nudge_one);
    written.add_systems(FixedUpdate, near_by_pages.after(nudge_one));
    for (name, sched) in [
        ("box_by_pages", &mut by_pages),
        ("box_by_rows", &mut by_rows),
        ("box_by_pages_one_written", &mut written),
    ] {
        g.bench_function(name, |b| {
            b.iter(|| {
                tick += 1;
                s.set_stamp(Stamp::at(tick, 1, 0));
                sched.run::<FixedUpdate>(&mut s, tick).unwrap();
            })
        });
    }
    g.finish();
}

criterion_group! {
    name = regions;
    config = Criterion::default().sample_size(20);
    targets = bench, activity, spatial
}
criterion_main!(regions);
