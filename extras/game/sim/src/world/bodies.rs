//! The bodies as the physics step sees them: a mirror of the body
//! components (`Transform`, `Body`, `Collider`, `Velocity`, `Character`,
//! `Tags`, `Facing`, `Steer`), one slot per body, kept in sync with the
//! store page by page. A page whose rows and columns kept their stamps since
//! the last step is not read again, so a world at rest costs its step
//! little more than walking the bodies; after the step only the bodies the
//! step may move (characters and sensors, and any slot an engine moved) are
//! written back, and only where a value changed. The store is the state;
//! this is derived, rebuilt whole after a restore.

use alloc::vec::Vec;

use viso_math::{Vec2, Vec3};

use super::components::{
    Body, Character, Collider, Facing, GlobalTransform, Parent, Tags, Transform, Velocity,
};
use super::{BodyKind, EntityId, FORWARD, Ids, SKIN, STEP_UP};
use crate::kit::steer::{Control, Routes, Steer};
use crate::storage::{
    Activities, Activity, Component, ComponentId, Stamp, Store, TableId, TableView,
};

/// The columns a page's sync compares the stamps of, in this order.
const COLUMNS: usize = 10;
/// The stamp of a column a table lacks.
const ABSENT: Stamp = Stamp(u64::MAX);
/// No body: an entity slot without one.
const NONE: u32 = u32::MAX;

/// A page of the bodies as last synced: its rows' and columns' stamps and
/// where its bodies are in `order`.
#[derive(Debug, Clone, Copy, PartialEq)]
struct PageSync {
    table: TableId,
    page: u32,
    rows: Stamp,
    cols: [Stamp; COLUMNS],
    from: u32,
    len: u32,
}

/// The bodies of a step, column by body slot.
#[derive(Debug, Clone, Default)]
pub(crate) struct Bodies {
    pub(crate) ids: Vec<EntityId>,
    pub(crate) alive: Vec<bool>,
    pub(crate) kind: Vec<BodyKind>,
    pub(crate) tags: Vec<u64>,
    pub(crate) half: Vec<[f32; 3]>,
    pub(crate) pos: Vec<[f32; 3]>,
    pub(crate) vel: Vec<[f32; 3]>,
    /// Each body's collider friction.
    pub(crate) friction: Vec<f32>,
    /// Whether its collider is one-way.
    pub(crate) one_way: Vec<bool>,
    /// The `walk` (x, z) and `jump` (y) the step consumes.
    pub(crate) push: Vec<[f32; 3]>,
    pub(crate) floor: Vec<bool>,
    pub(crate) facing: Vec<[f32; 2]>,
    pub(crate) control: Vec<Control>,
    /// Whether the body holds a `Character`, `Velocity`, `Facing`, `Steer`.
    pub(crate) has: Vec<[bool; 4]>,
    /// Whether the body's `Steer` may differ from its `control`: loaded as
    /// another, or the control is one a step changes.
    restless: Vec<bool>,
    /// Whether the body is a child, which follows its parent: it stands at
    /// its `GlobalTransform`, and no step moves it.
    pub(crate) follower: Vec<bool>,
    /// Each body's page in `pages` and row in it.
    place: Vec<(u32, u32)>,
    /// The sync that last found each body.
    seen: Vec<u32>,
    epoch: u32,
    /// Each entity slot's body slot, [`NONE`] without one.
    index: Vec<u32>,
    free: Vec<u32>,
    /// The bodies in query order.
    pub(crate) order: Vec<u32>,
    /// The bodies a step may move, characters and sensors, in query order.
    pub(crate) movers: Vec<u32>,
    /// The bodies that are not blocks, followers too, in query order: what
    /// a step walks.
    pub(crate) active: Vec<u32>,
    /// The bodies with a tag, in query order: what a chase looks among.
    pub(crate) tagged: Vec<u32>,
    /// Bumped whenever `order` or a body's kind changes: an engine keeps
    /// what it derives from the order and the kinds (each body's rank, the
    /// movers' grid) until then.
    pub(crate) order_epoch: u64,
    /// The bodies an engine moved through `touch_slot`
    /// besides the movers, once each.
    touched: Vec<u32>,
    is_touched: Vec<bool>,
    pages: Vec<PageSync>,
    /// Whether `pages` describes the store: false until the first sync and
    /// after a restore.
    synced: bool,
    /// Whether the last sync found a block added, removed or changed: the
    /// slots in `changed_blocks`, every block when `blocks_reset`.
    pub(crate) statics_changed: bool,
    pub(crate) changed_blocks: Vec<u32>,
    pub(crate) blocks_reset: bool,
    /// The stamp of the activities the movers were chosen by.
    activity_stamp: Option<Stamp>,
    /// The pairs in contact after the last step, ascending.
    pub(crate) contacts: Vec<(EntityId, EntityId)>,
    // Scratch.
    tables: Vec<TableId>,
    next_order: Vec<u32>,
    next_pages: Vec<PageSync>,
    removed: Vec<u32>,
    written: Vec<u32>,
    by_key: Vec<((TableId, u32), u32)>,
    matched: Vec<bool>,
    /// By table, the write mark of its region when last synced: a table
    /// whose mark stays is as it was, its pages not looked at.
    marks: Vec<u64>,
}

/// A block's box: its centre and half extents.
pub(crate) type BlockBox = ([f32; 3], [f32; 3]);

/// The stamps of the body columns of page `p`.
fn stamps(table: &TableView<'_>, ids: Ids, p: usize) -> [Stamp; COLUMNS] {
    let cols = [
        ids.transform,
        ids.body,
        ids.collider,
        ids.velocity,
        ids.character,
        ids.tags,
        ids.facing,
        ids.steer,
        ids.parent,
        ids.global,
    ];
    cols.map(|c| table.stamp(c, p).unwrap_or(ABSENT))
}

impl Bodies {
    pub(crate) fn slots(&self) -> usize {
        self.ids.len()
    }

    pub(crate) fn id(&self, slot: usize) -> EntityId {
        self.ids[slot]
    }

    /// Forgets what it mirrors: the next sync reads the store whole.
    pub(crate) fn invalidate(&mut self) {
        self.synced = false;
    }

    /// Marks `slot` as moved by the engine, to be written back.
    #[cfg(test)]
    pub(crate) fn touch_slot(&mut self, slot: usize) {
        if !self.is_touched[slot] {
            self.is_touched[slot] = true;
            self.touched.push(slot as u32);
        }
    }

    /// A body slot for `id`.
    fn alloc(&mut self, id: EntityId) -> u32 {
        let b = match self.free.pop() {
            Some(b) => b,
            None => {
                self.ids.push(id);
                self.alive.push(false);
                self.kind.push(BodyKind::Character);
                self.tags.push(0);
                self.half.push([0.0; 3]);
                self.pos.push([0.0; 3]);
                self.vel.push([0.0; 3]);
                self.friction.push(0.0);
                self.one_way.push(false);
                self.push.push([0.0; 3]);
                self.floor.push(false);
                self.facing.push(FORWARD);
                self.control.push(Control::None);
                self.has.push([false; 4]);
                self.restless.push(false);
                self.follower.push(false);
                self.place.push((0, 0));
                self.seen.push(0);
                self.is_touched.push(false);
                (self.ids.len() - 1) as u32
            }
        };
        let s = b as usize;
        self.ids[s] = id;
        self.alive[s] = true;
        // A place no block holds, so a new block counts as a change.
        self.pos[s] = [f32::NAN; 3];
        self.control[s] = Control::None;
        self.index[id.index() as usize] = b;
        b
    }

    fn release(&mut self, b: u32) {
        let s = b as usize;
        if self.kind[s] == BodyKind::Block {
            self.statics_changed = true;
            self.changed_blocks.push(b);
        }
        self.alive[s] = false;
        self.control[s] = Control::None;
        let e = self.ids[s].index() as usize;
        if self.index.get(e) == Some(&b) {
            self.index[e] = NONE;
        }
        self.free.push(b);
    }

    /// The body slot of the live `id`, if one was synced.
    fn slot_of(&self, id: EntityId) -> Option<u32> {
        let b = *self.index.get(id.index() as usize)?;
        (b != NONE && self.alive[b as usize] && self.ids[b as usize] == id).then_some(b)
    }

    /// Brings the bodies in line with `store`: the pages whose rows or
    /// body columns changed since the last sync are read again, the rest
    /// kept. Reads the contacts it holds.
    pub(crate) fn load(&mut self, store: &Store, ids: Ids) {
        self.statics_changed = false;
        self.changed_blocks.clear();
        self.blocks_reset = !self.synced;
        if !self.synced {
            for b in 0..self.slots() as u32 {
                if self.alive[b as usize] {
                    self.release(b);
                }
            }
            self.pages.clear();
            self.order.clear();
            self.statics_changed = true;
        }
        self.epoch = self.epoch.wrapping_add(1);
        if self.epoch == 0 {
            self.seen.fill(0);
            self.epoch = 1;
        }
        self.index
            .resize(store.slot_count().max(self.index.len()), NONE);
        self.tables.clear();
        self.tables
            .extend(store.matching(&[ids.transform, ids.body, ids.collider], &[]));
        let routes = store.resource::<Routes>();
        let old = core::mem::take(&mut self.pages);
        let tables = core::mem::take(&mut self.tables);
        self.next_order.clear();
        self.next_pages.clear();
        self.removed.clear();
        let mut structural = !self.synced;
        let mut kinds = false;
        // The pages as last synced, in the order they came, and by key once
        // one comes out of turn: the tables come in query order, not by id,
        // and a table spliced in comes among them.
        self.by_key.clear();
        let mut k = 0;
        self.matched.clear();
        self.matched.resize(old.len(), false);
        // The last page kept, by its place last sync: a page kept before it
        // stands elsewhere in the order among the others.
        let mut last = None;
        if !self.synced {
            self.marks.clear();
        }
        self.marks.resize(store.tables().max(self.marks.len()), 0);
        // While every page so far stands where it stood, the order up to
        // `kept` is the old one, left in place.
        let mut lazy = self.synced;
        let mut kept = 0u32;
        for &t in &tables {
            let table = store.table(t);
            let written = store.table_written(t);
            let pages = table.pages();
            // Nothing wrote its region since the last sync, and its pages
            // come next as they did: they stand as they were.
            let same = self.marks[t.0 as usize] == written
                && old.get(k).is_some_and(|o| (o.table, o.page) == (t, 0))
                && old.get(k + pages.max(1) - 1).is_some_and(|o| o.table == t)
                && old.get(k + pages).is_none_or(|o| o.table != t)
                && last.is_none_or(|l| k > l);
            if same && pages > 0 {
                for (ok, &o) in old.iter().enumerate().skip(k).take(pages) {
                    debug_assert!(
                        o.rows == table.rows_stamp(o.page as usize)
                            && o.cols == stamps(&table, ids, o.page as usize),
                        "a table's region marked unwritten changed"
                    );
                    let pk = self.next_pages.len() as u32;
                    if lazy && ok as u32 == pk && o.from == kept {
                        kept += o.len;
                        self.matched[ok] = true;
                        self.next_pages.push(o);
                        continue;
                    }
                    if lazy {
                        self.next_order
                            .extend_from_slice(&self.order[..kept as usize]);
                        lazy = false;
                    }
                    let from = self.next_order.len() as u32;
                    let range = o.from as usize..(o.from + o.len) as usize;
                    self.next_order.extend_from_slice(&self.order[range]);
                    if ok as u32 != pk {
                        for r in 0..o.len {
                            let b = self.next_order[(from + r) as usize];
                            self.place[b as usize] = (pk, r);
                        }
                    }
                    if o.from != from {
                        structural = true;
                    }
                    self.matched[ok] = true;
                    self.next_pages.push(PageSync { from, ..o });
                }
                k += pages;
                last = Some(k - 1);
                continue;
            }
            self.marks[t.0 as usize] = written;
            if lazy && pages > 0 {
                self.next_order
                    .extend_from_slice(&self.order[..kept as usize]);
                lazy = false;
            }
            for p in 0..pages {
                let key = (t, p as u32);
                let found = if k < old.len() && (old[k].table, old[k].page) == key {
                    Some(k)
                } else {
                    if self.by_key.is_empty() && !old.is_empty() {
                        let keys = old.iter().enumerate();
                        self.by_key
                            .extend(keys.map(|(i, o)| ((o.table, o.page), i as u32)));
                        self.by_key.sort_unstable();
                    }
                    let i = self.by_key.binary_search_by(|e| e.0.cmp(&key)).ok();
                    i.map(|i| self.by_key[i].1 as usize)
                };
                let prev = found.map(|ok| {
                    k = ok + 1;
                    self.matched[ok] = true;
                    (ok, old[ok])
                });
                let reordered = prev.is_some_and(|(ok, _)| last.is_some_and(|l| ok < l));
                if let Some((ok, _)) = prev {
                    last = Some(ok);
                }
                let rows = table.rows_stamp(p);
                let cols = stamps(&table, ids, p);
                let len = table.page_len(p) as u32;
                let from = self.next_order.len() as u32;
                let pk = self.next_pages.len() as u32;
                match prev {
                    Some((ok, o)) if o.rows == rows && o.len == len => {
                        let range = o.from as usize..(o.from + o.len) as usize;
                        self.next_order.extend_from_slice(&self.order[range]);
                        if ok as u32 != pk {
                            for r in 0..len {
                                let b = self.next_order[(from + r) as usize];
                                self.place[b as usize] = (pk, r);
                            }
                        }
                        if o.from != from {
                            structural = true;
                        }
                        if reordered {
                            for r in 0..len {
                                let b = self.next_order[(from + r) as usize];
                                if self.kind[b as usize] == BodyKind::Block {
                                    self.statics_changed = true;
                                    self.changed_blocks.push(b);
                                }
                            }
                        }
                        if o.cols != cols {
                            kinds |= self.load_page(&table, p, from, routes);
                            // The tags column (index 5) moved: retag.
                            kinds |= o.cols[5] != cols[5];
                        }
                    }
                    _ => {
                        if let Some((_, o)) = prev {
                            self.removed.extend_from_slice(
                                &self.order[o.from as usize..(o.from + o.len) as usize],
                            );
                        }
                        structural = true;
                        for (r, &id) in table.entities(p).iter().enumerate() {
                            let b = match self.slot_of(id) {
                                Some(b) => b,
                                None => self.alloc(id),
                            };
                            self.seen[b as usize] = self.epoch;
                            self.place[b as usize] = (pk, r as u32);
                            self.next_order.push(b);
                        }
                        self.load_page(&table, p, from, routes);
                        // Read again, its blocks may stand elsewhere in
                        // the order.
                        for &b in &self.next_order[from as usize..] {
                            if self.kind[b as usize] == BodyKind::Block {
                                self.statics_changed = true;
                                self.changed_blocks.push(b);
                            }
                        }
                    }
                }
                self.next_pages.push(PageSync {
                    table: t,
                    page: p as u32,
                    rows,
                    cols,
                    from,
                    len,
                });
            }
        }
        for (o, _) in old.iter().zip(&self.matched).filter(|(_, m)| !**m) {
            self.removed
                .extend_from_slice(&self.order[o.from as usize..(o.from + o.len) as usize]);
            structural = true;
        }
        let removed = core::mem::take(&mut self.removed);
        for &b in &removed {
            if self.alive[b as usize] && self.seen[b as usize] != self.epoch {
                self.release(b);
            }
        }
        self.removed = removed;
        self.tables = tables;
        if lazy && kept as usize == self.order.len() {
            // Every page where it stood: the order is the old one.
        } else {
            if lazy {
                self.next_order
                    .extend_from_slice(&self.order[..kept as usize]);
            }
            core::mem::swap(&mut self.order, &mut self.next_order);
        }
        self.pages = core::mem::replace(&mut self.next_pages, old);
        // A dormant region's bodies stand: they stop others, and nothing
        // moves them.
        let activity = store.resource::<Activities>();
        let regions = store.resource_stamp::<Activities>();
        let regions_changed = regions != self.activity_stamp;
        self.activity_stamp = regions;
        if structural || kinds || regions_changed {
            self.order_epoch = self.order_epoch.wrapping_add(1);
            self.movers.clear();
            self.active.clear();
            self.tagged.clear();
            for &b in &self.order {
                let s = b as usize;
                let dormant = activity.is_some_and(|a| {
                    let table = self.pages[self.place[s].0 as usize].table;
                    a.of(store.table(table).region()) == Activity::Dormant
                });
                if self.kind[s] != BodyKind::Block && !dormant {
                    self.active.push(b);
                    if !self.follower[s] {
                        self.movers.push(b);
                    }
                }
                if self.tags[s] != 0 {
                    self.tagged.push(b);
                }
            }
        }
        self.synced = true;
        self.contacts.clear();
        if let Some(contacts) = store.resource::<super::Contacts>() {
            self.contacts.extend_from_slice(&contacts.0);
        }
    }

    /// Reads page `p`'s bodies, whose slots are `next_order[from..]`;
    /// whether a body's kind changed.
    fn load_page(
        &mut self,
        table: &TableView<'_>,
        p: usize,
        from: u32,
        routes: Option<&Routes>,
    ) -> bool {
        let n = table.page_len(p);
        let transform = table.column::<Transform>(p).unwrap_or_default();
        let body = table.column::<Body>(p).unwrap_or_default();
        let collider = table.column::<Collider>(p).unwrap_or_default();
        let velocity = table.column::<Velocity>(p);
        let character = table.column::<Character>(p);
        let tags = table.column::<Tags>(p);
        let facing = table.column::<Facing>(p);
        let steer = table.column::<Steer>(p);
        let parent = table.column::<Parent>(p);
        let global = table.column::<GlobalTransform>(p);
        let mut kinds = false;
        for r in 0..n {
            let s = self.next_order[from as usize + r] as usize;
            let kind = BodyKind::from_index(i64::from(body[r].kind)).unwrap_or(BodyKind::Block);
            let follower = parent.is_some();
            let at = match (follower, global) {
                (true, Some(g)) => g[r].at,
                _ => transform[r].at,
            };
            let (pos, half) = (at.to_array(), collider[r].half.to_array());
            let block = kind == BodyKind::Block || self.kind[s] == BodyKind::Block;
            let one_way = collider[r].one_way;
            if block
                && (kind != self.kind[s]
                    || pos != self.pos[s]
                    || half != self.half[s]
                    || one_way != self.one_way[s])
            {
                self.statics_changed = true;
                self.changed_blocks.push(s as u32);
            }
            kinds |= kind != self.kind[s] || follower != self.follower[s];
            self.kind[s] = kind;
            self.follower[s] = follower;
            self.pos[s] = pos;
            self.half[s] = half;
            self.tags[s] = tags.map_or(0, |t| t[r].bits);
            self.vel[s] = velocity.map_or([0.0; 3], |v| v[r].linear.to_array());
            self.friction[s] = collider[r].friction;
            self.one_way[s] = one_way;
            let (push, floor) = character.map_or(([0.0; 3], false), |c| {
                let c = &c[r];
                ([c.walk.x, c.jump, c.walk.z], c.on_floor)
            });
            self.push[s] = push;
            self.floor[s] = floor;
            self.facing[s] = facing.map_or(FORWARD, |f| [f[r].dir.x, f[r].dir.y]);
            self.control[s] = steer
                .and_then(|st| Control::from_steer(&st[r], routes))
                .unwrap_or(Control::None);
            self.restless[s] = steer.is_some_and(|st| st[r] != self.control[s].to_steer());
            self.has[s] = [
                character.is_some(),
                velocity.is_some(),
                facing.is_some(),
                steer.is_some(),
            ];
        }
        kinds
    }

    /// Writes back what the step changed, in place: the moved bodies'
    /// `Transform` and `Velocity`, each character's floor contact and
    /// consumed `walk` and `jump`, the facings and steering, and the
    /// contacts. Only the movers and the bodies the engine touched are
    /// compared; the pages written take their new stamps, so the next sync
    /// does not read them again.
    pub(crate) fn store_back(&mut self, store: &mut Store, ids: Ids) {
        let movers = core::mem::take(&mut self.movers);
        let touched = core::mem::take(&mut self.touched);
        self.written.clear();
        for &b in movers.iter().chain(&touched) {
            let s = b as usize;
            if !self.alive[s] {
                continue;
            }
            let (pk, r) = self.place[s];
            let page = self.pages[pk as usize];
            let (t, p, r) = (page.table, page.page as usize, r as usize);
            let id = self.ids[s];
            let [has_character, has_velocity, has_facing, has_steer] = self.has[s];
            let mut wrote = false;
            let pos = Vec3::from_array(self.pos[s]);
            let placed = !self.follower[s];
            if placed
                && read::<Transform>(store, ids.transform, t, p, r).is_some_and(|c| c.at != pos)
            {
                write(store, ids.transform, (t, p, r), id, |c: &mut Transform| {
                    c.at = pos
                });
                wrote = true;
            }
            if has_velocity {
                let vel = Vec3::from_array(self.vel[s]);
                if read::<Velocity>(store, ids.velocity, t, p, r).is_some_and(|c| c.linear != vel) {
                    write(store, ids.velocity, (t, p, r), id, |c: &mut Velocity| {
                        c.linear = vel
                    });
                    wrote = true;
                }
            }
            if has_character {
                let floor = self.floor[s];
                let stale = read::<Character>(store, ids.character, t, p, r)
                    .is_some_and(|c| c.walk != Vec3::ZERO || c.jump != 0.0 || c.on_floor != floor);
                if stale {
                    write(store, ids.character, (t, p, r), id, |c: &mut Character| {
                        c.walk = Vec3::ZERO;
                        c.jump = 0.0;
                        c.on_floor = floor;
                    });
                    wrote = true;
                }
            }
            if has_facing {
                let dir = Vec2::new(self.facing[s][0], self.facing[s][1]);
                if read::<Facing>(store, ids.facing, t, p, r).is_some_and(|c| c.dir != dir) {
                    write(store, ids.facing, (t, p, r), id, |c: &mut Facing| {
                        c.dir = dir
                    });
                    wrote = true;
                }
            }
            // A step changes only a wanderer's, a patrol's or a vehicle's.
            let changing = !matches!(self.control[s], Control::None | Control::Chase(_));
            if has_steer && (changing || self.restless[s]) {
                self.restless[s] = false;
                let steer = self.control[s].to_steer();
                if read::<Steer>(store, ids.steer, t, p, r).is_some_and(|c| c != steer) {
                    write(store, ids.steer, (t, p, r), id, |c: &mut Steer| *c = steer);
                    wrote = true;
                }
            }
            if wrote && self.written.last() != Some(&pk) {
                self.written.push(pk);
            }
        }
        for &b in &touched {
            self.is_touched[b as usize] = false;
        }
        self.movers = movers;
        self.touched = touched;
        self.touched.clear();
        for i in 0..self.written.len() {
            let page = &mut self.pages[self.written[i] as usize];
            page.cols = stamps(&store.table(page.table), ids, page.page as usize);
        }
        if store
            .resource::<super::Contacts>()
            .is_none_or(|c| c.0 != self.contacts)
        {
            store.insert_resource(super::Contacts(self.contacts.clone()));
        }
    }

    /// Whether the slots overlap by more than nothing on `axis` and more than
    /// [`SKIN`] on the others.
    #[inline]
    pub(crate) fn overlap(&self, a: usize, b: usize, axis: usize) -> bool {
        self.overlap_at(a, &self.pos[b], &self.half[b], axis)
    }

    /// [`overlap`](Self::overlap) with the block box `(at, half)`.
    #[inline]
    pub(crate) fn overlap_box(&self, a: usize, (at, half): BlockBox, axis: usize) -> bool {
        self.overlap_at(a, &at, &half, axis)
    }

    /// [`overlap`](Self::overlap) with the block box of centre `at` and
    /// half extents `half`, read only as far as the test needs.
    #[inline]
    pub(crate) fn overlap_at(&self, a: usize, at: &[f32; 3], half: &[f32; 3], axis: usize) -> bool {
        (0..3).all(|i| {
            let reach = self.half[a][i] + half[i];
            let reach = if i == axis { reach } else { reach - SKIN };
            (self.pos[a][i] - at[i]).abs() < reach
        })
    }

    /// Stops `slot`, moving at `speed` along `axis`, at the face of the
    /// block box `(at, half)`; a block below sets `on_floor`.
    pub(crate) fn resolve_box(
        &mut self,
        slot: usize,
        (at, half): BlockBox,
        axis: usize,
        speed: f32,
    ) {
        let reach = self.half[slot][axis] + half[axis];
        if speed > 0.0 {
            self.pos[slot][axis] = at[axis] - reach;
        } else {
            self.pos[slot][axis] = at[axis] + reach;
            if axis == 1 {
                self.floor[slot] = true;
            }
        }
        self.vel[slot][axis] = 0.0;
    }

    /// Lifts `slot`, standing on the floor and moving along the horizontal
    /// `axis` into the block box `(at, half)`, onto its top when the ledge
    /// is no higher than [`STEP_UP`] (or half the character's height) and
    /// `blocked`, asked with it lifted, finds no block overlapping it there;
    /// whether it did.
    pub(crate) fn step_up_box(
        &mut self,
        slot: usize,
        (at, other): BlockBox,
        axis: usize,
        blocked: impl FnOnce(&Self) -> bool,
    ) -> bool {
        // Over the ledge by no more than the skin, it would not stand on it.
        let reach = self.half[slot][axis] + other[axis];
        let depth = reach - (self.pos[slot][axis] - at[axis]).abs();
        if !self.floor[slot] || depth <= SKIN {
            return false;
        }
        let half = self.half[slot][1];
        let feet = self.pos[slot][1] - half;
        let rise = at[1] + other[1] - feet;
        if !(rise > 0.0 && rise <= STEP_UP.min(half)) {
            return false;
        }
        let from = self.pos[slot][1];
        self.pos[slot][1] = at[1] + (half + other[1]);
        if blocked(self) {
            self.pos[slot][1] = from;
            return false;
        }
        self.vel[slot][1] = 0.0;
        true
    }

    /// Whether the slots overlap at all.
    pub(crate) fn touch(&self, a: usize, b: usize) -> bool {
        (0..3).all(|i| (self.pos[a][i] - self.pos[b][i]).abs() < self.half[a][i] + self.half[b][i])
    }
}

/// Row `r` of page `p` of table `t`'s `T`.
fn read<T: Component + Copy>(
    store: &Store,
    c: ComponentId,
    t: TableId,
    p: usize,
    r: usize,
) -> Option<T> {
    store.table(t).column_of::<T>(c, p).map(|c| c[r])
}

/// Writes row `r` of page `p` of table `t`'s `T`, of id `c`, in place, or,
/// for a tracked `T`, through the entity `id` so the row's stamp records it.
fn write<T: Component>(
    store: &mut Store,
    c: ComponentId,
    (t, p, r): (TableId, usize, usize),
    id: EntityId,
    f: impl FnOnce(&mut T),
) {
    match store.column_mut_of::<T>(c, t, p) {
        Some(column) => f(&mut column[r]),
        None => {
            if let Some(mut v) = store.get_mut_of::<T>(c, id) {
                f(&mut v);
            }
        }
    }
}
