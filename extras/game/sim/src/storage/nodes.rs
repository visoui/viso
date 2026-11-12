//! A store's tables, region by region: each region's tables sit in a node
//! behind an `Arc`, so a revision copies the list of nodes, not the tables,
//! and the first write to a region after a revision copies that region's
//! tables once. Each node caches its region's hash.
//!
//! A write through `&Table` (a query's page, a settle) reaches a table only
//! through [`Tables::for_write`], which makes its node the store's own the
//! first time in a phase: a revision held while systems run costs the
//! regions they write, not every region holding a component they may write.
//! [`Tables::close`] ends the phase.

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::mem::ManuallyDrop;
use core::ops::{Index, IndexMut};
use core::sync::atomic::{AtomicBool, AtomicPtr, AtomicU64, Ordering};

use alloc::collections::BTreeMap;
use std::sync::Mutex;

use super::table::Table;

/// No cached hash.
const UNHASHED: u64 = 0;
/// The cached hash of a region holding no rows.
const NO_ROWS: u64 = 1;

/// One region's tables.
struct Node {
    tables: Vec<Table>,
    /// The region's hash, [`UNHASHED`] or [`NO_ROWS`].
    hash: AtomicU64,
    /// A mark taken each time it is made the store's own for a write,
    /// unique across every store: unchanged, so are its tables.
    written: AtomicU64,
}

impl Clone for Node {
    fn clone(&self) -> Node {
        Node {
            tables: self.tables.clone(),
            hash: AtomicU64::new(self.hash.load(Ordering::Relaxed)),
            written: AtomicU64::new(self.written.load(Ordering::Relaxed)),
        }
    }
}

/// A new write mark.
fn next_written() -> u64 {
    /// The marks a thread takes from at once: threads writing side by
    /// side, each a row at a time, share no counter.
    const BLOCK: u64 = 1 << 12;
    static WRITTEN: AtomicU64 = AtomicU64::new(1);
    std::thread_local! {
        static NEXT: core::cell::Cell<(u64, u64)> = const { core::cell::Cell::new((0, 0)) };
    }
    NEXT.with(|next| {
        let (mut at, mut end) = next.get();
        if at == end {
            at = WRITTEN.fetch_add(BLOCK, Ordering::Relaxed);
            end = at + BLOCK;
        }
        next.set((at + 1, end));
        at
    })
}

// A slot hands its node across threads as an `Arc<Node>` would.
const _: () = {
    const fn shared<T: Send + Sync>() {}
    shared::<Node>();
};

/// A region's node, which a phase may swap for the store's own copy
/// through `&Tables`.
struct Slot {
    /// `Arc::into_raw` of the node: the slot holds one strong count.
    node: AtomicPtr<Node>,
    /// Opened for writes through `&Tables` since the last close: the node is
    /// the store's own, its hash forgotten.
    open: AtomicBool,
}

impl Slot {
    fn new(node: Arc<Node>) -> Slot {
        Slot {
            node: AtomicPtr::new(Arc::into_raw(node).cast_mut()),
            open: AtomicBool::new(false),
        }
    }

    /// The node: it lives while the slot or the retired list holds it,
    /// which outlasts every borrow of the tables.
    fn get(&self) -> &Node {
        // SAFETY: the pointer is a live `Arc`'s, held by the slot, or by the
        // retired list until `&mut` access ends the phase.
        unsafe { &*self.node.load(Ordering::Acquire) }
    }

    /// The slot's `Arc`, borrowed.
    fn arc(&self) -> ManuallyDrop<Arc<Node>> {
        // SAFETY: the slot holds a strong count of this pointer, which the
        // `ManuallyDrop` never gives back.
        ManuallyDrop::new(unsafe { Arc::from_raw(self.node.load(Ordering::Acquire)) })
    }

    /// Another strong count of the node.
    fn share(&self) -> Arc<Node> {
        Arc::clone(&self.arc())
    }

    /// A slot sharing `self`'s node. A node shared is closed: the next
    /// write copies it, even within a phase that opened it.
    fn shared(&self) -> Slot {
        self.open.store(false, Ordering::Release);
        Slot::new(self.share())
    }

    /// Whether the slot holds the node's only count. No `Weak` is ever made.
    fn alone(&self) -> bool {
        Arc::strong_count(&self.arc()) == 1
    }

    fn ptr_eq(&self, other: &Slot) -> bool {
        self.node.load(Ordering::Relaxed) == other.node.load(Ordering::Relaxed)
    }

    /// The node for a write, if the slot alone holds it.
    fn get_mut(&mut self) -> Option<&mut Node> {
        let p = *self.node.get_mut();
        // SAFETY: the only strong count, and `&mut self` excludes every
        // borrow through the slot.
        self.alone().then(|| unsafe { &mut *p })
    }

    /// Puts `node` in, returning the one it held.
    fn replace(&mut self, node: Arc<Node>) -> Arc<Node> {
        let old = core::mem::replace(self.node.get_mut(), Arc::into_raw(node).cast_mut());
        // SAFETY: the count the slot held.
        unsafe { Arc::from_raw(old) }
    }

    /// Puts `node` in through `&self`, returning the one it held, which
    /// must outlive every borrow of the old node.
    fn swap(&self, node: Arc<Node>) -> Arc<Node> {
        let old = self
            .node
            .swap(Arc::into_raw(node).cast_mut(), Ordering::AcqRel);
        // SAFETY: the count the slot held.
        unsafe { Arc::from_raw(old) }
    }

    fn into_arc(self) -> Arc<Node> {
        let slot = ManuallyDrop::new(self);
        // SAFETY: the count the slot held, taken once: the slot is not
        // dropped.
        unsafe { Arc::from_raw(slot.node.load(Ordering::Relaxed)) }
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        // SAFETY: the count the slot holds.
        drop(unsafe { Arc::from_raw(*self.node.get_mut()) });
    }
}

/// What a phase opened for writes through `&Tables`.
#[derive(Default)]
struct Opened {
    /// The nodes opened.
    nodes: Vec<u32>,
    /// The nodes they replaced, kept until the phase ends: a borrow taken
    /// before the swap still reads them.
    retired: Vec<Arc<Node>>,
}

/// The tables of a store, by [`TableId`](super::TableId), held region by
/// region.
#[derive(Default)]
pub(crate) struct Tables {
    nodes: Vec<Slot>,
    /// Each table's node and place in it.
    place: Arc<Vec<(u32, u32)>>,
    /// Each region's node.
    regions: Arc<BTreeMap<u32, u32>>,
    /// The regions and their nodes, by region.
    order: Arc<Vec<(u32, u32)>>,
    /// The nodes of no region, emptied as their tables moved away, which a
    /// new region takes before a node is added.
    idle: Arc<Vec<u32>>,
    /// Nodes no revision holds, shared by the store's revisions: a node
    /// made the store's own is copied into one, so a warm ring of
    /// revisions allocates nothing.
    spare: Arc<Mutex<Vec<Arc<Node>>>>,
    opened: Mutex<Opened>,
}

impl Drop for Tables {
    fn drop(&mut self) {
        self.close();
        for slot in self.nodes.drain(..) {
            give_back(&self.spare, slot.into_arc());
        }
    }
}

/// Keeps `node` for a copy if no one else holds it, while the spares are
/// fewer than this.
const SPARE: usize = 4096;

fn give_back(spare: &Mutex<Vec<Arc<Node>>>, mut node: Arc<Node>) {
    let Some(alone) = Arc::get_mut(&mut node) else {
        return;
    };
    for table in &mut alone.tables {
        table.drop_pages();
    }
    if let Ok(mut spare) = spare.lock()
        && spare.len() < SPARE
    {
        spare.push(node);
    }
}

/// A copy of `node` in a spare, or a new one.
fn copy_of(spare: &Mutex<Vec<Arc<Node>>>, node: &Node) -> Arc<Node> {
    match spare.lock().ok().and_then(|mut s| s.pop()) {
        Some(mut copy) => {
            let to = Arc::get_mut(&mut copy).expect("a spare no one holds");
            to.tables.clone_from(&node.tables);
            *to.hash.get_mut() = UNHASHED;
            copy
        }
        None => Arc::new(Node {
            tables: node.tables.clone(),
            hash: AtomicU64::new(UNHASHED),
            written: AtomicU64::new(next_written()),
        }),
    }
}

impl Clone for Tables {
    /// A revision: every node shared. Taken between phases, never while
    /// systems write.
    fn clone(&self) -> Tables {
        Tables {
            nodes: self.nodes.iter().map(Slot::shared).collect(),
            place: self.place.clone(),
            regions: self.regions.clone(),
            order: self.order.clone(),
            idle: self.idle.clone(),
            spare: self.spare.clone(),
            opened: Mutex::default(),
        }
    }

    /// Reuses `self`'s node list, so a revision ring allocates nothing; the
    /// nodes it alone held become spares.
    fn clone_from(&mut self, other: &Tables) {
        self.close();
        let common = self.nodes.len().min(other.nodes.len());
        for (mine, theirs) in self.nodes[..common].iter_mut().zip(&other.nodes) {
            if !mine.ptr_eq(theirs) {
                let old = mine.replace(Slot::shared(theirs).into_arc());
                give_back(&self.spare, old);
            }
        }
        for old in self.nodes.drain(common..) {
            give_back(&self.spare, old.into_arc());
        }
        self.nodes
            .extend(other.nodes[common..].iter().map(Slot::shared));
        if !Arc::ptr_eq(&self.spare, &other.spare) {
            self.spare = other.spare.clone();
        }
        self.place.clone_from(&other.place);
        self.regions.clone_from(&other.regions);
        self.order.clone_from(&other.order);
        self.idle.clone_from(&other.idle);
    }
}

impl Tables {
    pub(crate) fn len(&self) -> usize {
        self.place.len()
    }

    /// The write mark of table `t`'s node: the same while no write reached
    /// its region, a new one for a node open for writes.
    pub(crate) fn written(&self, t: usize) -> u64 {
        let slot = &self.nodes[self.place[t].0 as usize];
        match slot.open.load(Ordering::Acquire) {
            true => next_written(),
            false => slot.get().written.load(Ordering::Relaxed),
        }
    }

    pub(crate) fn get(&self, t: usize) -> Option<&Table> {
        let &(n, s) = self.place.get(t)?;
        Some(&self.nodes[n as usize].get().tables[s as usize])
    }

    /// The tables in id order.
    pub(crate) fn iter(&self) -> impl ExactSizeIterator<Item = &Table> + Clone {
        self.place
            .iter()
            .map(|&(n, s)| &self.nodes[n as usize].get().tables[s as usize])
    }

    /// Adds `table` of `region`, returning its id.
    pub(crate) fn push(&mut self, region: u32, table: Table) -> u32 {
        let t = self.place.len() as u32;
        let n = self.node_of(region);
        let node = self.node_mut(n);
        node.tables.push(table);
        let s = node.tables.len() as u32 - 1;
        Arc::make_mut(&mut self.place).push((n, s));
        t
    }

    /// The node of `region`: an idle one or a new one if it has none.
    fn node_of(&mut self, region: u32) -> u32 {
        if let Some(&n) = self.regions.get(&region) {
            return n;
        }
        let n = match Arc::make_mut(&mut self.idle).pop() {
            Some(n) => n,
            None => {
                self.nodes.push(Slot::new(Arc::new(Node {
                    tables: Vec::new(),
                    hash: AtomicU64::new(UNHASHED),
                    written: AtomicU64::new(next_written()),
                })));
                self.nodes.len() as u32 - 1
            }
        };
        Arc::make_mut(&mut self.regions).insert(region, n);
        let order = Arc::make_mut(&mut self.order);
        let at = order.partition_point(|&(r, _)| r < region);
        order.insert(at, (region, n));
        n
    }

    /// Makes table `t`, in its old region holding no rows, `table` of
    /// `region`: it moves to that region's node, and a node it leaves
    /// without tables goes idle.
    pub(crate) fn move_table(&mut self, t: u32, region: u32, table: Table) {
        let (n, s) = self.place[t as usize];
        let node = self.node_mut(n);
        debug_assert_eq!(node.tables[s as usize].len(), 0, "a table moves empty");
        node.tables.swap_remove(s as usize);
        let last = node.tables.len() as u32;
        let empty = last == 0;
        let place = Arc::make_mut(&mut self.place);
        if s < last {
            // The node's last table took its place.
            let moved = place
                .iter()
                .position(|&p| p == (n, last))
                .expect("a placed table");
            place[moved].1 = s;
        }
        if empty {
            let regions = Arc::make_mut(&mut self.regions);
            regions.retain(|_, &mut m| m != n);
            Arc::make_mut(&mut self.order).retain(|&(_, m)| m != n);
            Arc::make_mut(&mut self.idle).push(n);
        }
        let to = self.node_of(region);
        let node = self.node_mut(to);
        node.tables.push(table);
        let s = node.tables.len() as u32 - 1;
        Arc::make_mut(&mut self.place)[t as usize] = (to, s);
    }

    /// Tables `a` and `b` (distinct) for a write.
    pub(crate) fn pair_mut(&mut self, a: usize, b: usize) -> [&mut Table; 2] {
        let ((na, sa), (nb, sb)) = (self.place[a], self.place[b]);
        if na == nb {
            return self
                .node_mut(na)
                .tables
                .get_disjoint_mut([sa as usize, sb as usize])
                .expect("two tables");
        }
        self.node_mut(na);
        self.node_mut(nb);
        let [x, y] = self
            .nodes
            .get_disjoint_mut([na as usize, nb as usize])
            .expect("two nodes");
        let unique = "made the store's own";
        [
            &mut x.get_mut().expect(unique).tables[sa as usize],
            &mut y.get_mut().expect(unique).tables[sb as usize],
        ]
    }

    /// Node `n` for a write: the store's own, its hash forgotten.
    fn node_mut(&mut self, n: u32) -> &mut Node {
        let slot = &mut self.nodes[n as usize];
        if !slot.alone() {
            // The one it replaces stays with the revisions holding it.
            let copy = copy_of(&self.spare, slot.get());
            drop(slot.replace(copy));
        }
        let node = slot.get_mut().expect("the store's own");
        *node.hash.get_mut() = UNHASHED;
        *node.written.get_mut() = next_written();
        node
    }

    /// Renumbers each region as `to` maps it, its node, tables and rows
    /// with it. `to` keeps the regions' order, as moving every cell by the
    /// same cells does.
    pub(crate) fn renumber(&mut self, to: &dyn Fn(u32) -> u32) {
        let order: Vec<(u32, u32)> = self.order.iter().copied().collect();
        let mut regions = BTreeMap::new();
        let mut renumbered = Vec::with_capacity(order.len());
        for (r, n) in order {
            let into = to(r);
            if into != r {
                let node = self.node_mut(n);
                for table in &mut node.tables {
                    table.meta = Arc::new(table.meta.in_region(into));
                }
            }
            regions.insert(into, n);
            renumbered.push((into, n));
        }
        renumbered.sort_unstable_by_key(|&(r, _)| r);
        self.regions = Arc::new(regions);
        self.order = Arc::new(renumbered);
    }

    /// Table `t`, opened for writes through `&self`: the first time in a
    /// phase its node becomes the store's own (copied if a revision holds
    /// it) and forgets its hash. The systems of a phase write disjoint
    /// columns; any of them may open a node, once.
    pub(crate) fn for_write(&self, t: usize) -> &Table {
        let (n, s) = self.place[t];
        let slot = &self.nodes[n as usize];
        if !slot.open.load(Ordering::Acquire) {
            self.open(n);
        }
        &slot.get().tables[s as usize]
    }

    #[cold]
    fn open(&self, n: u32) {
        let mut opened = self.opened.lock().unwrap_or_else(|p| p.into_inner());
        let slot = &self.nodes[n as usize];
        if slot.open.load(Ordering::Acquire) {
            return;
        }
        // No write reaches a node not open, so it can be read and copied
        // here while other systems read it.
        if !slot.alone() {
            let copy = copy_of(&self.spare, slot.get());
            opened.retired.push(slot.swap(copy));
        }
        slot.get().hash.store(UNHASHED, Ordering::Relaxed);
        slot.get().written.store(next_written(), Ordering::Relaxed);
        opened.nodes.push(n);
        slot.open.store(true, Ordering::Release);
    }

    /// Calls `f` with every table opened for writes this phase.
    pub(crate) fn each_opened(&self, mut f: impl FnMut(&Table)) {
        let opened = self.opened.lock().unwrap_or_else(|p| p.into_inner());
        for &n in &opened.nodes {
            for table in &self.nodes[n as usize].get().tables {
                f(table);
            }
        }
    }

    /// Ends a phase: the nodes it opened close, and the ones they replaced
    /// go back to the revisions holding them.
    pub(crate) fn close(&mut self) {
        let opened = self.opened.get_mut().unwrap_or_else(|p| p.into_inner());
        for n in opened.nodes.drain(..) {
            *self.nodes[n as usize].open.get_mut() = false;
        }
        for old in opened.retired.drain(..) {
            give_back(&self.spare, old);
        }
    }

    /// Lets go of every node, keeping the list's buffer: read no table
    /// until a `clone_from` fills it again.
    pub(crate) fn release(&mut self) {
        self.close();
        for old in self.nodes.drain(..) {
            give_back(&self.spare, old.into_arc());
        }
    }

    /// Hands `each` the hash of every region holding rows, by region: the
    /// one `hash` computes, once after each write to it.
    pub(crate) fn each_region_hash(
        &self,
        mut hash: impl FnMut(u32) -> Option<u64>,
        mut each: impl FnMut(u64),
    ) {
        for &(region, n) in self.order.iter() {
            let cell = &self.nodes[n as usize].get().hash;
            if let Some(h) = cached(cell, || hash(region), region) {
                each(h);
            }
        }
    }
}

/// The hash `cell` caches, `hash` computing it when it is not: `None` for a
/// region holding no rows. In a debug build it is computed every time and
/// checked against the cache.
fn cached(cell: &AtomicU64, hash: impl FnOnce() -> Option<u64>, region: u32) -> Option<u64> {
    let cached = cell.load(Ordering::Relaxed);
    if cached != UNHASHED && !cfg!(debug_assertions) {
        return (cached != NO_ROWS).then_some(cached);
    }
    let fresh = hash().map(|h| h.max(NO_ROWS + 1));
    let value = fresh.unwrap_or(NO_ROWS);
    debug_assert!(
        cached == UNHASHED || cached == value,
        "region {region}'s cached hash is stale: a write skipped opening its node"
    );
    cell.store(value, Ordering::Relaxed);
    fresh
}

#[cfg(test)]
impl Tables {
    /// How many regions `self` and `other` hold the same node of.
    pub(crate) fn shared_regions(&self, other: &Tables) -> usize {
        self.regions
            .iter()
            .filter(|&(region, &n)| {
                other
                    .regions
                    .get(region)
                    .is_some_and(|&m| self.nodes[n as usize].ptr_eq(&other.nodes[m as usize]))
            })
            .count()
    }
}

impl Index<usize> for Tables {
    type Output = Table;

    fn index(&self, t: usize) -> &Table {
        let (n, s) = self.place[t];
        &self.nodes[n as usize].get().tables[s as usize]
    }
}

impl IndexMut<usize> for Tables {
    /// Table `t` for a write: its node becomes the store's own.
    fn index_mut(&mut self, t: usize) -> &mut Table {
        let (n, s) = self.place[t];
        &mut self.node_mut(n).tables[s as usize]
    }
}
