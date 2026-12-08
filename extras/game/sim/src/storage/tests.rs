use alloc::vec;
use alloc::vec::Vec;

use viso_math::Vec3;

use super::*;
use crate::EntityId;

crate::component! {
    "test::Pos",
    pub struct Pos { pub at: Vec3 }
}

crate::component! {
    "test::Hp",
    pub struct Hp { pub alive: bool, pub hp: i64 }
}

crate::component! {
    "test::Frozen",
    pub struct Frozen {}
}

crate::component! {
    "test::Hit",
    pub struct Hit { pub who: EntityId, pub damage: i32 }
}

#[derive(Clone, Debug, PartialEq)]
struct Score(Vec<u32>);

impl Resource for Score {
    const NAME: &'static str = "test::Score";
}

fn pos(x: f32) -> Pos {
    Pos {
        at: Vec3::new(x, 0.0, 0.0),
    }
}

fn order(store: &Store) -> Vec<(EntityId, f32)> {
    let mut out = Vec::new();
    store.each::<Pos>(|id, p| out.push((id, p.at.x)));
    out
}

#[test]
fn spawns_move_between_tables_and_leave_by_swap_remove() {
    let mut s = Store::new();
    let a = s.spawn(pos(1.0));
    let b = s.spawn((pos(2.0), Hp { alive: true, hp: 5 }));
    let c = s.spawn(pos(3.0));
    assert_eq!(s.len(), 3);
    assert_eq!(s.get::<Hp>(b).map(|h| h.hp), Some(5));
    assert!(s.get::<Hp>(a).is_none());

    // `a` moves to `b`'s table; `c` takes its row.
    assert!(s.insert(
        a,
        Hp {
            alive: false,
            hp: 1
        }
    ));
    assert_eq!(order(&s), vec![(c, 3.0), (b, 2.0), (a, 1.0)]);
    assert_eq!(s.get::<Pos>(a).unwrap().at.x, 1.0);

    assert!(s.despawn(b));
    assert!(!s.contains(b));
    assert_eq!(order(&s), vec![(c, 3.0), (a, 1.0)]);
    assert!(s.remove::<Hp>(a));
    assert!(!s.remove::<Hp>(a));
    assert_eq!(order(&s), vec![(c, 3.0), (a, 1.0)]);

    // The last freed slot comes back first, a generation on.
    let d = s.spawn(pos(4.0));
    assert_eq!((d.index(), d.generation()), (b.index(), b.generation() + 1));
    assert!(!s.despawn(b));
}

#[test]
fn markers_have_no_column() {
    let mut s = Store::new();
    let a = s.spawn((pos(1.0), Frozen {}));
    let frozen = s.component::<Frozen>().unwrap();
    assert!(s.has::<Frozen>(a));
    assert_eq!(s.get::<Frozen>(a), Some(&Frozen {}));
    let t: Vec<_> = s.matching(&[frozen], &[]).collect();
    assert_eq!(t.len(), 1);
    assert!(s.table(t[0]).column::<Frozen>(0).is_none());
    let p = s.component::<Pos>().unwrap();
    assert_eq!(s.matching(&[p], &[frozen]).count(), 0);
}

#[test]
fn pages_fill_to_r_rows_the_first_growing_from_64() {
    let mut s = Store::new();
    let ids: Vec<_> = (0..5000).map(|i| s.spawn(pos(i as f32))).collect();
    let t = s
        .matching(&[s.component::<Pos>().unwrap()], &[])
        .next()
        .unwrap();
    let table = s.table(t);
    // A row is an id and a `Pos`: 20 bytes, so 16 KB holds 512 rows.
    assert_eq!(table.rows_per_page(), 512);
    assert_eq!(table.pages(), 10);
    assert_eq!(table.page_len(9), 5000 - 9 * 512);
    assert_eq!(table.entities(3)[7], ids[3 * 512 + 7]);
    assert_eq!(
        table.column::<Pos>(3).unwrap()[7].at.x,
        (3 * 512 + 7) as f32
    );

    // Emptying the last page drops it.
    for &id in &ids[4608..] {
        s.despawn(id);
    }
    assert_eq!(s.table(t).pages(), 9);
}

#[test]
fn a_clone_shares_every_page_until_one_is_written() {
    let mut s = Store::new();
    let ids: Vec<_> = (0..5000)
        .map(|i| s.spawn((pos(i as f32), Hp { alive: true, hp: i })))
        .collect();
    let before = s.clone();
    let (shared, total) = s.shared_pages(&before);
    assert_eq!(shared, total);

    s.set_stamp(Stamp(7));
    s.get_mut::<Pos>(ids[1234]).unwrap().at.x = -1.0;
    // One `Pos` page of the 10 pages of 3 columns.
    assert_eq!(s.shared_pages(&before), (total - 1, total));
    assert_eq!(before.get::<Pos>(ids[1234]).unwrap().at.x, 1234.0);
    assert_eq!(s.get::<Pos>(ids[1234]).unwrap().at.x, -1.0);

    // A second write to the page copies nothing more.
    s.get_mut::<Pos>(ids[1235]).unwrap().at.x = -2.0;
    assert_eq!(s.shared_pages(&before), (total - 1, total));
    assert_eq!(before.get::<Pos>(ids[1235]).unwrap().at.x, 1235.0);
}

#[test]
fn stamps_mark_the_pages_written() {
    let mut s = Store::new();
    let ids: Vec<_> = (0..2000).map(|i| s.spawn(pos(i as f32))).collect();
    let c = s.component::<Pos>().unwrap();
    let t = s.matching(&[c], &[]).next().unwrap();
    s.set_stamp(Stamp(10));
    s.get_mut::<Pos>(ids[600]).unwrap().at.x += 1.0;
    let table = s.table(t);
    let changed: Vec<_> = (0..table.pages())
        .filter(|&p| table.stamp(c, p).unwrap() > Stamp(5))
        .collect();
    assert_eq!(changed, vec![1]);
    assert_eq!(table.rows_stamp(1), Stamp(0));

    s.set_stamp(Stamp(11));
    s.each_mut::<Pos>(|_, p| p.at.y = 1.0);
    let table = s.table(t);
    assert!((0..table.pages()).all(|p| table.stamp(c, p) == Some(Stamp(11))));
}

#[test]
fn commands_commit_writer_by_writer_resolving_their_own_spawns() {
    let mut s = Store::new();
    s.register::<Pos>().unwrap();
    s.register::<Hp>().unwrap();
    let old = s.spawn(pos(0.0));

    let mut first = s.commands(0);
    let mut second = s.commands(1);
    let p = first.spawn(pos(1.0));
    assert!(is_pending(p));
    first.insert(p, Hp { alive: true, hp: 3 });
    first.despawn(old);
    // The second writer cannot name the first's pending spawn, nor the
    // despawned entity once the first commits.
    second.insert(p, Hp { alive: true, hp: 9 });
    second.insert(old, Hp { alive: true, hp: 9 });
    let q = second.spawn((
        pos(2.0),
        Hp {
            alive: false,
            hp: 0,
        },
    ));
    second.remove::<Hp>(q);

    let mut writers = [first, second];
    assert_eq!(s.commit(&mut writers), 2);
    let [first, second] = writers;
    let (p, q) = (first.spawned()[0], second.spawned()[0]);
    assert_eq!(s.get::<Hp>(p).map(|h| h.hp), Some(3));
    assert!(!s.has::<Hp>(q));
    assert_eq!(
        order(&s).iter().map(|e| e.0).collect::<Vec<_>>(),
        vec![q, p]
    );
    assert!(first.is_empty());
}

#[test]
fn records_from_outside_are_validated() {
    let mut s = Store::new();
    let hp = s.register::<Hp>().unwrap();
    let mut bytes = vec![0u8; 16];
    bytes[0] = 2;
    assert!(s.spawn_records(&[(hp, &bytes)]).is_err());
    bytes[0] = 1;
    bytes[8..16].copy_from_slice(&42i64.to_ne_bytes());
    let a = s.spawn_records(&[(hp, &bytes)]).unwrap();
    assert_eq!(
        s.get::<Hp>(a),
        Some(&Hp {
            alive: true,
            hp: 42
        })
    );
    assert_eq!(s.field::<i64>(a, hp, 1), Some(42));
    assert_eq!(s.field::<f32>(a, hp, 1), None);
    assert!(s.set_field::<i64>(a, hp, 1, 7));
    let mut out = vec![0xffu8; 16];
    assert!(s.read_record(a, hp, &mut out));
    assert_eq!(out[1..8], [0; 7]);
    assert_eq!(&out[8..], &7i64.to_ne_bytes());

    // A `.vs` record of the same name binds to the same component.
    let record = Layout::new(
        "test::Hp",
        &[("alive", FieldKind::Bool), ("hp", FieldKind::I64)],
    );
    assert_eq!(s.register_layout(record), Ok(hp));
    assert!(
        s.register_layout(Layout::new("test::Hp", &[("hp", FieldKind::I64)]))
            .is_err()
    );
}

#[test]
fn resources_copy_on_their_first_write_after_a_revision() {
    let mut s = Store::new();
    s.insert_resource(Score(vec![1]));
    let before = s.clone();
    s.set_stamp(Stamp(3));
    s.resource_mut::<Score>().unwrap().0.push(2);
    assert_eq!(before.resource::<Score>(), Some(&Score(vec![1])));
    assert_eq!(s.resource::<Score>(), Some(&Score(vec![1, 2])));
    assert_eq!(s.resource_stamp::<Score>(), Some(Stamp(3)));
    assert!(s.remove_resource::<Score>());
    assert!(s.resource::<Score>().is_none());
}

#[test]
fn events_read_after_a_stamp_and_drop_by_page() {
    let mut s = Store::new();
    let who = s.spawn(pos(0.0));
    for i in 0..3000 {
        s.set_stamp(Stamp(i / 100));
        s.send(Hit {
            who,
            damage: i as i32,
        });
    }
    let e = s.register_event::<Hit>().unwrap();
    let after: Vec<_> = s
        .read::<Hit>(Stamp(28))
        .map(|(st, h)| (st.0, h.damage))
        .collect();
    assert_eq!(after.len(), 100);
    assert_eq!(after[0], (29, 2900));
    let kept = s.clone();
    s.drop_events_before(Stamp(20));
    assert!(s.events_kept(e) < 3000 && s.events_kept(e) >= 1000);
    assert_eq!(kept.events_kept(e), 3000);
    assert_eq!(s.read::<Hit>(Stamp(19)).count(), 1000);
}

#[test]
fn a_bundle_keeps_the_last_value_of_a_component_given_twice() {
    let mut s = Store::new();
    let a = s.spawn((pos(1.0), pos(2.0)));
    assert_eq!(s.get::<Pos>(a).unwrap().at.x, 2.0);
}

#[test]
fn the_hash_follows_content_and_rehashes_only_written_pages() {
    let mut s = Store::new();
    let ids: Vec<_> = (0..5000)
        .map(|i| s.spawn((pos(i as f32), Hp { alive: true, hp: i })))
        .collect();
    s.send(Hit {
        who: ids[0],
        damage: 1,
    });
    let h0 = s.hash();
    assert_eq!(s.hash(), h0);
    let before = s.clone();
    assert_eq!(before.hash(), h0);

    s.get_mut::<Pos>(ids[10]).unwrap().at.x = f32::NAN;
    let h1 = s.hash();
    assert_ne!(h1, h0);
    // Every NaN is one NaN to the hash.
    s.get_mut::<Pos>(ids[10]).unwrap().at.x = f32::from_bits(0xffc0_1234);
    assert_eq!(s.hash(), h1);
    s.get_mut::<Pos>(ids[10]).unwrap().at.x = 10.0;
    assert_eq!(s.hash(), h0);
    s.get_mut::<Pos>(ids[10]).unwrap().at.x = -0.0;
    assert_ne!(s.hash(), h0);
    s.get_mut::<Pos>(ids[10]).unwrap().at.x = 10.0;

    // A write stamped later holds the same content: only the full hash,
    // which keeps the stamps, tells the two apart.
    let full = before.full_hash();
    assert_eq!(s.full_hash(), full);
    s.set_stamp(Stamp(1));
    s.get_mut::<Pos>(ids[10]).unwrap().at.x = 10.0;
    assert_eq!(s.hash(), h0);
    assert_ne!(s.full_hash(), full);
    assert_eq!((before.hash(), before.full_hash()), (h0, full));
    // So does an event sent later.
    let mut later = before.clone();
    later.set_stamp(Stamp(2));
    let mut sooner = before.clone();
    sooner.set_stamp(Stamp(1));
    for s in [&mut later, &mut sooner] {
        s.send(Hit {
            who: ids[1],
            damage: 2,
        });
    }
    assert_eq!(later.hash(), sooner.hash());
    assert_ne!(later.full_hash(), sooner.full_hash());

    let mut other = before.clone();
    other.despawn(ids[4999]);
    assert_ne!(other.hash(), h0);
}

#[test]
fn a_small_table_starts_with_a_small_page_and_records_are_capped() {
    let mut s = Store::new();
    let a = s.spawn(Hp { alive: true, hp: 1 });
    let t = s
        .matching(&[s.component::<Hp>().unwrap()], &[])
        .next()
        .unwrap();
    assert_eq!(s.table(t).pages(), 1);
    for i in 0..100 {
        s.spawn(Hp { alive: true, hp: i });
    }
    assert_eq!(s.get::<Hp>(a).unwrap().hp, 1);
    assert_eq!(s.table(t).column::<Hp>(0).unwrap()[100].hp, 99);

    let fields: Vec<(&str, FieldKind)> = (0..17).map(|_| ("v", FieldKind::Vec4)).collect();
    let big = Layout::new("test::Big", &fields);
    assert!(matches!(
        s.register_layout(big),
        Err(RegisterError::TooLarge(_))
    ));
}

fn changed(s: &Store, since: u64) -> Vec<f32> {
    let mut out = Vec::new();
    s.each_changed::<Pos>(Stamp(since), |_, p| out.push(p.at.x));
    out
}

#[test]
fn changed_rows_are_exactly_the_values_that_changed() {
    let mut s = Store::new();
    let ids: Vec<_> = (0..1500).map(|i| s.spawn(pos(i as f32))).collect();
    let c = s.component::<Pos>().unwrap();
    s.track(c);
    // Rows written before tracking count as changed at their page's stamp.
    assert_eq!(changed(&s, 0), Vec::<f32>::new());

    s.set_stamp(Stamp(5));
    // The same value is no change, by any path.
    s.get_mut::<Pos>(ids[3]).unwrap().at.x = 3.0;
    s.insert(ids[4], pos(4.0));
    assert_eq!(s.layout(c).field("at").unwrap().offset, 0);
    assert!(s.set_field::<Vec3>(ids[5], c, 0, Vec3::new(5.0, 0.0, 0.0)));
    s.each_mut::<Pos>(|_, p| p.at.y += 0.0);
    assert_eq!(changed(&s, 4), Vec::<f32>::new());

    s.get_mut::<Pos>(ids[10]).unwrap().at.x = -10.0;
    s.insert(ids[700], pos(-700.0));
    assert!(s.set_field::<Vec3>(ids[1400], c, 0, Vec3::new(-1400.0, 0.0, 0.0)));
    assert_eq!(changed(&s, 4), vec![-10.0, -700.0, -1400.0]);

    s.set_stamp(Stamp(6));
    s.each_mut::<Pos>(|_, p| {
        if p.at.x == 20.0 {
            p.at.x = -20.0;
        }
    });
    assert_eq!(changed(&s, 5), vec![-20.0]);
    assert_eq!(changed(&s, 4).len(), 4);
    let t = s.matching(&[c], &[]).next().unwrap();
    assert!(s.column_mut::<Pos>(t, 0).is_none());

    // A spawn is a change; a move to another table and a swap-remove carry
    // a row's stamp with it.
    s.set_stamp(Stamp(7));
    s.spawn(pos(9999.0));
    s.insert(ids[10], Hp { alive: true, hp: 1 });
    s.despawn(ids[0]);
    let mut got = changed(&s, 6);
    got.sort_by(f32::total_cmp);
    assert_eq!(got, vec![9999.0]);
    let mut got = changed(&s, 4);
    got.sort_by(f32::total_cmp);
    assert_eq!(got, vec![-1400.0, -700.0, -20.0, -10.0, 9999.0]);

    // The row stamps are part of the revision.
    let before = s.clone();
    s.set_stamp(Stamp(8));
    s.get_mut::<Pos>(ids[30]).unwrap().at.x = -30.0;
    assert_ne!(s.hash(), before.hash());
    assert_eq!(changed(&before, 7), Vec::<f32>::new());
}

#[test]
fn pages_hand_out_each_page_as_slices() {
    let mut s = Store::new();
    for i in 0..1200 {
        s.spawn(pos(i as f32));
    }
    for i in 0..10 {
        s.spawn((pos(-(i as f32)), Frozen {}));
    }
    let pages: Vec<_> = s
        .pages::<Pos>()
        .map(|(ids, v)| (ids.len(), v.len()))
        .collect();
    assert_eq!(pages, vec![(512, 512), (512, 512), (176, 176), (10, 10)]);
    let sum: f32 = s.pages::<Pos>().flat_map(|(_, v)| v).map(|p| p.at.x).sum();
    assert_eq!(sum, (0..1200).sum::<i32>() as f32 - 45.0);
    assert_eq!(s.pages::<Hp>().count(), 0);
}

#[derive(Clone, Debug, PartialEq)]
struct Gold(u64);

impl Resource for Gold {
    const NAME: &'static str = "test::Gold";
    fn save(&self, out: &mut Vec<u8>) -> bool {
        out.extend_from_slice(&self.0.to_le_bytes());
        true
    }
    fn load(bytes: &[u8]) -> Option<Gold> {
        Some(Gold(u64::from_le_bytes(bytes.try_into().ok()?)))
    }
}

/// A store with churn: several tables over pages, a free chain, tracked
/// rows, events across pages and resources saved and not.
fn churned() -> (Store, Vec<EntityId>) {
    let mut s = Store::new();
    let p = s.register::<Pos>().unwrap();
    s.track(p);
    let mut ids = Vec::new();
    for i in 0..3000 {
        s.set_stamp(Stamp(i / 500));
        let id = match i % 3 {
            0 => s.spawn(pos(i as f32)),
            1 => s.spawn((
                pos(i as f32),
                Hp {
                    alive: i % 2 == 0,
                    hp: i as i64,
                },
            )),
            _ => s.spawn((pos(i as f32), Frozen {})),
        };
        ids.push(id);
    }
    s.set_stamp(Stamp(7));
    for i in (0..3000).step_by(7) {
        s.despawn(ids[i]);
    }
    for i in (1..3000).step_by(11) {
        if let Some(mut p) = s.get_mut::<Pos>(ids[i]) {
            p.at.y = -1.0;
        }
    }
    s.set_stamp(Stamp(8));
    for i in 0..2500 {
        s.send(Hit {
            who: ids[i % 3000],
            damage: i as i32,
        });
    }
    s.insert_resource(Gold(42));
    s.insert_resource(Score(vec![1, 2]));
    (s, ids)
}

#[test]
fn a_restored_revision_hashes_and_encodes_as_the_original() {
    let (mut s, ids) = churned();
    let bytes = s.encode();
    let (mut r, report) = s.restore(&bytes).unwrap();
    assert_eq!(report, Restored::default());
    assert_eq!(r.hash(), s.hash());
    assert_eq!(r.encode(), bytes);
    assert_eq!(r.len(), s.len());
    assert_eq!(r.resource::<Gold>(), Some(&Gold(42)));
    // A resource that does not save is no part of the revision.
    assert!(r.resource::<Score>().is_none());
    assert_eq!(changed(&r, 6), changed(&s, 6));
    assert_eq!(r.read::<Hit>(Stamp(0)).count(), 2500);
    // The two go on alike: the same next ids, the same pages.
    for st in [&mut s, &mut r] {
        st.set_stamp(Stamp(9));
        let a = st.spawn(pos(-5.0));
        assert_eq!(a.index(), ids[2996].index());
        st.despawn(ids[1]);
        st.get_mut::<Pos>(ids[2]).unwrap().at.z = 3.0;
    }
    assert_eq!(r.hash(), s.hash());
}

#[test]
fn a_restore_into_a_later_build_converts_by_field_name() {
    let (s, ids) = churned();
    let bytes = s.encode();
    // The later build: `Hp` reordered, narrowed and with a new field, no
    // `Frozen`, `Hit` as before.
    let mut later = Store::new();
    later.register::<Pos>().unwrap();
    let hp = later
        .register_layout(Layout::new(
            "test::Hp",
            &[
                ("armor", FieldKind::Quat),
                ("hp", FieldKind::I32),
                ("alive", FieldKind::Bool),
            ],
        ))
        .unwrap();
    later.register_event::<Hit>().unwrap();
    later.register_resource::<Gold>();
    let (r, report) = later.restore(&bytes).unwrap();
    assert_eq!(report.converted, vec!["test::Hp".to_string()]);
    assert_eq!(report.dropped, vec!["test::Frozen".to_string()]);
    assert_eq!(r.len(), s.len());
    let id = ids[4];
    assert_eq!(r.field::<i32>(id, hp, 1), Some(4));
    assert_eq!(r.field::<bool>(id, hp, 2), Some(true));
    assert_eq!(
        r.field::<viso_math::Quat>(id, hp, 0),
        Some(viso_math::Quat::IDENTITY)
    );
    // `Frozen`'s rows joined the plain `Pos` table.
    assert_eq!(r.get::<Pos>(ids[5]).unwrap().at.x, 5.0);
    assert_eq!(r.read::<Hit>(Stamp(0)).count(), 2500);
    assert_eq!(r.resource::<Gold>(), Some(&Gold(42)));
    // The same conversion every time.
    assert_eq!(later.restore(&bytes).unwrap().0.hash(), r.hash());
}

#[test]
fn a_cut_or_corrupt_revision_is_an_error_not_a_panic() {
    let mut s = Store::new();
    let a = s.spawn((pos(1.0), Hp { alive: true, hp: 2 }));
    s.spawn(pos(2.0));
    s.despawn(a);
    s.spawn((pos(3.0), Frozen {}));
    s.send(Hit { who: a, damage: 1 });
    s.insert_resource(Gold(1));
    let bytes = s.encode();
    s.restore(&bytes).unwrap();
    for n in 0..bytes.len() {
        assert!(s.restore(&bytes[..n]).is_err(), "cut at {n}");
    }
    for i in 0..bytes.len() {
        for flip in [1u8, 0x80, 0xff] {
            let mut b = bytes.clone();
            b[i] ^= flip;
            let _ = s.restore(&b);
        }
    }
}

#[test]
fn a_marker_gaining_fields_starts_at_zero_and_one_losing_them_keeps_its_rows() {
    let (s, ids) = churned();
    let bytes = s.encode();
    let mut later = Store::new();
    later.register::<Pos>().unwrap();
    let hp = later.register_layout(Layout::new("test::Hp", &[])).unwrap();
    later.register_resource::<Gold>();
    let frozen = later
        .register_layout(Layout::new(
            "test::Frozen",
            &[("since", FieldKind::U32), ("spin", FieldKind::Quat)],
        ))
        .unwrap();
    let (r, report) = later.restore(&bytes).unwrap();
    assert_eq!(report.converted.len(), 2);
    assert_eq!(report.dropped, vec!["test::Hit".to_string()]);
    assert!(r.has_component(ids[4], hp));
    assert_eq!(r.field::<u32>(ids[5], frozen, 0), Some(0));
    assert_eq!(
        r.field::<viso_math::Quat>(ids[5], frozen, 1),
        Some(viso_math::Quat::IDENTITY)
    );
    assert_eq!(r.get::<Pos>(ids[5]).unwrap().at.x, 5.0);
}

#[test]
fn stamps_order_by_tick_then_phase_then_system() {
    let s = Stamp::at(7, 2, 5);
    assert_eq!((s.tick(), s.phase(), s.order()), (7, 2, 5));
    assert!(Stamp::at(7, 2, 5) < Stamp::at(7, 2, 6));
    assert!(Stamp::at(7, 2, 6) < Stamp::commit(7, 2));
    assert!(Stamp::commit(7, 2) < Stamp::at(7, 3, 0));
    assert!(Stamp::commit(7, 255) < Stamp::at(8, 0, 0));
}

#[test]
fn an_aborted_transaction_leaves_the_store_as_it_was() {
    let (mut s, ids) = churned();
    let hit = s.register_event::<Hit>().unwrap();
    let hp = s.component::<Hp>().unwrap();
    let p = s.component::<Pos>().unwrap();
    let gold = s.register_resource::<Gold>();
    let before = s.hash();
    let held = s.clone();
    let encoded = s.encode();
    let mut log = UndoLog::new();
    let mut txn = s.transaction(&mut log, Stamp(20));
    // The same row twice: the earliest value comes back.
    assert!(txn.set_field::<i64>(ids[1], hp, 1, 99));
    assert!(txn.set_field::<i64>(ids[1], hp, 1, 98));
    let mut rec = [0u8; 16];
    rec[0] = 1;
    assert!(txn.set_record(ids[4], hp, &rec));
    assert!(!txn.set_record(ids[4], hp, &[2u8; 16]));
    txn.update::<()>(p, |_, _, new| {
        new[0] ^= 0x40;
        Ok(())
    })
    .unwrap();
    assert!(txn.set_field(ids[2], p, 0, Vec3::new(-7.0, 0.0, 0.0)));
    for _ in 0..1500 {
        txn.send_record(hit, &[0u8; 12]);
    }
    txn.resource_mut::<Gold>(gold).unwrap().0 = 7;
    txn.abort();
    assert_eq!(s.hash(), before);
    assert_eq!(s.encode(), encoded);
    assert_eq!(held.hash(), before);
    assert_eq!(s.resource::<Gold>(), Some(&Gold(42)));
    assert_eq!(s.read::<Hit>(Stamp(0)).count(), 2500);

    // Committed, the writes stay and tracked rows are stamped.
    let mut txn = s.transaction(&mut log, Stamp(21));
    assert!(txn.set_field(ids[2], p, 0, Vec3::new(2.0, 5.0, 0.0)));
    txn.commit();
    assert_eq!(s.get::<Pos>(ids[2]).unwrap().at.y, 5.0);
    assert_eq!(changed(&s, 20), vec![2.0]);
}

#[test]
fn a_write_to_a_shared_page_logs_the_page_once_and_aborts_whole() {
    let mut s = Store::new();
    let ids: Vec<_> = (0..1500).map(|i| s.spawn(pos(i as f32))).collect();
    let p = s.component::<Pos>().unwrap();
    s.track(p);
    let before = s.hash();
    let encoded = s.encode();
    let mut log = UndoLog::new();
    // Unique pages: each row's record is logged.
    let mut txn = s.transaction(&mut log, Stamp(20));
    for &id in &ids[..100] {
        assert!(txn.set_field(id, p, 0, Vec3::new(-1.0, 0.0, 0.0)));
    }
    assert_eq!(txn.logged(), 100);
    txn.abort();
    assert_eq!(s.hash(), before);
    let held = s.clone();
    let mut txn = s.transaction(&mut log, Stamp(20));
    // Held by a revision: the page is logged whole, once.
    for &id in &ids[..100] {
        assert!(txn.set_field(id, p, 0, Vec3::new(-1.0, 0.0, 0.0)));
    }
    assert_eq!(txn.logged(), 1);
    // The page is shared again mid-transaction: logged whole again, and
    // the abort still finds every row as it began.
    let mid = txn.store().clone();
    for &id in &ids[..1500] {
        assert!(txn.set_field(id, p, 0, Vec3::new(-2.0, 0.0, 0.0)));
    }
    txn.abort();
    assert_eq!(s.hash(), before);
    assert_eq!(s.encode(), encoded);
    assert_eq!(held.hash(), before);
    assert_eq!(mid.get::<Pos>(ids[5]).unwrap().at.x, -1.0);
    assert_eq!(changed(&s, 19), Vec::<f32>::new());
    // Committed, every written row is stamped.
    let mut txn = s.transaction(&mut log, Stamp(21));
    for &id in &ids[..3] {
        assert!(txn.set_field(id, p, 0, Vec3::new(-3.0, 0.0, 0.0)));
    }
    txn.commit();
    assert_eq!(changed(&s, 20), vec![-3.0; 3]);
    drop(held);
}

#[test]
fn writes_to_the_page_last_written_log_each_row_and_abort_in_order() {
    let mut s = Store::new();
    let ids: Vec<_> = (0..3000).map(|i| s.spawn(pos(i as f32))).collect();
    let p = s.component::<Pos>().unwrap();
    s.track(p);
    let before = s.hash();
    let encoded = s.encode();
    let mut log = UndoLog::new();
    // Rows of one page, then another, then back, one row twice.
    let order = [3usize, 4, 3, 2000, 2001, 5, 3];
    let mut txn = s.transaction(&mut log, Stamp(20));
    for (k, &i) in order.iter().enumerate() {
        assert!(txn.set_field(ids[i], p, 0, Vec3::new(-(k as f32) - 1.0, 0.0, 0.0)));
    }
    assert_eq!(txn.logged(), order.len());
    txn.abort();
    assert_eq!(s.hash(), before);
    assert_eq!(s.encode(), encoded);
    assert_eq!(changed(&s, 19), Vec::<f32>::new());
    let mut txn = s.transaction(&mut log, Stamp(21));
    for (k, &i) in order.iter().enumerate() {
        assert!(txn.set_field(ids[i], p, 0, Vec3::new(-(k as f32) - 1.0, 0.0, 0.0)));
    }
    txn.commit();
    // The last write to each row stands, and each row written is stamped.
    let x = |i: usize| s.get::<Pos>(ids[i]).unwrap().at.x;
    assert_eq!(
        [x(3), x(4), x(2000), x(2001), x(5)],
        [-7.0, -2.0, -4.0, -5.0, -6.0]
    );
    let mut stamped = changed(&s, 20);
    stamped.sort_by(f32::total_cmp);
    assert_eq!(stamped, [-7.0, -6.0, -5.0, -4.0, -2.0]);
}

#[test]
fn an_update_that_fails_writes_nothing() {
    let (mut s, _) = churned();
    let p = s.component::<Pos>().unwrap();
    let before = s.hash();
    let mut log = UndoLog::new();
    let mut txn = s.transaction(&mut log, Stamp(20));
    let mut n = 0;
    let r = txn.update(p, |_, _, new| {
        n += 1;
        new[0] = 0xff;
        if n == 1000 { Err("fault") } else { Ok(()) }
    });
    assert_eq!(r, Err("fault"));
    txn.commit();
    assert_eq!(s.hash(), before);
}

#[test]
fn a_typed_update_writes_as_the_byte_update() {
    let (mut a, _) = churned();
    let mut b = a.clone();
    let p = a.component::<Pos>().unwrap();
    let mut log = UndoLog::new();
    let mut txn = a.transaction(&mut log, Stamp(20));
    txn.update::<()>(p, |_, old, new| {
        let x = f32::from_ne_bytes(old[..4].try_into().unwrap());
        // Every third row is rewritten with its own value: no change.
        let x = if (x as u32).is_multiple_of(3) {
            x
        } else {
            x + 1.0
        };
        new[..4].copy_from_slice(&x.to_ne_bytes());
        Ok(())
    })
    .unwrap();
    txn.commit();
    let mut txn = b.transaction(&mut log, Stamp(20));
    txn.update_as::<Pos, ()>(|_, old, new| {
        if !(old.at.x as u32).is_multiple_of(3) {
            new.at.x += 1.0;
        }
        Ok(())
    })
    .unwrap();
    txn.commit();
    assert_eq!(a.hash(), b.hash());
    assert_eq!(changed(&a, 19), changed(&b, 19));
    assert!(!changed(&b, 19).is_empty());
}

#[test]
fn a_batch_spawns_as_one_by_one() {
    let (mut a, _) = churned();
    let mut b = a.clone();
    let make = |i: u32| {
        (
            pos(i as f32),
            Hp {
                alive: i.is_multiple_of(2),
                hp: i64::from(i),
            },
            Frozen {},
        )
    };
    let mut one = Vec::new();
    for i in 0..5000 {
        one.push(a.spawn(make(i)));
    }
    let mut batch = Vec::new();
    b.spawn_batch((0..5000).map(make), &mut batch);
    assert_eq!(one, batch);
    assert_eq!(a.hash(), b.hash());
}

#[test]
fn a_reserved_id_is_real_at_once_and_given_back_leaves_no_trace() {
    let (mut s, ids) = churned();
    let p = s.component::<Pos>().unwrap();
    assert!(ids.iter().any(|&id| s.despawn(id)));
    let (hash, encoded) = (s.hash(), s.encode());
    // The ids the next spawns would get, the last freed first.
    let mut next = s.clone();
    let would = [next.spawn(pos(0.0)), next.spawn(pos(0.0))];
    let a = s.reserve();
    let b = s.reserve();
    assert_eq!([a, b], would);
    assert!(!s.contains(a) && !s.contains(b));
    s.unreserve(b);
    s.unreserve(a);
    assert_eq!((s.hash(), s.encode()), (hash, encoded.clone()));

    // Committed, a reservation is the spawn's id.
    let a = s.reserve();
    let b = s.reserve();
    let mut cmds = s.commands(0);
    let rec = pos(5.0);
    // SAFETY: a `Pos` is a plain record.
    let bytes =
        unsafe { core::slice::from_raw_parts((&raw const rec).cast::<u8>(), size_of::<Pos>()) };
    cmds.spawn_reserved(a, &[(p, bytes)]).unwrap();
    let kept = cmds.len();
    cmds.spawn_reserved(b, &[(p, bytes)]).unwrap();
    cmds.despawn(a);
    // A fault drops what came after the mark, and gives its ids back.
    cmds.truncate(kept);
    let dropped: Vec<_> = cmds.reservations().collect();
    assert_eq!(dropped, vec![a]);
    s.unreserve(b);
    assert_eq!(s.commit([&mut cmds]), 0);
    assert_eq!(s.get::<Pos>(a).unwrap().at.x, 5.0);
    assert!(!s.contains(b));
    // The next reservation is the slot given back.
    assert_eq!(s.reserve(), b);

    // A new slot given back is dropped, its chunk with it.
    let mut empty = Store::new();
    let before = (empty.hash(), empty.encode());
    let n = empty.reserve();
    assert_eq!(n, EntityId::new(0, 0));
    empty.unreserve(n);
    assert_eq!((empty.hash(), empty.encode()), before);
}

crate::component! {
    "test::M0",
    pub struct M0 {}
}
crate::component! {
    "test::M1",
    pub struct M1 {}
}
crate::component! {
    "test::M2",
    pub struct M2 {}
}

#[test]
fn markers_splitting_rows_into_sparse_tables_are_named() {
    let mut s = Store::new();
    for i in 0..4096 {
        s.spawn((pos(i as f32),));
    }
    let stats = s.table_stats();
    assert_eq!((stats.sparse, stats.warning()), (0, None));
    let base = stats.tables;

    // Every combination of three markers on a few rows each: eight tables of
    // the same data, each far from a page.
    for i in 0..24u32 {
        let id = s.spawn((pos(i as f32),));
        if i & 1 != 0 {
            s.insert(id, M0 {});
        }
        if i & 2 != 0 {
            s.insert(id, M1 {});
        }
        if i & 4 != 0 {
            s.insert(id, M2 {});
        }
    }
    let stats = s.table_stats();
    assert_eq!(stats.tables, base + 7);
    assert_eq!(stats.sparse, 7, "the first table holds pages");
    assert_eq!(
        &*stats.split,
        ["test::M0", "test::M1", "test::M2"].map(Into::into)
    );
    let warning = stats.warning().expect("a warning");
    assert!(warning.contains("7 of "), "{warning}");
}

#[test]
fn region_splits_are_no_marker_splits() {
    // A few rows in each of many regions: every region table is sparse,
    // and nothing is to blame.
    let (mut s, _) = gridded();
    for i in 0..400 {
        s.spawn(at((i % 100) as f32 * 10.0 + 5.0, 0.0));
    }
    let stats = s.table_stats();
    assert_eq!(stats.sparse, 100);
    assert_eq!((stats.split_sparse, stats.warning()), (0, None));
    // Markers splitting the rows of one region are still named, and only
    // their tables counted.
    for i in 0..24u32 {
        let id = s.spawn(at(5.0, 0.0));
        if i & 1 != 0 {
            s.insert(id, M0 {});
        }
        if i & 2 != 0 {
            s.insert(id, M1 {});
        }
        if i & 4 != 0 {
            s.insert(id, M2 {});
        }
    }
    let stats = s.table_stats();
    assert_eq!(stats.split_sparse, 8);
    let warning = stats.warning().expect("a warning");
    assert!(warning.starts_with("8 of "), "{warning}");
}

#[test]
fn a_transaction_writing_the_same_value_copies_and_stamps_nothing() {
    let mut s = Store::new();
    let ids: Vec<EntityId> = (0..8).map(|i| s.spawn((pos(i as f32),))).collect();
    let p = s.component::<Pos>().unwrap();
    let held = s.clone();
    let t = s.matching(&[p], &[]).next().unwrap();
    let stamp = s.table(t).stamp(p, 0);
    let mut log = UndoLog::new();
    let mut txn = s.transaction(&mut log, Stamp(50));
    assert!(txn.set_field(ids[2], p, 0, Vec3::new(2.0, 0.0, 0.0)));
    let mut rec = [0u8; 12];
    rec[..4].copy_from_slice(&5.0f32.to_le_bytes());
    assert!(txn.set_record(ids[5], p, &rec));
    assert_eq!(txn.write::<Pos, _>(ids[6], p, |v| v.at.x += 0.0), Some(()));
    txn.commit();
    assert!(log.is_empty(), "nothing logged");
    assert!(
        s.table(t).same_column(&held.table(t), p, 0),
        "the page is still shared"
    );
    assert_eq!(s.table(t).stamp(p, 0), stamp);
}

#[test]
fn a_pending_part_is_the_last_one_given_and_forgotten_by_a_truncate() {
    let mut s = Store::new();
    s.register::<Pos>().unwrap();
    s.register::<Hp>().unwrap();
    let mut c = s.commands(0);
    let ids: Vec<EntityId> = (0..300).map(|i| c.spawn(pos(i as f32))).collect();
    for (i, &id) in ids.iter().enumerate() {
        c.insert(id, pos(1000.0 + i as f32));
    }
    let mark = c.len();
    c.insert(ids[7], pos(-1.0));
    c.insert(ids[7], Hp { alive: true, hp: 7 });
    assert_eq!(c.pending_part::<Pos>(ids[7]).map(|p| p.at.x), Some(-1.0));
    assert_eq!(c.pending_part::<Hp>(ids[7]).map(|h| h.hp), Some(7));
    c.truncate(mark);
    assert_eq!(c.pending_part::<Pos>(ids[7]).map(|p| p.at.x), Some(1007.0));
    assert_eq!(c.pending_part::<Hp>(ids[7]), None);
    assert_eq!(
        c.pending_part::<Pos>(ids[299]).map(|p| p.at.x),
        Some(1299.0)
    );
    c.clear();
    assert_eq!(c.pending_part::<Pos>(ids[7]), None);
}

fn at(x: f32, z: f32) -> Pos {
    Pos {
        at: Vec3::new(x, 0.0, z),
    }
}

/// A store grouping `Pos` by 10-metre cells.
fn gridded() -> (Store, ComponentId) {
    let mut s = Store::new();
    let c = s.register::<Pos>().unwrap();
    s.set_grid(Some(RegionGrid::new(10.0, c, 0)));
    (s, c)
}

#[test]
fn rows_group_by_the_cell_they_stand_in() {
    let (mut s, _) = gridded();
    let a = s.spawn(at(1.0, 1.0));
    let b = s.spawn(at(25.0, -3.0));
    let c = s.spawn(at(2.0, 8.0));
    let d = s.spawn(Hp { alive: true, hp: 1 });
    let cell = |x, z| RegionGrid::region(x, z);
    assert_eq!(s.region_of(a), Some(cell(0, 0)));
    assert_eq!(s.region_of(b), Some(cell(2, -1)));
    assert_eq!(s.region_of(c), s.region_of(a), "one cell, one table");
    assert_eq!(s.region_of(d), Some(NO_REGION), "no position");
    assert_eq!(s.tables(), 3 + 1, "the empty table and three");
    assert_eq!(RegionGrid::cell(cell(2, -1)), Some((2, -1)));
    assert_eq!(s.regroup(), 0, "spawned in place");
    // Losing the position leaves the grid.
    s.remove::<Pos>(c);
    assert_eq!(s.region_of(c), Some(NO_REGION));
}

#[test]
fn an_entity_moves_once_past_the_margin_and_in_id_order() {
    let (mut s, _) = gridded();
    let a = s.spawn(at(5.0, 5.0));
    let b = s.spawn(at(6.0, 5.0));
    s.regroup();
    s.set_stamp(Stamp(5));
    // Within the margin (1.25 m) past the edge: it stays.
    s.get_mut::<Pos>(b).unwrap().at.x = 11.0;
    assert_eq!(s.regroup(), 0);
    assert_eq!(s.region_of(b), Some(RegionGrid::region(0, 0)));
    // Past it: it moves, then stays as it wobbles back over the edge.
    s.set_stamp(Stamp(6));
    s.get_mut::<Pos>(b).unwrap().at.x = 11.5;
    s.get_mut::<Pos>(a).unwrap().at.z = -1.5;
    assert_eq!(s.regroup(), 2);
    assert_eq!(s.region_of(b), Some(RegionGrid::region(1, 0)));
    assert_eq!(s.region_of(a), Some(RegionGrid::region(0, -1)));
    s.set_stamp(Stamp(7));
    s.get_mut::<Pos>(b).unwrap().at.x = 9.0;
    assert_eq!(s.regroup(), 0, "hysteresis");
    // The same moves in another order reach the same store.
    let (mut t, _) = gridded();
    let a2 = t.spawn(at(5.0, 5.0));
    let b2 = t.spawn(at(6.0, 5.0));
    t.regroup();
    t.set_stamp(Stamp(6));
    t.get_mut::<Pos>(a2).unwrap().at.z = -1.5;
    t.get_mut::<Pos>(b2).unwrap().at.x = 11.5;
    assert_eq!(t.regroup(), 2);
    t.set_stamp(Stamp(7));
    t.get_mut::<Pos>(b2).unwrap().at.x = 9.0;
    assert_eq!(t.hash(), s.hash());
}

#[test]
fn a_regroup_reads_only_the_pages_written_since() {
    let (mut s, _) = gridded();
    let ids: Vec<_> = (0..2000)
        .map(|i| s.spawn(at((i % 7) as f32, 0.0)))
        .collect();
    s.regroup();
    s.set_stamp(Stamp(3));
    assert_eq!(s.regroup(), 0, "nothing written");
    // Only the written page is read.
    s.get_mut::<Pos>(ids[1500]).unwrap().at.x = 40.0;
    assert_eq!(s.regroup(), 1);
    assert_eq!(s.region_of(ids[1500]), Some(RegionGrid::region(4, 0)));
}

#[test]
fn one_region_hashes_and_encodes_as_before_and_regions_round_trip() {
    let mut plain = Store::new();
    plain.register::<Pos>().unwrap();
    let (mut s, _) = gridded();
    for i in 0..50 {
        plain.spawn(at(i as f32 * 3.0, 0.0));
        s.spawn(at(i as f32 * 3.0, 0.0));
    }
    // Without a grid nothing moves; with one, the rows sit in 15 regions.
    assert_eq!(plain.regroup(), 0);
    assert_eq!(plain.tables(), 2);
    assert_eq!(s.tables(), 1 + 15, "the empty table and a region a cell");
    assert_ne!(plain.hash(), s.hash(), "the regions are in the hash");
    for store in [&plain, &s] {
        let (back, _) = store.restore(&store.encode()).unwrap();
        assert_eq!(back.hash(), store.hash());
        assert_eq!(back.encode(), store.encode());
    }
    // Dropping the grid folds every row back into region 0, in id order.
    s.set_grid(None);
    assert_eq!(order(&s), order(&plain));
    s.each::<Pos>(|id, _| assert_eq!(s.region_of(id), Some(NO_REGION)));
}

#[test]
fn queries_visit_sets_then_regions_and_an_emptied_table_hashes_as_none() {
    let (mut s, _) = gridded();
    // The far region's table is made first, the near one's after, then the
    // second set's.
    let far = s.spawn(at(25.0, 0.0));
    let near = s.spawn(at(5.0, 0.0));
    let both = s.spawn((at(15.0, 0.0), Hp { alive: true, hp: 1 }));
    assert!(s.region_of(near) < s.region_of(far));
    let ids: Vec<_> = order(&s).iter().map(|&(id, _)| id).collect();
    assert_eq!(ids, [near, far, both], "by set, then region");

    // Worlds of the same rows hash alike whatever tables they made and
    // emptied.
    let world = |extra: Box<dyn Fn(&mut Store) -> EntityId>| {
        let (mut t, _) = gridded();
        t.spawn(at(25.0, 0.0));
        t.spawn(at(5.0, 0.0));
        t.spawn((at(15.0, 0.0), Hp { alive: true, hp: 1 }));
        let gone = extra(&mut t);
        t.despawn(gone);
        t
    };
    let a = world(Box::new(|t| t.spawn(at(95.0, 0.0))));
    let b = world(Box::new(|t| t.spawn(Hp { alive: true, hp: 9 })));
    assert_eq!(
        (a.tables(), b.tables()),
        (5, 5),
        "each keeps its emptied table"
    );
    assert_eq!(a.hash(), b.hash(), "which is no part of the content");
    assert_eq!(a.encode(), b.encode(), "nor of the encoding");
}

#[test]
fn query_order_and_the_hash_are_the_same_whichever_set_was_made_first() {
    let a = {
        let (mut s, _) = gridded();
        let one = s.spawn(at(5.0, 0.0));
        let two = s.spawn((at(5.0, 0.0), Hp { alive: true, hp: 1 }));
        (s, one, two)
    };
    // The same rows, the set with `Hp` made first.
    let b = {
        let (mut s, _) = gridded();
        let one = s.spawn((at(5.0, 0.0), Hp { alive: true, hp: 1 }));
        let two = s.spawn((at(5.0, 0.0), Hp { alive: true, hp: 1 }));
        assert!(s.remove::<Hp>(one));
        (s, one, two)
    };
    assert_eq!((a.1, a.2), (b.1, b.2));
    let ids = |s: &Store| order(s).iter().map(|&(id, _)| id).collect::<Vec<_>>();
    assert_eq!(ids(&a.0), ids(&b.0));
    assert_eq!(a.0.hash(), b.0.hash());
}

#[test]
fn a_revision_shares_the_regions_neither_writes() {
    let (mut s, _) = gridded();
    let ids: Vec<_> = (0..40)
        .map(|i| s.spawn(at((i % 4) as f32 * 10.0 + 5.0, 0.0)))
        .collect();
    let before = s.hash();
    let held = s.clone();
    assert_eq!(s.tables.shared_regions(&held.tables), 1 + 4, "all of them");
    s.set_stamp(Stamp(9));
    s.get_mut::<Pos>(ids[1]).unwrap().at.y = 3.0;
    assert_eq!(
        s.tables.shared_regions(&held.tables),
        1 + 3,
        "all but the one written"
    );
    assert_eq!(held.hash(), before);
    assert_eq!(held.get::<Pos>(ids[1]).unwrap().at.y, 0.0);
    assert_ne!(s.hash(), before);
    // Moving a row writes both regions.
    s.set_stamp(Stamp(10));
    s.get_mut::<Pos>(ids[2]).unwrap().at.x = 35.0;
    s.regroup();
    assert_eq!(s.tables.shared_regions(&held.tables), 1 + 1);
    assert_eq!(held.hash(), before);
}

fn pos_record(x: f32, z: f32) -> Vec<u8> {
    [x, 0.0, z].iter().flat_map(|v| v.to_ne_bytes()).collect()
}

fn hp_record(hp: i64) -> Vec<u8> {
    let mut bytes = vec![1u8, 0, 0, 0, 0, 0, 0, 0];
    bytes.extend_from_slice(&hp.to_ne_bytes());
    bytes
}

#[test]
fn a_template_spawn_is_the_spawn_of_its_records() {
    let (mut listed, p) = gridded();
    let hp = listed.register::<Hp>().unwrap();
    let frozen = listed.register::<Frozen>().unwrap();
    let hit = listed.register::<Hit>().unwrap();
    let mut copied = listed.clone();
    // A pending id of no slot resolves to nobody, as a commit has it; one
    // only a writer could resolve makes no template.
    let size = copied.layout(hit).size as usize;
    let hit_record = |who: EntityId| {
        let mut bytes = vec![0u8; size];
        bytes[..4].copy_from_slice(&who.index().to_ne_bytes());
        bytes[4..8].copy_from_slice(&who.generation().to_ne_bytes());
        bytes
    };
    let nobody = hit_record(EntityId::new(u32::MAX, u32::MAX));
    let pending = hit_record(EntityId::new(3, u32::MAX));
    assert!(copied.row_template(&[(hit, &pending)]).is_err());
    let template = alloc::sync::Arc::new(
        copied
            .row_template(&[
                (p, &pos_record(0.0, 0.0)),
                (hp, &hp_record(9)),
                (hit, &nobody),
            ])
            .unwrap(),
    );
    let places = [(1.0, 1.0), (25.0, -3.0), (2.0, 8.0), (-40.0, 0.5)];
    let (mut a, mut b) = (listed.commands(0), copied.commands(0));
    for &(x, z) in &places {
        let (pos, hp_bytes) = (pos_record(x, z), hp_record(9));
        let id = listed.reserve();
        a.spawn_reserved_from(
            id,
            [(hp, &hp_bytes[..]), (p, &pos[..]), (hit, &nobody[..])].into_iter(),
        )
        .unwrap();
        let id = copied.reserve();
        b.spawn_template_reserved(id, &template, [(p, &pos[..])].into_iter())
            .unwrap();
        assert_eq!(b.pending_part::<Pos>(id).map(|q| q.at.z), Some(z));
        assert_eq!(b.pending_part::<Hp>(id).map(|h| h.hp), Some(9));
    }
    // Neither a component outside the template nor a bad record patches it.
    let id = copied.reserve();
    assert!(
        b.spawn_template_reserved(id, &template, [(frozen, &[][..])].into_iter())
            .is_err()
    );
    assert!(
        b.spawn_template_reserved(id, &template, [(p, &[0u8; 4][..])].into_iter())
            .is_err()
    );
    copied.unreserve(id);
    listed.commit([&mut a]);
    copied.commit([&mut b]);
    assert_eq!(copied.hash(), listed.hash());
    assert_eq!(copied.encode(), listed.encode());
    assert_eq!(copied.tables(), listed.tables(), "one table a cell");
}

/// A gridded store of a few `Pos` rows and `Hit` rows naming them, region
/// by region.
fn hits(s: &mut Store, x: f32) -> (EntityId, EntityId) {
    let a = s.spawn(at(x, 0.0));
    let b = s.spawn((at(x + 1.0, 0.0), Hit { who: a, damage: 3 }));
    (a, b)
}

fn hit_of(s: &Store, id: EntityId) -> Option<EntityId> {
    s.get::<Hit>(id).map(|h| h.who)
}

#[test]
fn a_region_taken_out_and_spliced_back_holds_the_same_rows_under_new_ids() {
    let (mut s, _) = gridded();
    s.register::<Hit>().unwrap();
    let (a, b) = hits(&mut s, 1.0);
    let (c, d) = hits(&mut s, 21.0);
    // A hit across regions names nobody once its region is taken out.
    let across = s.spawn((at(22.0, 0.0), Hit { who: a, damage: 1 }));
    let before = s.hash();
    let region = s.region_of(a).unwrap();
    let image = s.take_rows(Some(region));
    assert_eq!((image.len(), s.len()), (2, 3));
    assert!(!s.contains(a) && !s.contains(b));
    assert_eq!(hit_of(&s, d), Some(c), "the other region is as it was");
    assert_eq!(hit_of(&s, across), Some(a), "a stale id, found nowhere");
    assert!(s.get::<Pos>(hit_of(&s, across).unwrap()).is_none());
    // The image's ids are its own, from 0, its hits through them.
    let ids: Vec<_> = order(&image).iter().map(|&(id, _)| id).collect();
    assert_eq!(ids, [EntityId::new(0, 0), EntityId::new(1, 0)]);
    assert_eq!(hit_of(&image, ids[1]), Some(ids[0]));
    // It encodes and restores as any store.
    let (back, _) = s.restore(&image.encode_rows()).unwrap();
    assert_eq!(back.hash(), image.hash());

    let n = s.splice(&back);
    assert_eq!((n, s.len()), (2, 5));
    let spliced: Vec<_> = order(&s)
        .into_iter()
        .filter(|&(_, x)| x < 10.0)
        .map(|(id, _)| id)
        .collect();
    assert_eq!(spliced.len(), 2);
    // New ids (the freed slots, last freed first), the hit through them.
    assert_eq!(hit_of(&s, spliced[1]), Some(spliced[0]));
    assert_eq!(s.region_of(spliced[0]), Some(region));
    assert!(
        spliced
            .iter()
            .all(|id| !matches!(*id, x if x == a || x == b))
    );
    assert_ne!(s.hash(), before, "the ids changed");
    // A second image splices next to the first, row by row.
    let more = s.restore(&image.encode_rows()).unwrap().0;
    s.splice(&more);
    assert_eq!(s.len(), 7);
    let (back, _) = s.restore(&s.encode()).unwrap();
    assert_eq!(back.hash(), s.hash());
}

#[test]
fn an_image_splices_only_into_a_store_of_its_layouts() {
    let mut s = Store::new();
    s.register::<Pos>().unwrap();
    s.spawn((at(1.0, 0.0),));
    let image = s.take_rows(None);
    // Registering more after the image keeps its layouts: it fits.
    s.register::<Hp>().unwrap();
    assert!(s.fits(&image));
    assert_eq!(s.splice(&image), 1);
    // A store whose first component is another reads it by the wrong
    // layout: it does not fit, and a splice stops rather than write.
    let mut other = Store::new();
    other.register::<Hp>().unwrap();
    other.register::<Pos>().unwrap();
    assert!(!other.fits(&image));
    let spliced = std::panic::catch_unwind(core::panic::AssertUnwindSafe(|| {
        other.splice(&image);
    }));
    assert!(spliced.is_err());
}

#[test]
fn a_splice_into_an_empty_table_shares_the_image_pages() {
    let (mut s, _) = gridded();
    s.register::<Hit>().unwrap();
    for i in 0..300 {
        s.spawn(at(1.0 + (i % 8) as f32, 0.0));
    }
    let image = s.take_rows(Some(RegionGrid::region(0, 0)));
    let (pages, _) = image.shared_pages(&s);
    assert_eq!(pages, 0);
    s.splice(&image);
    let (shared, total) = image.shared_pages(&s);
    // Every `Pos` page is shared; the entity pages are new.
    assert!(shared > 0 && shared < total, "{shared} of {total}");
    let xs: Vec<f32> = order(&s).iter().map(|&(_, x)| x).collect();
    let ys: Vec<f32> = order(&image).iter().map(|&(_, x)| x).collect();
    assert_eq!(xs, ys);
}

#[test]
fn dropped_regions_lend_their_tables_to_new_ones_and_the_count_stays_bounded() {
    let (mut s, _) = gridded();
    s.register::<Hit>().unwrap();
    hits(&mut s, -5.0);
    // A walk east, three regions held at a time.
    for step in 0..40 {
        let x = step as f32 * 10.0 + 1.0;
        hits(&mut s, x);
        if step >= 3 {
            let old = RegionGrid::region(step - 3, 0);
            let image = s.take_rows(Some(old));
            assert_eq!(image.len(), 2);
        }
        assert!(s.tables() <= 2 + 2 * 5, "{} tables at {step}", s.tables());
    }
    assert_eq!(s.len(), 2 + 3 * 2);
    // The world is as one that never held the dropped regions.
    let (mut fresh, _) = gridded();
    fresh.register::<Hit>().unwrap();
    let mut queried = Vec::new();
    s.each::<Pos>(|_, p| queried.push(p.at.x));
    hits(&mut fresh, -5.0);
    for step in 37..40 {
        hits(&mut fresh, step as f32 * 10.0 + 1.0);
    }
    let mut expected = Vec::new();
    fresh.each::<Pos>(|_, p| expected.push(p.at.x));
    assert_eq!(queried, expected, "query order is by set, then region");
    // Emptied by a despawn, a region drops too.
    let last = order(&s).last().unwrap().0;
    let gone = s.region_of(last).unwrap();
    s.each::<Pos>(|_, _| {});
    let in_gone: Vec<_> = order(&s)
        .into_iter()
        .filter(|&(id, _)| s.region_of(id) == Some(gone))
        .map(|(id, _)| id)
        .collect();
    for id in in_gone {
        s.despawn(id);
    }
    assert_eq!(s.drop_empty_regions(), 1);
    let (back, _) = s.restore(&s.encode()).unwrap();
    assert_eq!(back.hash(), s.hash());
}

/// Reduced regions spread over the ticks, neighbours on either axis apart,
/// each yielding one tick in `reduced_every`; and the tick a query last
/// yielded one is told only while the activities know it.
#[test]
fn reduced_regions_spread_over_their_ticks() {
    use super::region::KEPT;
    let mut a = Activities::new(Activity::Dormant, 4);
    let cells: Vec<(i32, i32)> = (0..8).flat_map(|x| (0..8).map(move |z| (x, z))).collect();
    a.set_all(
        10,
        cells
            .iter()
            .map(|&(x, z)| (RegionGrid::region(x, z), Activity::Reduced)),
        Activity::Dormant,
    );
    let first = |x: i32, z: i32| {
        (0..4)
            .find(|&t| a.yields(RegionGrid::region(x, z), t, 1, 7))
            .unwrap()
    };
    let mut by = [0; 4];
    for &(x, z) in &cells {
        let r = RegionGrid::region(x, z);
        let ticks = (0..40).filter(|&t| a.yields(r, t, 1, 7)).count();
        assert_eq!(ticks, 10);
        by[first(x, z) as usize] += 1;
    }
    assert!(by.iter().all(|&n| n >= 8), "{by:?}");
    let apart = |d: (i32, i32)| {
        cells
            .iter()
            .filter(|&&(x, z)| x + d.0 < 8 && z + d.1 < 8)
            .filter(|&&(x, z)| first(x, z) != first(x + d.0, z + d.1))
            .count()
    };
    assert!(apart((1, 0)) > 30 && apart((0, 1)) > 30);

    let r = RegionGrid::region(3, 3);
    let due = (20..24).find(|&t| a.yields(r, t, 1, 7)).unwrap();
    // On its tick, it looks back four; before it took the activity, at
    // tick 10, nothing is told; nor past what it keeps.
    assert_eq!(a.yielded_before(r, due + 4, 1, 7, 0), Some(due));
    assert_eq!(a.yielded_before(r, due + 1, 1, 7, 0), Some(due));
    assert_eq!(a.yielded_before(r, 12, 1, 7, 0), None);
    assert_eq!(a.yielded_before(r, due + 4, 1, 7, due + 1), None);
    // A run four in 8192 ticks looks back past what they keep: a listed
    // region's tick is its own however long ago.
    let turn = (1..)
        .map(|k: u64| k * 2048 - 7)
        .find(|&t| a.yields(r, t, 2048, 7))
        .unwrap();
    assert_eq!(a.yielded_before(r, turn + 2049, 2048, 7, 0), Some(turn));
    const { assert!(3 * 2048 > KEPT) };
    assert_eq!(
        a.yielded_before(r, turn + 3 * 2048 + 1, 2048, 7, 0),
        Some(turn)
    );
    // One at the rest's activity may have left the list: told only while
    // they keep it.
    let rest = Activities::new(Activity::Active, 1);
    let r = RegionGrid::region(30, 30);
    assert_eq!(rest.yielded_before(r, 10_000, 8192, 0, 0), Some(8192));
    assert_eq!(rest.yielded_before(r, 2 * 8192 - 1, 8192, 0, 0), None);
    // A system of every other tick yields it on one of its runs in four,
    // whatever the region's place.
    for &(x, z) in &cells {
        let r = RegionGrid::region(x, z);
        let runs: Vec<u64> = (0..80).filter(|&t| (t + 7) % 2 == 0).collect();
        let on: Vec<u64> = runs
            .iter()
            .copied()
            .filter(|&t| a.yields(r, t, 2, 7))
            .collect();
        assert_eq!(on.len(), 10, "{x} {z}");
        let last = *on.last().unwrap();
        assert_eq!(a.yielded_before(r, last + 1, 2, 7, 0), Some(last));
        assert_eq!(a.yielded_before(r, last + 8, 2, 7, 0), Some(last));
    }
}

/// The change stamps of `c` of every row of `region`, in row order.
fn row_stamps_of(s: &Store, c: ComponentId, region: u32) -> Vec<Stamp> {
    let mut out = Vec::new();
    for t in s.matching(&[c], &[]).collect::<Vec<_>>() {
        let table = &s.tables[t.0 as usize];
        if table.meta.region != region {
            continue;
        }
        let column = table.meta.column(c).unwrap();
        for p in 0..table.pages() {
            out.extend_from_slice(table.row_stamps(column, p).unwrap());
        }
    }
    out
}

/// A splice keeps each row's change stamps as the image holds them, into
/// an empty table (sharing its pages) or after rows already there (copying
/// them) alike.
#[test]
fn both_splice_paths_keep_the_images_row_stamps() {
    let (mut s, c) = gridded();
    s.track(c);
    let region = RegionGrid::region(0, 0);
    s.set_stamp(Stamp(5));
    let ids: Vec<EntityId> = (0..300)
        .map(|i| s.spawn(at(1.0 + (i % 8) as f32, 0.0)))
        .collect();
    s.set_stamp(Stamp(9));
    for &id in ids.iter().step_by(7) {
        s.get_mut::<Pos>(id).unwrap().at.z = 0.5;
    }
    let held = row_stamps_of(&s, c, region);
    assert!(held.contains(&Stamp(5)) && held.contains(&Stamp(9)));
    let image = s.take_rows(Some(region));

    s.set_stamp(Stamp(20));
    s.splice(&image);
    assert_eq!(row_stamps_of(&s, c, region), held, "adopted");

    // Again, after the rows it just took.
    s.splice(&image);
    let both = row_stamps_of(&s, c, region);
    assert_eq!(both.len(), 600);
    assert_eq!(&both[..300], held);
    assert_eq!(&both[300..], held, "appended");
}

#[test]
fn enum_indices_keep_their_meaning_through_a_splice_a_byte_snapshot_and_the_events() {
    use alloc::boxed::Box;
    use alloc::sync::Arc;
    let names = |vs: &[&str]| -> super::registry::EnumNames {
        Arc::from([(
            Box::<str>::from("mood"),
            vs.iter()
                .map(|&v| Box::<str>::from(v))
                .collect::<Box<[_]>>(),
        )])
    };
    let layout = Layout::new("test::Feel", &[("mood", FieldKind::Enum)]);
    let then = names(&["calm", "angry", "sleepy"]);
    let now = names(&["sleepy", "excited", "angry"]);
    let mut s = Store::new();
    let c = s.register_layout(layout.clone()).unwrap();
    let e = s.register_event_layout(layout.clone()).unwrap();
    s.set_enum_names(c, then.clone());
    s.set_event_enum_names(e, then.clone());
    // calm, angry, sleepy as they meant then.
    let ids: Vec<EntityId> = (0..3u16)
        .map(|i| s.spawn_records(&[(c, &i.to_le_bytes())]).unwrap())
        .collect();
    s.set_stamp(Stamp(1));
    let dst = s.events[e.0 as usize].get_mut().push(&s.pool, Stamp(1));
    // SAFETY: room for a record of the event: angry.
    unsafe { dst.cast::<u16>().write(1) };
    let bytes = s.encode();
    let image = s.take_rows(None);
    let event = |s: &Store| {
        let mut out = Vec::new();
        s.read_events(e, Stamp(0), &mut Vec::new(), |_, b| {
            out.push(u16::from_le_bytes([b[0], b[1]]))
        });
        out
    };
    let moods = |s: &Store, ids: &[EntityId]| -> Vec<Option<u16>> {
        ids.iter().map(|&id| s.field::<u16>(id, c, 0)).collect()
    };

    // A reload says the variants now: calm is gone, the rest moved.
    s.remap_enums(&[(c, now.clone())], &[(e, now.clone())]);
    assert_eq!(event(&s), [2], "angry");
    // The image, taken before, splices in told by what they mean now.
    s.splice(&image);
    let back: Vec<EntityId> = {
        let t = s.matching(&[c], &[]).next().unwrap();
        s.table(t).entities(0).to_vec()
    };
    assert_eq!(moods(&s, &back), [Some(0), Some(2), Some(0)]);

    // The bytes say what their indices meant: read into a build of the
    // order now, they are told by it.
    let mut later = Store::new();
    let c2 = later.register_layout(layout.clone()).unwrap();
    let e2 = later.register_event_layout(layout).unwrap();
    later.set_enum_names(c2, now.clone());
    later.set_event_enum_names(e2, now);
    let (r, _) = later.restore(&bytes).unwrap();
    assert_eq!(moods(&r, &ids), [Some(0), Some(2), Some(0)]);
    assert_eq!(event(&r), [2]);
    // Read as they were, they keep what they said.
    let adopted = Store::adopt(&Store::new(), &bytes).unwrap();
    assert_eq!(adopted.enum_names(c), Some(&then));
    assert_eq!(moods(&adopted, &ids), [Some(0), Some(1), Some(2)]);
}

/// `bytes` with the name `from` renamed `to`, of the same length.
fn renamed(mut bytes: Vec<u8>, from: &str, to: &str) -> Vec<u8> {
    let at = bytes
        .windows(from.len())
        .position(|w| w == from.as_bytes())
        .expect("the name is in the bytes");
    bytes[at..at + to.len()].copy_from_slice(to.as_bytes());
    bytes
}

#[test]
fn a_snapshot_naming_a_component_or_an_event_twice_is_refused() {
    let layout = |name| Layout::new(name, &[("n", FieldKind::U32)]);
    // The later event of the queue listed first, then an earlier one of the
    // queue listed second: named alike, both would land in one queue.
    let mut s = Store::new();
    let left = s.register_event_layout(layout("test::Left")).unwrap();
    let right = s.register_event_layout(layout("test::Rite")).unwrap();
    s.set_stamp(Stamp(1));
    s.send_record(right, &1u32.to_le_bytes()).unwrap();
    s.set_stamp(Stamp(5));
    s.send_record(left, &5u32.to_le_bytes()).unwrap();
    let bytes = s.encode();
    assert!(s.restore(&bytes).is_ok());
    let twice = renamed(bytes, "test::Rite", "test::Left");
    assert!(Store::adopt(&Store::new(), &twice).is_err());
    assert!(s.restore(&twice).is_err());

    let mut s = Store::new();
    let left = s.register_layout(layout("test::Left")).unwrap();
    let right = s.register_layout(layout("test::Rite")).unwrap();
    s.spawn_records(&[(left, &1u32.to_le_bytes())]).unwrap();
    s.spawn_records(&[(right, &2u32.to_le_bytes())]).unwrap();
    let bytes = s.encode();
    assert!(s.restore(&bytes).is_ok());
    let twice = renamed(bytes, "test::Rite", "test::Left");
    assert!(Store::adopt(&Store::new(), &twice).is_err());
    assert!(s.restore(&twice).is_err());
}

#[test]
fn a_snapshot_holding_an_event_stamped_after_it_is_refused() {
    let mut s = Store::new();
    let e = s
        .register_event_layout(Layout::new("test::Ping", &[("n", FieldKind::U32)]))
        .unwrap();
    s.set_stamp(Stamp(3));
    s.send_record(e, &3u32.to_le_bytes()).unwrap();
    let mut bytes = s.encode();
    assert!(s.restore(&bytes).is_ok());
    // The revision's stamp, the varint after the magic, one before the
    // event's: the next event sent would be stamped before it.
    assert_eq!(bytes[4], 3);
    bytes[4] = 2;
    assert!(Store::adopt(&Store::new(), &bytes).is_err());
    assert!(s.restore(&bytes).is_err());
}
