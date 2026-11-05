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

    // A write stamped later is another revision.
    s.set_stamp(Stamp(1));
    s.get_mut::<Pos>(ids[10]).unwrap().at.x = 10.0;
    assert_ne!(s.hash(), h0);
    assert_eq!(before.hash(), h0);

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
