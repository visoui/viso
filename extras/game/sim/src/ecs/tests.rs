use alloc::collections::BTreeMap;
use alloc::vec;
use alloc::vec::Vec;

use viso_ende::{Decoder, Encoder};

use super::*;
use crate::EntityId;

#[derive(Debug, Clone, Copy, PartialEq)]
struct Pos {
    x: f32,
    y: f32,
}

impl Component for Pos {
    const NAME: &'static str = "Pos";
    const FIELDS: &'static [(&'static str, FieldKind)] =
        &[("x", FieldKind::F32), ("y", FieldKind::F32)];

    fn write(&self, out: &mut Vec<Token>) {
        out.extend([Token::F32(self.x), Token::F32(self.y)]);
    }

    fn read(tokens: &[Token]) -> Option<Pos> {
        match *tokens {
            [Token::F32(x), Token::F32(y)] => Some(Pos { x, y }),
            _ => None,
        }
    }
}

struct Fixture {
    store: ComponentStore,
    commands: Commands,
    pos: ComponentId,
    hp: ComponentId,
    tag: ComponentId,
    tick: u32,
    /// The spawns of each writer the last commit applied.
    writers: Vec<u32>,
}

fn fixture() -> Fixture {
    let mut store = ComponentStore::new();
    let pos = store.register_type::<Pos>().unwrap();
    let hp = store.register("Hp", &[("hp", FieldKind::I64)]).unwrap();
    let tag = store.register("Tag", &[]).unwrap();
    Fixture {
        store,
        commands: Commands::new(),
        pos,
        hp,
        tag,
        tick: 0,
        writers: Vec::new(),
    }
}

fn pos(x: f32, y: f32) -> [Token; 2] {
    [Token::F32(x), Token::F32(y)]
}

impl Fixture {
    fn write(&mut self, writer: usize, f: impl FnOnce(&mut Writer<'_>, &Fixture)) {
        // The fixture's ids are copied out so the writer can borrow the store.
        let ids = Fixture {
            store: ComponentStore::new(),
            commands: Commands::new(),
            pos: self.pos,
            hp: self.hp,
            tag: self.tag,
            tick: 0,
            writers: Vec::new(),
        };
        let mut w = self.commands.writer(&self.store, writer);
        f(&mut w, &ids);
    }

    fn set_tick(&mut self, tick: u32) {
        self.tick = tick;
    }

    /// What the pending `id` the last commit resolved became.
    fn real(&self, id: EntityId) -> EntityId {
        assert!(is_pending(id));
        let writer = (u32::MAX - id.generation()) as usize;
        let base: u32 = self.writers[..writer].iter().sum();
        self.store.spawned()[(base + id.index()) as usize]
    }

    fn commit(&mut self) {
        self.writers = self.commands.buffers.iter().map(|b| b.spawned).collect();
        self.store
            .commit(&mut self.commands, Moment::new(u64::from(self.tick), 0));
        assert!(self.store.is_consistent());
        assert!(self.commands.is_empty());
    }
}

#[test]
fn spawn_reads_back_from_the_commit() {
    let mut f = fixture();
    let mut ids = Vec::new();
    f.write(0, |w, f| {
        ids.push(
            w.spawn(&[(f.pos, &pos(1.0, 2.0)), (f.hp, &[Token::I64(10)])])
                .unwrap(),
        );
        ids.push(w.spawn(&[(f.pos, &pos(3.0, 4.0))]).unwrap());
        assert!(is_pending(ids[0]) && !w.store().is_alive(ids[0]));
    });
    f.commit();
    let ids: Vec<EntityId> = ids.iter().map(|&id| f.real(id)).collect();
    assert_eq!(ids, vec![EntityId::new(0, 0), EntityId::new(1, 0)]);
    let x = f.store.field::<f32>(f.pos, "x").unwrap();
    let hp = f.store.field::<i64>(f.hp, "hp").unwrap();
    assert_eq!(f.store.get(ids[0], x), Some(1.0));
    assert_eq!(f.store.get(ids[0], hp), Some(10));
    assert_eq!(f.store.get(ids[1], hp), None);
    assert_eq!(
        f.store.get_type::<Pos>(ids[1], f.pos),
        Some(Pos { x: 3.0, y: 4.0 })
    );
    assert_eq!(f.store.len(), 2);
    assert!(
        f.store.field::<i64>(f.pos, "x").is_none(),
        "the field holds an f32"
    );
}

#[test]
fn a_despawned_id_goes_stale_and_its_slot_is_reused() {
    let mut f = fixture();
    let mut a = EntityId::default();
    f.write(0, |w, f| a = w.spawn(&[(f.hp, &[Token::I64(1)])]).unwrap());
    f.commit();
    a = f.real(a);
    f.write(0, |w, _| w.despawn(a));
    f.commit();
    assert!(!f.store.is_alive(a));
    let mut b = EntityId::default();
    f.write(0, |w, f| {
        b = w.spawn(&[(f.hp, &[Token::I64(2)])]).unwrap();
        // A command naming the stale id is skipped at the commit.
        let hp = w.store().field::<i64>(f.hp, "hp").unwrap();
        w.set(a, hp, 99);
    });
    f.commit();
    b = f.real(b);
    assert_eq!(b, EntityId::new(a.index(), a.generation() + 1));
    let hp = f.store.field::<i64>(f.hp, "hp").unwrap();
    assert_eq!(f.store.get(b, hp), Some(2));
    assert_eq!(f.store.skipped(), 1);
}

#[test]
fn pending_ids_resolve_writer_by_writer_and_name_each_other() {
    let mut f = fixture();
    let mut first = Vec::new();
    f.write(0, |w, f| {
        for i in 0..3 {
            first.push(w.spawn(&[(f.hp, &[Token::I64(i)])]).unwrap());
        }
    });
    f.commit();
    let first: Vec<EntityId> = first.iter().map(|&id| f.real(id)).collect();
    f.write(0, |w, _| {
        w.despawn(first[0]);
        w.despawn(first[2]);
    });
    f.commit();
    let link = f
        .store
        .register("Link", &[("to", FieldKind::Entity)])
        .unwrap();
    let to = f.store.field::<EntityId>(link, "to").unwrap();
    let mut got = Vec::new();
    // Writer 1 runs first, but writer 0's spawns take their slots first.
    f.write(1, |w, f| got.push(w.spawn(&[(f.tag, &[])]).unwrap()));
    f.write(0, |w, f| {
        let a = w.spawn(&[(f.tag, &[])]).unwrap();
        let b = w.spawn(&[(link, &[Token::Entity(a)])]).unwrap();
        w.set(b, to, b);
        w.insert(a, link, &[Token::Entity(b)]).unwrap();
        got.extend([a, b]);
    });
    f.commit();
    let got: Vec<EntityId> = got.iter().map(|&id| f.real(id)).collect();
    // The last freed slot is reused first, then a new index.
    assert_eq!(
        got,
        vec![
            EntityId::new(3, 0),
            EntityId::new(2, 1),
            EntityId::new(0, 1)
        ]
    );
    assert_eq!(f.store.spawned(), &[got[1], got[2], got[0]]);
    assert_eq!(f.store.get(got[2], to), Some(got[2]));
    assert_eq!(f.store.get(got[1], to), Some(got[2]));
}

#[test]
fn a_discarded_spawn_takes_no_slot() {
    let mut f = fixture();
    let mut kept = EntityId::default();
    f.write(0, |w, f| {
        let mark = w.mark();
        w.spawn(&[(f.tag, &[])]).unwrap();
        w.discard(mark);
        kept = w.spawn(&[(f.tag, &[])]).unwrap();
    });
    f.commit();
    assert_eq!(f.real(kept), EntityId::new(0, 0));
    assert_eq!(f.store.len(), 1);
}

#[test]
fn insert_and_remove_migrate_keeping_values_and_ticks() {
    let mut f = fixture();
    let mut id = EntityId::default();
    f.set_tick(1);
    f.write(0, |w, f| id = w.spawn(&[(f.pos, &pos(5.0, 6.0))]).unwrap());
    f.commit();
    id = f.real(id);
    f.set_tick(2);
    f.write(0, |w, f| w.insert(id, f.hp, &[Token::I64(7)]).unwrap());
    f.commit();
    assert_eq!(
        f.store.get_type::<Pos>(id, f.pos),
        Some(Pos { x: 5.0, y: 6.0 })
    );
    assert_eq!(f.store.changed_at(id, f.pos), Some(1));
    assert_eq!(f.store.changed_at(id, f.hp), Some(2));
    f.set_tick(3);
    f.write(0, |w, f| {
        w.insert_type(id, f.pos, &Pos { x: 5.0, y: 6.0 }).unwrap();
        w.remove(id, f.hp);
    });
    f.commit();
    assert!(!f.store.has(id, f.hp));
    assert_eq!(
        f.store.changed_at(id, f.pos),
        Some(1),
        "an equal value is no change"
    );
    assert_eq!(
        f.store.get_type::<Pos>(id, f.pos),
        Some(Pos { x: 5.0, y: 6.0 })
    );
}

#[test]
fn a_mismatched_value_is_refused_when_issued() {
    let mut f = fixture();
    f.write(0, |w, f| {
        assert_eq!(
            w.spawn(&[(f.hp, &[Token::F32(1.0)])]),
            Err(CommandError::Mismatch(f.hp))
        );
        let ghost = ComponentId(9);
        assert_eq!(
            w.spawn(&[(ghost, &[])]),
            Err(CommandError::UnknownComponent(ghost))
        );
        assert_eq!(
            w.insert_type(EntityId::default(), f.hp, &Pos { x: 0.0, y: 0.0 }),
            Err(CommandError::Mismatch(f.hp))
        );
    });
    assert!(f.commands.is_empty());
}

#[test]
fn adds_from_every_writer_count_in_writer_order() {
    let mut f = fixture();
    let mut id = EntityId::default();
    f.write(0, |w, f| {
        id = w.spawn(&[(f.hp, &[Token::I64(10)])]).unwrap()
    });
    f.commit();
    let id = f.real(id);
    let hp = f.store.field::<i64>(f.hp, "hp").unwrap();
    f.write(2, |w, _| w.add(id, hp, 5));
    f.write(1, |w, _| w.set(id, hp, 100));
    f.write(0, |w, _| w.add(id, hp, 1));
    f.commit();
    // 10 + 1, then set to 100, then + 5.
    assert_eq!(f.store.get(id, hp), Some(105));
}

#[test]
fn queries_filter_by_with_and_without_and_see_new_tables() {
    let mut f = fixture();
    let mut query = Query::new(&[f.pos], &[f.tag]);
    f.write(0, |w, f| {
        w.spawn(&[(f.pos, &pos(1.0, 0.0))]).unwrap();
        w.spawn(&[(f.pos, &pos(2.0, 0.0)), (f.tag, &[])]).unwrap();
    });
    f.commit();
    assert_eq!(query.count(&f.store), 1);
    f.write(0, |w, f| {
        w.spawn(&[(f.pos, &pos(3.0, 0.0)), (f.hp, &[Token::I64(0)])])
            .unwrap();
    });
    f.commit();
    let x = f.store.field::<f32>(f.pos, "x").unwrap();
    let mut seen = Vec::new();
    for chunk in query.chunks(&f.store) {
        seen.extend_from_slice(chunk.get(x).unwrap());
        assert_eq!(chunk.entities().len(), chunk.len());
    }
    assert_eq!(seen, vec![1.0, 3.0]);
}

#[test]
fn changed_since_sees_spawns_and_changed_values_only() {
    let mut f = fixture();
    let mut ids = Vec::new();
    f.set_tick(1);
    f.write(0, |w, f| {
        for i in 0..4 {
            ids.push(w.spawn(&[(f.hp, &[Token::I64(i)])]).unwrap());
        }
    });
    f.commit();
    let ids: Vec<EntityId> = ids.iter().map(|&id| f.real(id)).collect();
    let hp = f.store.field::<i64>(f.hp, "hp").unwrap();
    f.set_tick(2);
    f.write(0, |w, _| {
        w.set(ids[1], hp, 1); // unchanged
        w.set(ids[2], hp, 20);
    });
    f.commit();
    let mut query = Query::new(&[f.hp], &[]);
    let rows: Vec<Vec<EntityId>> = query
        .chunks(&f.store)
        .map(|c| c.changed_since(f.hp, 2).map(|r| c.entities()[r]).collect())
        .collect();
    assert_eq!(rows, vec![vec![ids[2]]]);
    let all: usize = query
        .chunks(&f.store)
        .map(|c| c.changed_since(f.hp, 1).count())
        .sum();
    assert_eq!(all, 4);
}

#[test]
fn a_query_matched_on_one_store_starts_over_on_a_clone() {
    let mut f = fixture();
    f.write(0, |w, f| {
        w.spawn(&[(f.pos, &pos(0.0, 0.0))]).unwrap();
    });
    f.commit();
    let mut query = Query::new(&[f.pos], &[]);
    assert_eq!(query.count(&f.store), 1);
    let mut other = ComponentStore::new();
    other.register("Q", &[]).unwrap();
    // Another store's tables are matched afresh.
    assert_eq!(query.count(&other), 0);
    assert_eq!(query.count(&f.store.clone()), 1);
}

#[test]
fn registering_twice_finds_the_type_and_other_fields_conflict() {
    let mut f = fixture();
    assert_eq!(f.store.register_type::<Pos>(), Ok(f.pos));
    assert!(f.store.register("Hp", &[("hp", FieldKind::F64)]).is_err());
    assert_eq!(f.store.component("Tag"), Some(f.tag));
}

/// A small deterministic generator.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

/// An entity's hp, pos.y and whether it is tagged.
type Model = (Option<i64>, Option<f32>, bool);

#[test]
fn random_commands_agree_with_a_model_and_round_trip() {
    let mut f = fixture();
    let hp = f.store.field::<i64>(f.hp, "hp").unwrap();
    let y = f.store.field::<f32>(f.pos, "y").unwrap();
    let mut model: BTreeMap<(u32, u32), Model> = BTreeMap::new();
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    for tick in 1..200u32 {
        f.set_tick(tick);
        let live: Vec<EntityId> = model.keys().map(|&(i, g)| EntityId::new(i, g)).collect();
        let mut spawned = Vec::new();
        f.write(0, |w, f| {
            for _ in 0..rng.below(8) {
                let pick = |rng: &mut Rng| live[rng.below(live.len() as u64) as usize];
                match rng.below(6) {
                    0 | 1 => {
                        let h = rng.below(100) as i64;
                        let id = w
                            .spawn(&[(f.hp, &[Token::I64(h)]), (f.pos, &pos(0.0, h as f32))])
                            .unwrap();
                        spawned.push((id, h));
                    }
                    2 if !live.is_empty() => w.despawn(pick(&mut rng)),
                    3 if !live.is_empty() => w.insert(pick(&mut rng), f.tag, &[]).unwrap(),
                    4 if !live.is_empty() => w.remove(pick(&mut rng), f.pos),
                    5 if !live.is_empty() => {
                        let id = pick(&mut rng);
                        w.add(id, hp, 1);
                        w.add(id, y, 0.5);
                    }
                    _ => {}
                }
            }
        });
        // Replay the same commands on the model, in issue order.
        let ops = f.commands.buffers[0].ops.clone();
        f.commit();
        for op in ops {
            use super::command::Op;
            let key = |id: EntityId| (id.index(), id.generation());
            match op {
                Op::Spawn { id, .. } => {
                    let h = spawned.iter().find(|s| s.0 == id).unwrap().1;
                    model.insert(key(f.real(id)), (Some(h), Some(h as f32), false));
                }
                Op::Despawn(id) => {
                    model.remove(&key(id));
                }
                Op::Insert { id, .. } => {
                    if let Some(e) = model.get_mut(&key(id)) {
                        e.2 = true;
                    }
                }
                Op::Remove { id, .. } => {
                    if let Some(e) = model.get_mut(&key(id)) {
                        e.1 = None;
                    }
                }
                Op::Add { id, component, .. } => {
                    if let Some(e) = model.get_mut(&key(id)) {
                        if component == f.hp {
                            e.0 = e.0.map(|h| h + 1);
                        } else {
                            e.1 = e.1.map(|v| v + 0.5);
                        }
                    }
                }
                Op::Set { .. } | Op::Emit { .. } => unreachable!(),
            }
        }
        assert_eq!(f.store.len(), model.len());
        for (&(i, g), &(h, p, t)) in &model {
            let id = EntityId::new(i, g);
            assert_eq!(f.store.get(id, hp), h);
            assert_eq!(f.store.get(id, y), p);
            assert_eq!(f.store.has(id, f.tag), t);
        }
    }
    let mut enc = Encoder::new();
    f.store.encode(&mut enc);
    let bytes = enc.into_bytes();
    let back = ComponentStore::decode(&mut Decoder::new(&bytes)).unwrap();
    assert_eq!(back, f.store);
    let mut again = Encoder::new();
    back.encode(&mut again);
    assert_eq!(again.into_bytes(), bytes);
    // A clipped encoding is refused.
    assert!(ComponentStore::decode(&mut Decoder::new(&bytes[..bytes.len() / 2])).is_err());
}

#[test]
fn a_warm_tick_keeps_every_buffer() {
    let mut f = fixture();
    let mut ids = Vec::new();
    f.write(0, |w, f| {
        for i in 0..64 {
            ids.push(w.spawn(&[(f.hp, &[Token::I64(i)])]).unwrap());
        }
    });
    f.commit();
    let ids: Vec<EntityId> = ids.iter().map(|&id| f.real(id)).collect();
    let hp = f.store.field::<i64>(f.hp, "hp").unwrap();
    let tick = |f: &mut Fixture| {
        f.write(0, |w, _| {
            for &id in &ids {
                w.add(id, hp, 1);
            }
        });
        f.commit();
    };
    tick(&mut f);
    let capacity = f.commands.buffers[0].ops.capacity();
    let tables = f.store.tables.len();
    for _ in 0..10 {
        tick(&mut f);
    }
    assert_eq!(f.commands.buffers[0].ops.capacity(), capacity);
    assert_eq!(f.store.tables.len(), tables);
    assert_eq!(f.store.get(ids[3], hp), Some(3 + 11));
}

#[test]
fn events_land_in_writer_then_issue_order_and_are_read_by_window() {
    let mut f = fixture();
    let hit = f
        .store
        .register_event("Hit", &[("damage", FieldKind::I64)])
        .unwrap();
    assert_eq!(
        f.store.register_event("Hit", &[("damage", FieldKind::I64)]),
        Ok(hit)
    );
    assert!(f.store.register_event("Hit", &[]).is_err());
    {
        let mut w = f.commands.writer(&f.store, 1);
        w.emit(hit, &[Token::I64(3)]).unwrap();
        assert_eq!(
            w.emit(hit, &[Token::F32(1.0)]),
            Err(CommandError::EventMismatch(hit))
        );
    }
    {
        let mut w = f.commands.writer(&f.store, 0);
        w.emit(hit, &[Token::I64(1)]).unwrap();
        w.emit(hit, &[Token::I64(2)]).unwrap();
    }
    f.store.commit(&mut f.commands, Moment::new(5, 1));
    f.write(0, |w, _| w.emit(hit, &[Token::I64(4)]).unwrap());
    f.store.commit(&mut f.commands, Moment::new(5, 4));
    let read = |store: &ComponentStore, from: Moment, to: Moment| -> Vec<i64> {
        store
            .events(hit, from, to)
            .map(|t| match t {
                [Token::I64(d)] => *d,
                _ => unreachable!(),
            })
            .collect()
    };
    assert_eq!(
        read(&f.store, Moment::new(4, 1), Moment::new(5, 1)),
        Vec::<i64>::new()
    );
    assert_eq!(
        read(&f.store, Moment::new(4, 2), Moment::new(5, 2)),
        vec![1, 2, 3]
    );
    assert_eq!(
        read(&f.store, Moment::new(5, 1), Moment::new(6, 1)),
        vec![1, 2, 3, 4]
    );
    assert_eq!(
        read(&f.store, Moment::new(5, 4), Moment::new(6, 4)),
        vec![4]
    );
    assert!(f.store.is_consistent());
    let mut enc = Encoder::new();
    f.store.encode(&mut enc);
    let bytes = enc.into_bytes();
    let back = ComponentStore::decode(&mut Decoder::new(&bytes)).unwrap();
    assert_eq!(back, f.store);
    assert!(f.store.has_events_before(Moment::new(5, 2)));
    f.store.prune_events(Moment::new(5, 2));
    assert_eq!(
        read(&f.store, Moment::default(), Moment::new(9, 0)),
        vec![4]
    );
}

#[test]
fn moments_order_by_tick_then_point() {
    assert!(Moment::new(1, 4) < Moment::new(2, 0));
    assert_eq!(Moment::new(3, 2).tick_before(), Moment::new(2, 2));
    assert_eq!(Moment::new(0, 2).tick_before(), Moment::default());
}
