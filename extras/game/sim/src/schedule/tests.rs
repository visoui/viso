use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use viso_math::Vec3;

use super::*;
use crate::EntityId;
use crate::storage::{Commands, Resource, Stamp, Store};

crate::component! {
    "sched::Pos",
    pub struct Pos { pub at: Vec3 }
}

crate::component! {
    "sched::Vel",
    pub struct Vel { pub v: Vec3 }
}

crate::component! {
    "sched::Hp",
    pub struct Hp { pub hp: i32 }
}

crate::component! {
    "sched::Hit",
    pub struct Hit { pub who: EntityId, pub damage: i32 }
}

#[derive(Clone, Debug, PartialEq, Default)]
struct Log(Vec<String>);

impl Resource for Log {
    const NAME: &'static str = "sched::Log";
}

#[derive(Clone, Debug, PartialEq, Default)]
struct Dt(f32);

impl Resource for Dt {
    const NAME: &'static str = "sched::Dt";
}

fn world() -> (Store, Vec<EntityId>) {
    let mut s = Store::new();
    let ids = (0..100)
        .map(|i| {
            let p = Pos {
                at: Vec3::new(i as f32, 0.0, 0.0),
            };
            let v = Vel {
                v: Vec3::new(1.0, 2.0, 0.0),
            };
            match i % 2 {
                0 => s.spawn((p, v)),
                _ => s.spawn((p, v, Hp { hp: 10 })),
            }
        })
        .collect();
    s.insert_resource(Dt(0.5));
    s.insert_resource(Log::default());
    (s, ids)
}

fn movement(mut q: Query<(&mut Pos, &Vel)>, dt: Res<Dt>) {
    for (mut p, v) in q.iter_mut() {
        p.at += v.v * dt.0;
    }
}

fn damage(mut q: Query<&mut Hp>, mut hits: EventWriter<Hit>, mut log: ResMut<Log>) {
    for (k, mut hp) in q.iter_mut().enumerate() {
        hp.hp -= 1;
        if k == 0 {
            log.0.push(String::from("damage"));
        }
    }
    hits.send(Hit {
        who: EntityId::new(0, 0),
        damage: 1,
    });
}

fn count_hits(hits: Events<Hit>, mut log: ResMut<Log>) {
    let n = hits.iter().count();
    log.0.push(alloc::format!("hits {n}"));
}

fn read_pos(q: Query<&Pos>, mut log: ResMut<Log>) {
    log.0.push(alloc::format!("{}", q.count()));
}

#[test]
fn function_systems_write_in_place_at_their_stamps() {
    let (mut s, ids) = world();
    let mut sched = Schedule::new();
    sched.add_systems(FixedUpdate, movement);
    sched.add_systems(FixedUpdate, damage);
    sched.add_systems(FixedUpdate, count_hits.after(damage));
    sched.run::<FixedUpdate>(&mut s, 1).unwrap();
    assert_eq!(s.get::<Pos>(ids[3]).unwrap().at, Vec3::new(3.5, 1.0, 0.0));
    assert_eq!(s.get::<Hp>(ids[3]).unwrap().hp, 9);
    // `movement` and `damage` share a batch; `count_hits` waits for the
    // events `damage` sends.
    let names = sched.batches::<FixedUpdate>();
    assert_eq!(names.len(), 2);
    assert_eq!(names[0].len(), 2);
    assert!(names[1][0].ends_with("count_hits"));
    let waits = sched.waits::<FixedUpdate>();
    assert!(matches!(waits[..], [(_, _, Wait::Conflict(_))]));
    assert_eq!(
        s.resource::<Log>().unwrap().0,
        vec![String::from("damage"), String::from("hits 1")]
    );
    // The writes take the system's stamp: `movement` is first.
    let table = s.table(
        s.matching(&[s.component::<Pos>().unwrap()], &[])
            .next()
            .unwrap(),
    );
    assert_eq!(
        table.stamp(s.component::<Pos>().unwrap(), 0),
        Some(Stamp::at(1, FixedUpdate::PHASE, 0))
    );
    // The reader sees each event once.
    sched.run::<FixedUpdate>(&mut s, 2).unwrap();
    assert_eq!(s.resource::<Log>().unwrap().0[3], "hits 1");
}

fn spawner(cmds: &mut Commands, q: Query<(EntityId, &Hp)>) {
    for (id, hp) in q.iter() {
        if hp.hp == 10 {
            cmds.despawn(id);
        }
    }
    cmds.spawn((Hp { hp: 1 },));
}

fn second_spawner(cmds: &mut Commands) {
    cmds.spawn((Hp { hp: 2 },));
}

#[test]
fn commands_commit_at_the_commit_point_in_system_order() {
    let (mut s, _) = world();
    let mut sched = Schedule::new();
    sched.add_systems(FixedUpdate, second_spawner.after(spawner));
    sched.add_systems(FixedUpdate, spawner);
    sched.run::<FixedUpdate>(&mut s, 1).unwrap();
    // 50 despawned, two spawned: `spawner` is first in order.
    assert_eq!(s.len(), 52);
    let mut hps = Vec::new();
    s.each::<Hp>(|_, h| hps.push(h.hp));
    assert_eq!(hps, vec![1, 2]);
    assert!(s.stamp() >= Stamp::commit(1, FixedUpdate::PHASE));
}

fn a(_: Query<&mut Pos>) {}
fn b(_: Query<&mut Pos>) {}

#[test]
fn constraints_that_loop_or_name_nothing_are_errors() {
    let (mut s, _) = world();
    let mut sched = Schedule::new();
    sched.add_systems(FixedUpdate, a.after(b));
    sched.add_systems(FixedUpdate, b.after(a));
    assert!(matches!(
        sched.run::<FixedUpdate>(&mut s, 1),
        Err(ScheduleError::Cycle(_))
    ));
    let mut sched = Schedule::new();
    sched.add_systems(FixedUpdate, a.after(VsSystem("main::Ai")));
    assert!(matches!(
        sched.run::<FixedUpdate>(&mut s, 1),
        Err(ScheduleError::UnknownLabel { .. })
    ));
    // Unconstrained conflicting systems run in registration order.
    let mut sched = Schedule::new();
    sched.add_systems(FixedUpdate, b);
    sched.add_systems(FixedUpdate, a);
    sched.run::<FixedUpdate>(&mut s, 1).unwrap();
    let names = sched.batches::<FixedUpdate>();
    assert!(names[0][0].ends_with("::b") && names[1][0].ends_with("::a"));
}

fn changed_hp(q: Query<EntityId, Changed<Hp>>, mut log: ResMut<Log>) {
    log.0.push(alloc::format!("{}", q.iter().count()));
}

fn hit_one(mut q: Query<(EntityId, &mut Hp)>) {
    for (k, (_, mut hp)) in q.iter_mut().enumerate() {
        // Rewriting the same value is no change.
        hp.hp = if k == 0 { hp.hp - 1 } else { hp.hp };
    }
}

#[test]
fn changed_sees_the_values_written_since_the_last_run() {
    let (mut s, _) = world();
    let mut sched = Schedule::new();
    sched.add_systems(FixedUpdate, changed_hp);
    sched.add_systems(FixedUpdate, hit_one.after(changed_hp));
    sched.run::<FixedUpdate>(&mut s, 1).unwrap();
    sched.run::<FixedUpdate>(&mut s, 2).unwrap();
    sched.run::<FixedUpdate>(&mut s, 3).unwrap();
    // Everything is new to the first run; then one row a tick.
    assert_eq!(s.resource::<Log>().unwrap().0, vec!["50", "1", "1"]);
}

/// A tick run again after a rollback: `Changed` looks from the run before
/// it, as it did the first time, not from the run the rollback undid.
#[test]
fn changed_after_a_rollback_sees_what_it_saw_the_first_time() {
    let (mut s, _) = world();
    let mut sched = Schedule::new();
    sched.add_systems(FixedUpdate, changed_hp);
    sched.add_systems(FixedUpdate, hit_one.after(changed_hp));
    let mut run = |s: &mut Store, ticks: core::ops::RangeInclusive<u64>| {
        for tick in ticks {
            s.set_stamp(Stamp::at(tick, 0, 0));
            sched.run::<FixedUpdate>(s, tick).unwrap();
        }
    };
    run(&mut s, 1..=2);
    let at_two = s.clone();
    run(&mut s, 3..=5);
    let first = s.resource::<Log>().unwrap().0.clone();
    s.clone_from(&at_two);
    run(&mut s, 3..=5);
    assert_eq!(s.resource::<Log>().unwrap().0, first);
    assert_eq!(first, ["50", "1", "1", "1", "1"]);
}

#[test]
fn a_tick_run_again_with_other_activities_and_a_revision_of_fewer_tables_are_seen() {
    use crate::storage::{Activities, Activity, RegionGrid};
    let mut s = Store::new();
    let pos = s.register::<Pos>().unwrap();
    s.set_grid(Some(RegionGrid::new(10.0, pos, 0)));
    for cell in 0..3 {
        for i in 0..cell + 1 {
            s.spawn((Pos {
                at: Vec3::new(cell as f32 * 10.0 + 5.0, 0.0, i as f32),
            },));
        }
    }
    s.insert_resource(Seen::default());
    let only = |s: &mut Store, cell: i32| {
        let mut a = Activities::new(Activity::Dormant, 1 << 20);
        a.set_all(
            0,
            [(RegionGrid::region(cell, 0), Activity::Active)],
            Activity::Dormant,
        );
        s.insert_resource(a);
    };
    let mut sched = Schedule::new();
    sched.add_systems(FixedUpdate, count_live);
    let run = |s: &mut Store, sched: &mut Schedule| {
        s.set_stamp(Stamp::at(5, 1, 0));
        sched.run::<FixedUpdate>(s, 5).unwrap();
        s.resource::<Seen>().unwrap().0.last().unwrap().1
    };
    only(&mut s, 1);
    let before = s.clone();
    assert_eq!(run(&mut s, &mut sched), 2);
    // The same tick again, after a rollback, writes other activities at
    // the same stamp.
    s.clone_from(&before);
    only(&mut s, 2);
    assert_eq!(run(&mut s, &mut sched), 3);

    // A revision of fewer tables than the query has seen.
    s.clone_from(&before);
    let fewer = s.clone();
    s.spawn((Pos {
        at: Vec3::new(45.0, 0.0, 0.0),
    },));
    s.insert_resource(Activities::new(Activity::Active, 1));
    assert_eq!(run(&mut s, &mut sched), 7);
    s.clone_from(&fewer);
    s.insert_resource(Activities::new(Activity::Active, 1));
    assert_eq!(run(&mut s, &mut sched), 6);
}

/// Writes the next row each tick, its turns counted in `Seen`.
fn hit_next(mut q: Query<&mut Hp>, mut turn: ResMut<Seen>) {
    let k = turn.0.len();
    turn.0.push((k as u64, 0, 0));
    if let Some(mut hp) = q.iter_mut().nth(k) {
        hp.hp -= 1;
    }
}

#[test]
fn a_system_of_every_n_runs_one_tick_in_n_and_sees_what_changed_since_its_last_run() {
    let (mut s, _) = world();
    s.insert_resource(Seen::default());
    let mut sched = Schedule::new();
    sched.add_systems(FixedUpdate, changed_hp.every(3));
    sched.add_systems(FixedUpdate, hit_next.after(changed_hp));
    for tick in 1..=12 {
        sched.run::<FixedUpdate>(&mut s, tick).unwrap();
    }
    // Four runs in twelve ticks: everything new to the first, then the
    // three rows written since the last.
    assert_eq!(s.resource::<Log>().unwrap().0, vec!["50", "3", "3", "3"]);
    assert_eq!(s.resource::<Seen>().unwrap().0.len(), 12);
    // `every(1)` and `every(0)` run each tick.
    let mut sched = Schedule::new();
    sched.add_systems(FixedUpdate, changed_hp.every(0));
    for tick in 13..=15 {
        sched.run::<FixedUpdate>(&mut s, tick).unwrap();
    }
    assert_eq!(s.resource::<Log>().unwrap().0.len(), 7);
}

fn fails(mut q: Query<&mut Hp>) -> Result<(), SystemError> {
    for mut hp in q.iter_mut() {
        hp.hp = 0;
    }
    Err("out of mana".into())
}

fn panics(_: Query<&Hp>) {
    panic!("a bug");
}

#[test]
fn an_err_keeps_what_the_system_did_and_a_panic_stops_the_phase() {
    let (mut s, ids) = world();
    let mut sched = Schedule::new();
    sched.add_systems(FixedUpdate, fails);
    sched.run::<FixedUpdate>(&mut s, 4).unwrap();
    assert_eq!(s.get::<Hp>(ids[1]).unwrap().hp, 0);
    let faults = sched.take_faults();
    assert_eq!(faults.len(), 1);
    assert_eq!(faults[0].error, SystemError::from("out of mana"));
    assert_eq!(faults[0].tick, 4);
    let mut sched = Schedule::new();
    sched.add_systems(FixedUpdate, panics);
    assert!(matches!(
        sched.run::<FixedUpdate>(&mut s, 5),
        Err(ScheduleError::Panicked(_))
    ));
}

#[test]
fn a_held_revision_keeps_its_values() {
    let (mut s, ids) = world();
    let mut sched = Schedule::new();
    sched.add_systems(FixedUpdate, movement);
    sched.add_systems(FixedUpdate, damage);
    sched.add_systems(FixedUpdate, read_pos);
    let before = s.clone();
    sched.run::<FixedUpdate>(&mut s, 1).unwrap();
    assert_eq!(before.get::<Pos>(ids[3]).unwrap().at.x, 3.0);
    assert_eq!(before.get::<Hp>(ids[3]).unwrap().hp, 10);
    assert!(before.resource::<Log>().unwrap().0.is_empty());
    assert_eq!(s.resource::<Log>().unwrap().0.len(), 2);
    assert_ne!(before.hash(), s.hash());
}

#[derive(Clone, Debug, PartialEq, Default)]
struct Sum(f32);

impl Resource for Sum {
    const NAME: &'static str = "sched::Sum";
}

fn par_movement(mut q: Query<(&mut Pos, &Vel)>, dt: Res<Dt>) {
    let dt = dt.0;
    q.par_pages(|page| {
        for (mut p, v) in page.iter_mut() {
            p.at += v.v * dt;
            p.at.y = (p.at.y * 1.37).sin();
        }
    });
}

fn par_sum(mut q: Query<&Pos>, mut sum: ResMut<Sum>) {
    sum.0 = q.par_fold(
        || 0.0f32,
        |acc, page| {
            page.iter_mut()
                .fold(acc, |a, p| a + p.at.x * 0.001 + p.at.y)
        },
        |a, b| a + b,
    );
}

fn churn(cmds: &mut Commands, q: Query<(EntityId, &Hp)>, dt: Res<Dt>) {
    for (id, hp) in q.iter() {
        if hp.hp <= 0 {
            cmds.despawn(id);
        }
    }
    let v = Vel {
        v: Vec3::new(dt.0, 0.5, 0.0),
    };
    cmds.spawn((
        Pos {
            at: Vec3::new(1.0, 2.0, 3.0),
        },
        v,
        Hp { hp: 3 },
    ));
}

fn wear(mut q: Query<&mut Hp, Changed<Hp>>, mut hits: EventWriter<Hit>) {
    q.for_each(|hp| {
        hp.hp -= 1;
    });
    hits.send(Hit {
        who: EntityId::new(1, 0),
        damage: 2,
    });
}

fn tally(hits: Events<Hit>, mut log: ResMut<Log>) {
    let n: i32 = hits.iter().map(|h| h.damage).sum();
    log.0.push(alloc::format!("{n}"));
}

fn run_ticks(threads: usize) -> (u64, f32, Vec<String>) {
    let mut s = Store::new();
    for i in 0..20_000 {
        let p = Pos {
            at: Vec3::new(i as f32 * 0.25, 0.0, 0.0),
        };
        let v = Vel {
            v: Vec3::new(1.0, (i % 7) as f32, 0.0),
        };
        match i % 3 {
            0 => s.spawn((p, v)),
            1 => s.spawn((p, v, Hp { hp: i % 5 })),
            _ => s.spawn((p,)),
        };
    }
    s.insert_resource(Dt(1.0 / 60.0));
    s.insert_resource(Log::default());
    s.insert_resource(Sum::default());
    let mut sched = Schedule::new();
    sched.set_threads(threads);
    sched.add_systems(FixedUpdate, par_movement);
    sched.add_systems(FixedUpdate, wear);
    sched.add_systems(FixedUpdate, churn.after(wear));
    sched.add_systems(FixedUpdate, tally.after(wear));
    sched.add_systems(FixedUpdate, par_sum.after(par_movement));
    // Alone in their batches, these spread their pages over the pool.
    sched.add_systems(PostPhysics, par_movement);
    sched.add_systems(PostPhysics, par_sum.after(par_movement));
    for tick in 1..=30 {
        sched.run::<FixedUpdate>(&mut s, tick).unwrap();
        sched.run::<PostPhysics>(&mut s, tick).unwrap();
    }
    if threads > 1 {
        assert_eq!(sched.batches::<FixedUpdate>()[0].len(), 2);
        assert_eq!(sched.batches::<PostPhysics>().len(), 2);
    }
    (
        s.hash(),
        s.resource::<Sum>().unwrap().0,
        s.resource::<Log>().unwrap().0.clone(),
    )
}

#[test]
fn every_thread_count_gives_the_same_world() {
    let one = run_ticks(1);
    assert!(one.1 != 0.0 && one.2.len() == 30);
    for threads in [2, 4, 7] {
        let many = run_ticks(threads);
        assert_eq!(many.0, one.0, "{threads} threads");
        assert_eq!(many.1.to_bits(), one.1.to_bits(), "{threads} threads");
        assert_eq!(many.2, one.2);
    }
}

fn write_and_read(_: Query<&mut Pos>, _: Query<&Pos>) {}
fn write_twice(_: Query<&mut Pos>, _: Query<&mut Pos>) {}
fn twice_in_one(_: Query<(&mut Pos, &mut Pos)>) {}
fn read_and_write_in_one(_: Query<(&Pos, &mut Pos)>) {}
fn res_both(_: Res<Dt>, _: ResMut<Dt>) {}
fn res_twice(_: ResMut<Dt>, _: ResMut<Dt>) {}
fn send_and_read(_: EventWriter<Hit>, _: Events<Hit>) {}
fn two_buffers(_: &mut Commands, _: &mut Commands) {}
fn changed_and_written(_: Query<EntityId, Changed<Hp>>, _: Query<&mut Hp>) {}
fn reads_twice(_: Query<&Pos>, _: Query<(&Pos, &Vel)>, _: Res<Dt>, _: Res<Dt>) {}
fn writes_what_it_filters(_: Query<&mut Hp, Changed<Hp>>) {}
fn disjoint(_: Query<&mut Pos>, _: Query<&mut Hp>, _: ResMut<Dt>, _: Res<Log>) {}

fn aliasing<M>(system: impl IntoConfig<M>) -> Option<Conflict> {
    let (mut s, _) = world();
    let mut sched = Schedule::new();
    sched.add_systems(FixedUpdate, system);
    match sched.run::<FixedUpdate>(&mut s, 1) {
        Err(ScheduleError::Aliasing { conflict, .. }) => Some(conflict),
        Ok(()) => None,
        Err(e) => panic!("{e}"),
    }
}

#[test]
fn a_system_whose_parameters_alias_is_refused() {
    let (s, _) = world();
    let pos = s.component::<Pos>().unwrap();
    let hp = s.component::<Hp>().unwrap();
    assert_eq!(aliasing(write_and_read), Some(Conflict::Component(pos)));
    assert_eq!(aliasing(write_twice), Some(Conflict::Component(pos)));
    assert_eq!(aliasing(twice_in_one), Some(Conflict::Component(pos)));
    assert_eq!(
        aliasing(read_and_write_in_one),
        Some(Conflict::Component(pos))
    );
    assert!(matches!(aliasing(res_both), Some(Conflict::Resource(_))));
    assert!(matches!(aliasing(res_twice), Some(Conflict::Resource(_))));
    assert!(matches!(aliasing(send_and_read), Some(Conflict::Event(_))));
    assert_eq!(aliasing(two_buffers), Some(Conflict::Commands));
    assert_eq!(aliasing(changed_and_written), Some(Conflict::Component(hp)));
    // Reads alias freely; a query's filter reads stamps between its items.
    assert_eq!(aliasing(reads_twice), None);
    assert_eq!(aliasing(writes_what_it_filters), None);
    assert_eq!(aliasing(disjoint), None);
}

/// Touches every `Pos` mutably, changing only the entity at x = 3.
fn nudge_one(mut q: Query<&mut Pos>) {
    for mut p in q.iter_mut() {
        if p.at.x == 3.0 {
            p.at.y += 1.0;
        } else {
            // A write of the same value.
            p.at.x += 0.0;
        }
    }
}

#[test]
fn a_mutable_query_gives_back_the_tracked_pages_it_changed_nothing_on() {
    for track in [false, true] {
        let mut s = Store::new();
        let ids: Vec<EntityId> = (0..4096)
            .map(|i| {
                s.spawn((Pos {
                    at: Vec3::new(i as f32, 0.0, 0.0),
                },))
            })
            .collect();
        let pos = s.component::<Pos>().unwrap();
        if track {
            s.track(pos);
        }
        let mut sched = Schedule::new();
        sched.add_systems(FixedUpdate, nudge_one);
        sched.run::<FixedUpdate>(&mut s, 1).unwrap();
        let held = s.clone();
        let t = s.matching(&[pos], &[]).next().unwrap();
        let pages = s.table(t).pages();
        assert!(pages > 2, "{pages}");
        let stamps: Vec<_> = (0..pages).map(|p| s.table(t).stamp(pos, p)).collect();
        sched.run::<FixedUpdate>(&mut s, 2).unwrap();
        // Tracked, only the page holding x = 3 was copied and stamped anew;
        // untracked, every page the query took.
        let (table, before) = (s.table(t), held.table(t));
        for (p, &stamp) in stamps.iter().enumerate() {
            let kept = track && p != 0;
            assert_eq!(
                table.same_column(&before, pos, p),
                kept,
                "page {p}, {track}"
            );
            assert_eq!(table.stamp(pos, p) == stamp, kept, "page {p}, {track}");
        }
        assert_eq!(s.get::<Pos>(ids[3]).unwrap().at.y, 2.0);
    }
}

/// Every page's stamp of `c` in every table holding it.
fn page_stamps(s: &Store, c: crate::storage::ComponentId) -> Vec<Option<Stamp>> {
    let tables: Vec<_> = s.matching(&[c], &[]).collect();
    tables
        .into_iter()
        .flat_map(|t| (0..s.table(t).pages()).map(move |p| (t, p)))
        .map(|(t, p)| s.table(t).stamp(c, p))
        .collect()
}

#[test]
fn a_tick_comes_out_the_same_whether_or_not_a_revision_is_held() {
    // One world tracked, one not: in both, whether the tick copies pages
    // another revision shares must not change its stamps or its hash.
    for track in [false, true] {
        let world = || {
            let mut s = Store::new();
            for i in 0..4096 {
                s.spawn((Pos {
                    at: Vec3::new(i as f32, 0.0, 0.0),
                },));
            }
            let pos = s.component::<Pos>().unwrap();
            if track {
                s.track(pos);
            }
            let mut sched = Schedule::new();
            sched.add_systems(FixedUpdate, nudge_one);
            sched.run::<FixedUpdate>(&mut s, 1).unwrap();
            (s, sched, pos)
        };
        let (mut free, mut a, pos) = world();
        let (mut shared, mut b, _) = world();
        let held = shared.clone();
        a.run::<FixedUpdate>(&mut free, 2).unwrap();
        b.run::<FixedUpdate>(&mut shared, 2).unwrap();
        assert_eq!(free.hash(), shared.hash(), "tracked: {track}");
        assert_eq!(
            page_stamps(&free, pos),
            page_stamps(&shared, pos),
            "tracked: {track}"
        );
        drop(held);
    }
}

#[test]
fn systems_writing_regions_beside_a_held_revision_leave_it_as_it_was() {
    use crate::storage::RegionGrid;
    // Four regions of two sets; the movement and the damage run side by
    // side on two threads, both writing through the shared store.
    for threads in [1, 2] {
        let mut s = Store::new();
        let pos = s.register::<Pos>().unwrap();
        s.set_grid(Some(RegionGrid::new(10.0, pos, 0)));
        let ids: Vec<_> = (0..64)
            .map(|i| {
                let p = Pos {
                    at: Vec3::new((i % 4) as f32 * 10.0 + 5.0, 0.0, 0.0),
                };
                let v = Vel {
                    v: Vec3::new(0.0, 1.0, 0.0),
                };
                match i % 2 {
                    0 => s.spawn((p, v)),
                    _ => s.spawn((p, v, Hp { hp: 10 })),
                }
            })
            .collect();
        s.insert_resource(Dt(0.5));
        s.insert_resource(Log::default());
        let mut sched = Schedule::new();
        sched.set_threads(threads);
        sched.add_systems(FixedUpdate, movement);
        sched.add_systems(FixedUpdate, damage);
        sched.run::<FixedUpdate>(&mut s, 1).unwrap();
        let held = s.clone();
        let (hash, bytes) = (held.hash(), held.encode());
        sched.run::<FixedUpdate>(&mut s, 2).unwrap();
        assert_eq!(
            (held.hash(), held.encode()),
            (hash, bytes),
            "threads: {threads}"
        );
        assert_eq!(held.get::<Pos>(ids[0]).unwrap().at.y, 0.5);
        assert_eq!(s.get::<Pos>(ids[0]).unwrap().at.y, 1.0);
        assert_ne!(s.hash(), hash);
        // The revision restored hashes as the store it was taken from.
        let (back, _) = held.restore(&held.encode()).unwrap();
        assert_eq!(back.hash(), hash);
    }
}

#[derive(Clone)]
struct Target(EntityId);

impl Resource for Target {
    const NAME: &'static str = "sched::Target";
}

fn nudge(mut q: Query<&mut Pos>, target: Res<Target>) {
    if let Some(mut p) = q.get_mut(target.0) {
        p.at.y += 1.0;
    }
}

#[test]
fn a_system_writing_one_row_beside_a_held_revision_copies_its_region_alone() {
    use crate::storage::RegionGrid;
    let mut s = Store::new();
    let pos = s.register::<Pos>().unwrap();
    s.set_grid(Some(RegionGrid::new(10.0, pos, 0)));
    let ids: Vec<_> = (0..64)
        .map(|i| {
            s.spawn((Pos {
                at: Vec3::new((i % 16) as f32 * 10.0 + 5.0, 0.0, 0.0),
            },))
        })
        .collect();
    s.insert_resource(Target(ids[3]));
    let mut sched = Schedule::new();
    sched.add_systems(FixedUpdate, nudge);
    sched.run::<FixedUpdate>(&mut s, 1).unwrap();
    let held = s.clone();
    sched.run::<FixedUpdate>(&mut s, 2).unwrap();
    let regions = s.tables.shared_regions(&s.tables);
    assert!(regions >= 16, "{regions}");
    assert_eq!(
        s.tables.shared_regions(&held.tables),
        regions - 1,
        "one region copied"
    );
    assert_eq!(held.get::<Pos>(ids[3]).unwrap().at.y, 1.0);
    assert_eq!(s.get::<Pos>(ids[3]).unwrap().at.y, 2.0);
    let (back, _) = s.restore(&s.encode()).unwrap();
    assert_eq!(back.hash(), s.hash(), "the copied region's hash is fresh");
}

#[derive(Clone, Debug, PartialEq, Default)]
struct Seen(Vec<(u64, usize, usize)>);

impl Resource for Seen {
    const NAME: &'static str = "sched::Seen";
}

fn count_live(q: Query<&Pos>, all: Query<&Pos, AllRegions>, mut seen: ResMut<Seen>) {
    let tick = seen.0.len() as u64;
    seen.0.push((tick, q.iter().count(), all.iter().count()));
}

fn walk_changed(mut q: Query<&mut Pos, Changed<Pos>>) {
    for _ in q.iter_mut() {}
}

/// A writing query filtered by change opens no table whose rows did not
/// change: a revision held across the run still shares every region.
#[test]
fn a_writing_changed_query_opens_no_table_without_changes() {
    use crate::storage::RegionGrid;
    let mut s = Store::new();
    let pos = s.register::<Pos>().unwrap();
    s.set_grid(Some(RegionGrid::new(10.0, pos, 0)));
    for i in 0..40 {
        s.spawn((Pos {
            at: Vec3::new((i % 4) as f32 * 10.0 + 5.0, 0.0, 0.0),
        },));
    }
    let mut sched = Schedule::new();
    sched.add_systems(FixedUpdate, walk_changed);
    for tick in 1..3 {
        s.set_stamp(Stamp::at(tick, 1, 0));
        sched.run::<FixedUpdate>(&mut s, tick).unwrap();
    }
    let held = s.clone();
    let all = s.tables.shared_regions(&held.tables);
    s.set_stamp(Stamp::at(3, 1, 0));
    sched.run::<FixedUpdate>(&mut s, 3).unwrap();
    assert_eq!(s.tables.shared_regions(&held.tables), all);
}

#[derive(Default, Clone)]
struct Nudge(bool);

impl Resource for Nudge {
    const NAME: &'static str = "sched::Nudge";
}

fn nudge_far(mut q: Query<&mut Pos, AllRegions>, nudge: Res<Nudge>) {
    if nudge.0 {
        for mut p in q.iter_mut() {
            if p.at.x >= 10.0 {
                p.at.y += 1.0;
            }
        }
    }
}

fn changed_far(q: Query<&Pos, Changed<Pos>>, mut log: ResMut<Log>) {
    let far = q.iter().filter(|p| p.at.x >= 10.0).count();
    log.0.push(alloc::format!("{far}"));
}

/// A reduced region's rows written on a tick its query skips are seen on
/// the next tick it yields them, wherever the write falls.
#[test]
fn changed_sees_a_reduced_regions_writes_from_the_ticks_it_skipped() {
    use crate::storage::{Activities, Activity, RegionGrid};
    for write in 4..10 {
        let mut s = Store::new();
        let pos = s.register::<Pos>().unwrap();
        s.set_grid(Some(RegionGrid::new(10.0, pos, 0)));
        for cell in 0..2 {
            for i in 0..10 {
                s.spawn((Pos {
                    at: Vec3::new(cell as f32 * 10.0 + 5.0, 0.0, i as f32 * 0.5),
                },));
            }
        }
        let mut a = Activities::new(Activity::Dormant, 3);
        a.set_all(
            0,
            [
                (RegionGrid::region(0, 0), Activity::Active),
                (RegionGrid::region(1, 0), Activity::Reduced),
            ],
            Activity::Dormant,
        );
        s.insert_resource(a);
        s.insert_resource(Log::default());
        s.insert_resource(Nudge(false));
        let mut sched = Schedule::new();
        sched.add_systems(FixedUpdate, nudge_far);
        sched.add_systems(FixedUpdate, changed_far.after(nudge_far));
        for tick in 1..16 {
            s.resource_mut::<Nudge>().unwrap().0 = tick == write;
            if tick == 4 {
                // Past its first yield, which counts every row.
                s.resource_mut::<Log>().unwrap().0.clear();
            }
            s.set_stamp(Stamp::at(tick, 1, 0));
            sched.run::<FixedUpdate>(&mut s, tick).unwrap();
        }
        let log = &s.resource::<Log>().unwrap().0;
        let seen: Vec<&str> = log
            .iter()
            .map(|n| n.as_str())
            .filter(|&n| n != "0")
            .collect();
        assert_eq!(seen, ["10"], "written at {write}: {log:?}");
    }
}

#[test]
fn queries_yield_the_active_regions_and_the_reduced_ones_on_reduced_ticks() {
    use crate::storage::{Activities, Activity, RegionGrid};
    let mut s = Store::new();
    let pos = s.register::<Pos>().unwrap();
    s.set_grid(Some(RegionGrid::new(10.0, pos, 0)));
    // Ten rows in each of three cells along x, and two without a position.
    for cell in 0..3 {
        for i in 0..10 {
            s.spawn((Pos {
                at: Vec3::new(cell as f32 * 10.0 + 5.0, 0.0, i as f32 * 0.5),
            },));
        }
    }
    s.spawn((Hp { hp: 1 },));
    s.insert_resource(Seen::default());
    let mut sched = Schedule::new();
    sched.add_systems(FixedUpdate, count_live);
    let run = |s: &mut Store, sched: &mut Schedule, tick: u64| {
        s.set_stamp(Stamp::at(tick, 1, 0));
        sched.run::<FixedUpdate>(s, tick).unwrap();
        s.resource::<Seen>().unwrap().0.last().copied().unwrap()
    };
    assert_eq!(
        run(&mut s, &mut sched, 1).1,
        30,
        "no activities: every region"
    );

    let mut a = Activities::new(Activity::Dormant, 3);
    a.set_all(
        1,
        [
            (RegionGrid::region(0, 0), Activity::Active),
            (RegionGrid::region(1, 0), Activity::Reduced),
        ],
        Activity::Dormant,
    );
    s.insert_resource(a.clone());
    let counts: Vec<(usize, usize)> = (2..8)
        .map(|t| {
            let (_, live, all) = run(&mut s, &mut sched, t);
            (live, all)
        })
        .collect();
    // The reduced cell one tick in three, the dormant one never; the
    // opted-out query every row.
    assert!(counts.iter().all(|&(_, all)| all == 30));
    let reduced: Vec<bool> = counts.iter().map(|&(live, _)| live == 20).collect();
    assert_eq!(reduced.iter().filter(|&&r| r).count(), 2, "{counts:?}");
    assert!(counts.iter().all(|&(live, _)| live == 10 || live == 20));
    // Spread: its reduced ticks are the activities' for its offset.
    assert_eq!(reduced.windows(4).filter(|w| w[0] && w[3]).count(), 1);
}

#[derive(Clone, Debug, PartialEq, Default)]
struct Near {
    found: Vec<EntityId>,
    pages: usize,
}

impl Resource for Near {
    const NAME: &'static str = "sched::Near";
}

fn near(mut q: Query<(EntityId, &crate::Transform)>, mut out: ResMut<Near>) {
    let (min, max) = (Vec3::new(100.0, -1.0, -1.0), Vec3::new(199.5, 1.0, 1.0));
    out.pages = q.pages_within(min, max).count();
    let mut found = Vec::new();
    q.for_each_within(min, max, |(id, _)| found.push(id));
    out.found = found;
}

fn near_children(mut q: Query<EntityId>, mut out: ResMut<Near>) {
    let (min, max) = (Vec3::new(500.0, -1.0, -1.0), Vec3::new(505.0, 1.0, 1.0));
    let mut found = Vec::new();
    q.for_each_within(min, max, |id| found.push(id));
    found.sort_by_key(|id| id.index());
    out.found = found;
}

fn shift(mut q: Query<&mut crate::Transform>) {
    for mut t in q.iter_mut() {
        t.at.x += 50.0;
    }
}

#[test]
fn a_spatial_query_reads_only_the_pages_whose_bounds_meet_its_box() {
    use crate::{GlobalTransform, Parent, Transform};
    let mut s = Store::new();
    let roots: Vec<EntityId> = (0..1000)
        .map(|i| s.spawn((Transform::at(Vec3::new(i as f32, 0.0, 0.0)),)))
        .collect();
    // Children placed by their global pose, their local one at the origin.
    let children: Vec<EntityId> = (0..10)
        .map(|i| {
            let pose = Transform::at(Vec3::new(500.0 + i as f32, 0.0, 0.0));
            s.spawn((
                Transform::at(Vec3::ZERO),
                Parent { entity: roots[0] },
                GlobalTransform {
                    at: pose.at,
                    rot: pose.rot,
                    scale: pose.scale,
                },
            ))
        })
        .collect();
    s.insert_resource(Near::default());
    let mut sched = Schedule::new();
    sched.add_systems(FixedUpdate, near);
    sched.run::<FixedUpdate>(&mut s, 1).unwrap();
    let near_ids = |s: &Store| s.resource::<Near>().unwrap().found.clone();
    assert_eq!(near_ids(&s), roots[100..200].to_vec());
    let pages = s.resource::<Near>().unwrap().pages;
    let all: usize = s
        .matching(&[s.component::<Transform>().unwrap()], &[])
        .map(|t| s.table(t).pages())
        .sum();
    assert!(pages > 0 && pages * 4 < all, "{pages} of {all} pages read");

    // A write drops a page's bounds: the next query sees where rows are now.
    let mut moved = Schedule::new();
    moved.add_systems(FixedUpdate, shift);
    moved.run::<FixedUpdate>(&mut s, 2).unwrap();
    sched.run::<FixedUpdate>(&mut s, 3).unwrap();
    assert_eq!(
        near_ids(&s),
        roots[50..150].to_vec(),
        "x + 50 in 100..=199.5"
    );

    // A child by its global pose, a root by its own.
    let mut by_global = Schedule::new();
    by_global.add_systems(FixedUpdate, near_children);
    by_global.run::<FixedUpdate>(&mut s, 4).unwrap();
    let mut want: Vec<EntityId> = roots[450..456]
        .iter()
        .chain(&children[..6])
        .copied()
        .collect();
    want.sort_by_key(|id| id.index());
    assert_eq!(near_ids(&s), want);
}

/// Sums every `Vel`'s x into `Seen`, a row a tick.
fn sum_vel(q: Query<(&Pos, &Vel)>, mut seen: ResMut<Seen>) {
    let sum: f32 = q.iter().map(|(_, v)| v.v.x).sum();
    let n = q.iter().count() as u64;
    seen.0.push((n, sum as usize, 0));
}

#[test]
fn a_query_finds_its_tables_anew_in_a_revision_of_another_branch() {
    let mut s = Store::new();
    s.insert_resource(Seen::default());
    s.spawn((Pos { at: Vec3::ZERO },));
    let root = s.clone();
    // This branch adds the (Pos, Vel) table second.
    s.spawn((
        Pos { at: Vec3::ZERO },
        Vel {
            v: Vec3::new(3.0, 0.0, 0.0),
        },
    ));
    let mut sched = Schedule::new();
    sched.add_systems(FixedUpdate, sum_vel);
    sched.run::<FixedUpdate>(&mut s, 1).unwrap();
    assert_eq!(s.resource::<Seen>().unwrap().0.last(), Some(&(1, 3, 0)));
    // Another branch from the root adds a (Pos, Hp) table second: as many
    // tables as the query saw, none of them holding a `Vel`.
    s.clone_from(&root);
    s.spawn((Pos { at: Vec3::ZERO }, Hp { hp: 1 }));
    sched.run::<FixedUpdate>(&mut s, 1).unwrap();
    assert_eq!(s.resource::<Seen>().unwrap().0.last(), Some(&(0, 0, 0)));
    // A store read from bytes holds tables of its own.
    let mut back = s.clone();
    back.spawn((
        Pos { at: Vec3::ZERO },
        Vel {
            v: Vec3::new(5.0, 0.0, 0.0),
        },
    ));
    let bytes = back.encode();
    let (mut read, _) = s.restore(&bytes).unwrap();
    read.insert_resource(Seen::default());
    sched.run::<FixedUpdate>(&mut read, 1).unwrap();
    assert_eq!(read.resource::<Seen>().unwrap().0.last(), Some(&(1, 5, 0)));
}

#[test]
fn a_query_finds_its_tables_anew_when_another_table_takes_the_same_place() {
    // Every component registered at the root: both branches share one
    // registry, so only the tables' identities tell them apart.
    let mut s = Store::new();
    s.register::<Pos>().unwrap();
    s.register::<Vel>().unwrap();
    s.register::<Hp>().unwrap();
    s.insert_resource(Seen::default());
    s.spawn((Pos { at: Vec3::ZERO },));
    let root = s.clone();
    s.spawn((
        Pos { at: Vec3::ZERO },
        Vel {
            v: Vec3::new(3.0, 0.0, 0.0),
        },
    ));
    let mut sched = Schedule::new();
    sched.add_systems(FixedUpdate, sum_vel);
    sched.run::<FixedUpdate>(&mut s, 1).unwrap();
    assert_eq!(s.resource::<Seen>().unwrap().0.last(), Some(&(1, 3, 0)));
    // The other branch's second table, at the same index, holds no `Vel`:
    // a query keeping the first branch's table would read a column the
    // table lacks.
    s.clone_from(&root);
    s.spawn((Pos { at: Vec3::ZERO }, Hp { hp: 1 }));
    sched.run::<FixedUpdate>(&mut s, 1).unwrap();
    assert_eq!(s.resource::<Seen>().unwrap().0.last(), Some(&(0, 0, 0)));
}

#[test]
fn rows_spliced_in_with_older_stamps_are_changed_to_the_next_run() {
    let (mut s, _) = world();
    let mut sched = Schedule::new();
    sched.add_systems(FixedUpdate, changed_hp);
    sched.run::<FixedUpdate>(&mut s, 1).unwrap();
    sched.run::<FixedUpdate>(&mut s, 2).unwrap();
    // Out to an image and back, as a region streams out and in: the rows
    // keep the stamps they had.
    let image = s.take_rows(None);
    s.splice(&image);
    sched.run::<FixedUpdate>(&mut s, 3).unwrap();
    sched.run::<FixedUpdate>(&mut s, 4).unwrap();
    assert_eq!(s.resource::<Log>().unwrap().0, vec!["50", "0", "50", "0"]);
    // A store read from bytes knows when they arrived.
    let (read, _) = s.restore(&s.encode()).unwrap();
    let arrived = |s: &Store| s.tables.iter().map(|t| t.arrived).max();
    assert_eq!(arrived(&read), arrived(&s));
    assert_ne!(arrived(&s), Some(Stamp(0)));
}
