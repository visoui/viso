//! A warm tick of the paged store allocates nothing, even with a ring of
//! revisions held: a write copies a held page from the pool, a dropped one
//! goes back, a revision taken into a ring slot reuses its page tables, and
//! spawns, despawns, events, hashing and a hook's updates keep their
//! buffers.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use viso_game::storage::{Stamp, Store, UndoLog};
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

viso_game::component! {
    "alloc::Pos",
    pub struct Pos { pub at: Vec3 }
}

viso_game::component! {
    "alloc::Hit",
    pub struct Hit { pub damage: i32 }
}

fn tick(
    s: &mut Store,
    ring: &mut [Store],
    n: u64,
    scratch: &mut Vec<u8>,
    ids: &mut [viso_game::EntityId],
    log: &mut UndoLog,
) {
    ring[n as usize % ring.len()].clone_from(s);
    s.set_stamp(Stamp(n));
    for k in 0..200 {
        let id = ids[((n % 100) as usize * 37 + k * 101) % ids.len()];
        if let Some(mut p) = s.get_mut::<Pos>(id) {
            p.at.x += 1.0;
        }
    }
    // Churn: the same number of entities leaves and comes, over the same
    // spread of slots each tick, so the pages held settle.
    for k in 0..20 {
        let at = k * 1000 + (n % 50) as usize;
        s.despawn(ids[at]);
        ids[at] = s.spawn(Pos {
            at: Vec3::new(k as f32, 0.0, 0.0),
        });
    }
    for k in 0..10 {
        s.send(Hit { damage: k });
    }
    // A hook's update of every row, typed and by bytes, into fresh pages.
    let pos = s.component::<Pos>().expect("registered");
    let mut txn = s.transaction(log, Stamp(n));
    txn.update_as::<Pos, ()>(|_, _, new| {
        new.at.y += 1.0;
        Ok(())
    })
    .unwrap();
    txn.update::<()>(pos, |_, _, new| {
        new[8] ^= 1;
        Ok(())
    })
    .unwrap();
    txn.commit();
    s.drop_events_before(Stamp(n.saturating_sub(2)));
    std::hint::black_box(s.hash_with(scratch));
}

#[test]
fn a_warm_tick_allocates_nothing_with_a_ring_of_revisions() {
    let mut s = Store::new();
    let mut ids: Vec<_> = (0..20_000)
        .map(|i| {
            s.spawn(Pos {
                at: Vec3::new(i as f32, 0.0, 0.0),
            })
        })
        .collect();
    let mut ring: Vec<Store> = (0..8).map(|_| s.clone()).collect();
    let mut scratch = Vec::new();
    let mut log = UndoLog::new();
    // Warm through every period of the pattern: the writes (100 ticks), the
    // churn (50), the ring (8) and the event pages (about 100).
    for n in 1..300 {
        tick(&mut s, &mut ring, n, &mut scratch, &mut ids, &mut log);
    }
    MEASURING.with(|m| m.set(true));
    for n in 300..500 {
        tick(&mut s, &mut ring, n, &mut scratch, &mut ids, &mut log);
    }
    MEASURING.with(|m| m.set(false));
    assert_eq!(ALLOCATIONS.with(Cell::get), 0);
    assert_eq!(s.len(), 20_000);
}
