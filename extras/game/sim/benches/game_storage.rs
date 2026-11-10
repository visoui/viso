//! The paged store against the baseline (`game_baseline`): 100k entities of
//! a position and a velocity, and what a revision, a write after it and the
//! hash cost when a tick writes one entity or all of them.
//!
//! Run release: `cargo bench -p viso-game --bench game_storage`.

use criterion::{Criterion, criterion_group, criterion_main};
use viso_game::schedule::{FixedUpdate, Query, Schedule};
use viso_game::storage::{Stamp, Store, UndoLog};
use viso_math::Vec3;

viso_game::component! {
    "bench::Pos",
    pub struct Pos { pub at: Vec3 }
}

viso_game::component! {
    "bench::Vel",
    pub struct Vel { pub v: Vec3 }
}

const N: usize = 100_000;

fn movement(mut q: Query<(&mut Pos, &Vel)>) {
    for (mut p, v) in q.iter_mut() {
        p.at += v.v * (1.0 / 60.0);
    }
}

fn movement_pages(mut q: Query<(&mut Pos, &Vel)>) {
    for page in q.pages_mut() {
        for (mut p, v) in page.iter_mut() {
            p.at += v.v * (1.0 / 60.0);
        }
    }
}

fn sum_iter(q: Query<(&Pos, &Vel)>, mut out: viso_game::schedule::ResMut<Out>) {
    let mut acc = [0.0f32; 4];
    for (k, (p, v)) in q.iter().enumerate() {
        acc[k & 3] += p.at.x + v.v.y;
    }
    out.0 = acc.iter().sum();
}

#[derive(Clone, Default)]
struct Out(f32);

impl viso_game::storage::Resource for Out {
    const NAME: &'static str = "bench::Out";
}

fn movement_par(mut q: Query<(&mut Pos, &Vel)>) {
    q.par_pages(|page| {
        for (mut p, v) in page.iter_mut() {
            p.at += v.v * (1.0 / 60.0);
        }
    });
}

/// Borrows every position mutably and changes none: a clamp no row is
/// past.
fn clamp_none(mut q: Query<&mut Pos>) {
    for mut p in q.iter_mut() {
        if p.at.y > 1.0e9 {
            p.at.y = 1.0e9;
        }
    }
}

fn movement_each(mut q: Query<(&mut Pos, &Vel)>) {
    q.for_each(|(p, v)| p.at += v.v * (1.0 / 60.0));
}

fn world() -> (Store, Vec<viso_game::EntityId>) {
    let mut s = Store::new();
    let ids = (0..N)
        .map(|i| {
            let x = i as f32;
            s.spawn((
                Pos {
                    at: Vec3::new(x, 0.0, 0.0),
                },
                Vel {
                    v: Vec3::new(0.0, 1.0, 0.0),
                },
            ))
        })
        .collect();
    (s, ids)
}

fn bench(c: &mut Criterion) {
    c.bench_function("storage/spawn_100k", |b| b.iter(world));
    c.bench_function("storage/spawn_batch_100k", |b| {
        b.iter(|| {
            let mut s = Store::new();
            let mut ids = Vec::with_capacity(N);
            s.spawn_batch(
                (0..N).map(|i| {
                    (
                        Pos {
                            at: Vec3::new(i as f32, 0.0, 0.0),
                        },
                        Vel {
                            v: Vec3::new(0.0, 1.0, 0.0),
                        },
                    )
                }),
                &mut ids,
            );
            (s, ids)
        })
    });

    let (mut s, ids) = world();
    let mut stamp = 1;
    c.bench_function("storage/revision", |b| b.iter(|| s.clone()));
    c.bench_function("storage/revision_kept", |b| {
        b.iter_with_large_drop(|| s.clone())
    });
    let mut slot = s.clone();
    c.bench_function("storage/revision_into_ring_slot", |b| {
        b.iter(|| slot.clone_from(&s))
    });
    drop(slot);
    c.bench_function("storage/revision_then_write_one", |b| {
        b.iter(|| {
            let kept = s.clone();
            stamp += 1;
            s.set_stamp(Stamp(stamp));
            s.get_mut::<Pos>(ids[stamp as usize % N]).unwrap().at.y += 1.0;
            kept
        })
    });
    c.bench_function("storage/hash_after_write_one", |b| {
        b.iter(|| {
            stamp += 1;
            s.set_stamp(Stamp(stamp));
            s.get_mut::<Pos>(ids[stamp as usize % N]).unwrap().at.y += 1.0;
            s.hash()
        })
    });
    c.bench_function("storage/move_all", |b| {
        b.iter(|| {
            stamp += 1;
            s.set_stamp(Stamp(stamp));
            let t = s
                .matching(&[s.component::<Vel>().unwrap()], &[])
                .next()
                .unwrap();
            for p in 0..s.table(t).pages() {
                let vel: Vec<Vec3> = s
                    .table(t)
                    .column::<Vel>(p)
                    .unwrap()
                    .iter()
                    .map(|v| v.v)
                    .collect();
                for (pos, v) in s.column_mut::<Pos>(t, p).unwrap().iter_mut().zip(vel) {
                    pos.at += v * (1.0 / 60.0);
                }
            }
        })
    });
    c.bench_function("storage/revision_then_move_all", |b| {
        b.iter(|| {
            let kept = s.clone();
            stamp += 1;
            s.set_stamp(Stamp(stamp));
            s.each_mut::<Pos>(|_, p| p.at.y += 1.0 / 60.0);
            kept
        })
    });
    c.bench_function("storage/hash_after_move_all", |b| {
        b.iter(|| {
            stamp += 1;
            s.set_stamp(Stamp(stamp));
            s.each_mut::<Pos>(|_, p| p.at.y += 1.0 / 60.0);
            s.hash()
        })
    });
    // The same full write while the main thread holds the two latest
    // published revisions, as in the threaded mode: every written page is
    // copied once per tick.
    let mut published = (s.clone(), s.clone());
    c.bench_function("storage/move_all_threaded", |b| {
        b.iter(|| {
            published = (std::mem::replace(&mut published.1, s.clone()), s.clone());
            stamp += 1;
            s.set_stamp(Stamp(stamp));
            s.each_mut::<Pos>(|_, p| p.at.y += 1.0 / 60.0);
        })
    });
    drop(published);
    // A read whose rows are independent, and the column slices read with
    // four accumulators: what `each` costs per row, apart from the latency
    // of one float sum chained through every row.
    c.bench_function("storage/each_count", |b| {
        b.iter(|| {
            let mut n = 0u32;
            s.each::<Pos>(|_, p| n += u32::from(p.at.x > 50_000.0));
            n
        })
    });
    c.bench_function("storage/pages_sum4", |b| {
        b.iter(|| {
            let mut acc = [0.0f32; 4];
            for (_, col) in s.pages::<Pos>() {
                let (quads, rest) = col.as_chunks::<4>();
                for q in quads {
                    for (a, v) in acc.iter_mut().zip(q) {
                        *a += v.at.x;
                    }
                }
                for v in rest {
                    acc[0] += v.at.x;
                }
            }
            acc.iter().sum::<f32>()
        })
    });
    c.bench_function("storage/each", |b| {
        b.iter(|| {
            let mut sum = 0.0f32;
            s.each::<Pos>(|_, p| sum += p.at.x);
            sum
        })
    });
    for (name, kind) in [
        ("schedule/move_all_query", 0),
        ("schedule/move_all_pages", 1),
        ("schedule/move_all_for_each", 2),
    ] {
        let mut sched = Schedule::new();
        match kind {
            0 => sched.add_systems(FixedUpdate, movement),
            1 => sched.add_systems(FixedUpdate, movement_pages),
            _ => sched.add_systems(FixedUpdate, movement_each),
        }
        let mut tick = 1;
        c.bench_function(name, |b| {
            b.iter(|| {
                tick += 1;
                sched.run::<FixedUpdate>(&mut s, tick).unwrap();
            })
        });
    }
    // The cost of a page taken for a write when a revision shares it: the
    // same system, with and without a revision held across the tick, as a
    // rollback ring holds one.
    for held in [false, true] {
        let mut sched = Schedule::new();
        sched.add_systems(FixedUpdate, clamp_none);
        let mut tick = 1;
        let name = match held {
            false => "schedule/borrow_all_change_none",
            true => "schedule/borrow_all_change_none_held",
        };
        c.bench_function(name, |b| {
            b.iter(|| {
                tick += 1;
                let revision = held.then(|| s.clone());
                sched.run::<FixedUpdate>(&mut s, tick).unwrap();
                drop(revision);
            })
        });
    }
    c.bench_function("storage/revision_dropped", |b| b.iter(|| drop(s.clone())));
    s.insert_resource(Out(0.0));
    {
        let mut sched = Schedule::new();
        sched.add_systems(FixedUpdate, sum_iter);
        let mut tick = 1;
        c.bench_function("schedule/read_all_iter", |b| {
            b.iter(|| {
                tick += 1;
                sched.run::<FixedUpdate>(&mut s, tick).unwrap();
            })
        });
    }
    for threads in [1, 4, 8] {
        let mut sched = Schedule::new();
        sched.set_threads(threads);
        sched.add_systems(FixedUpdate, movement_par);
        let mut tick = 1;
        // Held awake, as between the phases of a tick; parked, as the
        // first phase of a tick finds the workers.
        for held in [true, false] {
            sched.hold_awake(held);
            let name = match held {
                true => format!("schedule/move_all_par_pages_{threads}"),
                false => format!("schedule/move_all_par_pages_{threads}_parked"),
            };
            c.bench_function(&name, |b| {
                b.iter(|| {
                    tick += 1;
                    sched.run::<FixedUpdate>(&mut s, tick).unwrap();
                })
            });
        }
    }
    let pos = s.component::<Pos>().unwrap();
    let mut log = UndoLog::new();
    // Each write changes its row: a record written unchanged is no write.
    for (name, step, n, abort) in [
        ("txn/write_1k_commit", 100, 1000, false),
        ("txn/write_1k_abort", 100, 1000, true),
        ("txn/write_seq_10k_commit", 1, 10_000, false),
    ] {
        c.bench_function(name, |b| {
            b.iter(|| {
                stamp += 1;
                let x = stamp as f32;
                let mut txn = s.transaction(&mut log, Stamp(stamp));
                for &id in ids.iter().step_by(step).take(n) {
                    txn.set_field(id, pos, 0, Vec3::new(x, 2.0, 3.0));
                }
                match abort {
                    true => txn.abort(),
                    false => txn.commit(),
                }
            })
        });
    }
    c.bench_function("txn/update_all", |b| {
        b.iter(|| {
            stamp += 1;
            let mut txn = s.transaction(&mut log, Stamp(stamp));
            txn.update::<()>(pos, |_, _, new| {
                new[4] ^= 1;
                Ok(())
            })
            .unwrap();
            txn.commit();
        })
    });
    c.bench_function("txn/update_all_as", |b| {
        b.iter(|| {
            stamp += 1;
            let mut txn = s.transaction(&mut log, Stamp(stamp));
            txn.update_as::<Pos, ()>(|_, _, new| {
                new.at.y += 1.0;
                Ok(())
            })
            .unwrap();
            txn.commit();
        })
    });
    let bytes = s.encode();
    c.bench_function("storage/encode", |b| b.iter(|| s.encode()));
    c.bench_function("storage/restore", |b| b.iter(|| s.restore(&bytes).unwrap()));
}

criterion_group! {
    name = storage;
    config = Criterion::default().sample_size(20);
    targets = bench
}
criterion_main!(storage);
