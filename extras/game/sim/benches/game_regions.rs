//! A store of 1M entities in two component sets, spread over a square of
//! regions: what a revision, the hash, holding a revision while writing one
//! row and hashing (directly, and from a Rust system's query), and
//! iterating every row cost as the region count grows.
//!
//! Run release: `cargo bench -p viso-game --bench game_regions`.

use std::alloc::{GlobalAlloc, Layout, System};
use std::hint::black_box;
use std::sync::atomic::{AtomicUsize, Ordering};

use criterion::{Criterion, criterion_group, criterion_main};
use viso_game::schedule::{FixedUpdate, Query, Res, Schedule};
use viso_game::storage::{RegionGrid, Resource, Stamp, Store};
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

criterion_group! {
    name = regions;
    config = Criterion::default().sample_size(20);
    targets = bench
}
criterion_main!(regions);
