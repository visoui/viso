//! A store's tables, region by region: each region's tables sit in a node
//! behind an `Arc`, so a revision copies the list of nodes, not the tables,
//! and the first write to a region after a revision copies that region's
//! tables once. Each node caches its region's hash.
//!
//! A write through `&Table` (a query's page, a settle) reaches only a table
//! whose node [`unshare`](Tables::unshare) made the store's own first: the
//! schedule unshares what a phase writes before its systems run.

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::ops::{Index, IndexMut};
use core::sync::atomic::{AtomicU64, Ordering};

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
}

impl Clone for Node {
    fn clone(&self) -> Node {
        Node {
            tables: self.tables.clone(),
            hash: AtomicU64::new(self.hash.load(Ordering::Relaxed)),
        }
    }
}

/// The tables of a store, by [`TableId`](super::TableId), held region by
/// region.
#[derive(Default)]
pub(crate) struct Tables {
    nodes: Vec<Arc<Node>>,
    /// Each table's node and place in it.
    place: Arc<Vec<(u32, u32)>>,
    /// Each region's node.
    regions: Arc<BTreeMap<u32, u32>>,
    /// The regions and their nodes, by region.
    order: Arc<Vec<(u32, u32)>>,
    /// Nodes no revision holds, shared by the store's revisions: a node
    /// made the store's own is copied into one, so a warm ring of
    /// revisions allocates nothing.
    spare: Arc<Mutex<Vec<Arc<Node>>>>,
}

impl Drop for Tables {
    fn drop(&mut self) {
        for node in self.nodes.drain(..) {
            give_back(&self.spare, node);
        }
    }
}

/// Keeps `node` for a copy if no one else holds it, while the spares are
/// fewer than this.
const SPARE: usize = 4096;

fn give_back(spare: &Mutex<Vec<Arc<Node>>>, node: Arc<Node>) {
    if Arc::strong_count(&node) == 1
        && let Ok(mut spare) = spare.lock()
        && spare.len() < SPARE
    {
        spare.push(node);
    }
}

impl Clone for Tables {
    fn clone(&self) -> Tables {
        Tables {
            nodes: self.nodes.clone(),
            place: self.place.clone(),
            regions: self.regions.clone(),
            order: self.order.clone(),
            spare: self.spare.clone(),
        }
    }

    /// Reuses `self`'s node list, so a revision ring allocates nothing; the
    /// nodes it alone held become spares.
    fn clone_from(&mut self, other: &Tables) {
        let common = self.nodes.len().min(other.nodes.len());
        for (mine, theirs) in self.nodes[..common].iter_mut().zip(&other.nodes) {
            if !Arc::ptr_eq(mine, theirs) {
                let old = core::mem::replace(mine, Arc::clone(theirs));
                give_back(&self.spare, old);
            }
        }
        for old in self.nodes.drain(common..) {
            give_back(&self.spare, old);
        }
        self.nodes.extend(other.nodes[common..].iter().cloned());
        if !Arc::ptr_eq(&self.spare, &other.spare) {
            self.spare = other.spare.clone();
        }
        self.place.clone_from(&other.place);
        self.regions.clone_from(&other.regions);
        self.order.clone_from(&other.order);
    }
}

impl Tables {
    pub(crate) fn len(&self) -> usize {
        self.place.len()
    }

    pub(crate) fn get(&self, t: usize) -> Option<&Table> {
        let &(n, s) = self.place.get(t)?;
        Some(&self.nodes[n as usize].tables[s as usize])
    }

    /// The tables in id order.
    pub(crate) fn iter(&self) -> impl ExactSizeIterator<Item = &Table> + Clone {
        self.place
            .iter()
            .map(|&(n, s)| &self.nodes[n as usize].tables[s as usize])
    }

    /// Adds `table` of `region`, returning its id.
    pub(crate) fn push(&mut self, region: u32, table: Table) -> u32 {
        let t = self.place.len() as u32;
        let n = match self.regions.get(&region) {
            Some(&n) => n,
            None => {
                let n = self.nodes.len() as u32;
                self.nodes.push(Arc::new(Node {
                    tables: Vec::new(),
                    hash: AtomicU64::new(UNHASHED),
                }));
                Arc::make_mut(&mut self.regions).insert(region, n);
                let order = Arc::make_mut(&mut self.order);
                let at = order.partition_point(|&(r, _)| r < region);
                order.insert(at, (region, n));
                n
            }
        };
        let node = self.node_mut(n);
        node.tables.push(table);
        let s = node.tables.len() as u32 - 1;
        Arc::make_mut(&mut self.place).push((n, s));
        t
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
            &mut Arc::get_mut(x).expect(unique).tables[sa as usize],
            &mut Arc::get_mut(y).expect(unique).tables[sb as usize],
        ]
    }

    /// Node `n` for a write: the store's own, its hash forgotten.
    fn node_mut(&mut self, n: u32) -> &mut Node {
        self.own(n as usize);
        let node = Arc::get_mut(&mut self.nodes[n as usize]).expect("the store's own");
        *node.hash.get_mut() = UNHASHED;
        node
    }

    /// Makes node `n` the store's own, copying it into a spare when another
    /// revision holds it.
    fn own(&mut self, n: usize) {
        // No `Weak` is ever made: one strong count is the only holder.
        if Arc::strong_count(&self.nodes[n]) == 1 {
            return;
        }
        let spare = self.spare.lock().ok().and_then(|mut s| s.pop());
        let copy = match spare {
            Some(mut copy) => {
                let to = Arc::get_mut(&mut copy).expect("a spare no one holds");
                to.tables.clone_from(&self.nodes[n].tables);
                copy
            }
            None => Arc::new(Node {
                tables: self.nodes[n].tables.clone(),
                hash: AtomicU64::new(UNHASHED),
            }),
        };
        // The one it replaces stays with the revisions holding it.
        self.nodes[n] = copy;
    }

    /// Makes the nodes of `tables` the store's own and forgets their
    /// hashes, so writes through `&Table` may reach those tables.
    pub(crate) fn unshare(&mut self, tables: impl IntoIterator<Item = u32>) {
        for t in tables {
            let n = self.place[t as usize].0 as usize;
            self.own(n);
            self.nodes[n].hash.store(UNHASHED, Ordering::Relaxed);
        }
    }

    /// Every node the store's own, every hash forgotten.
    pub(crate) fn unshare_all(&mut self) {
        for n in 0..self.nodes.len() {
            self.node_mut(n as u32);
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
            let cell = &self.nodes[n as usize].hash;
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
        "region {region}'s cached hash is stale: a write skipped unsharing its node"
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
                other.regions.get(region).is_some_and(|&m| {
                    Arc::ptr_eq(&self.nodes[n as usize], &other.nodes[m as usize])
                })
            })
            .count()
    }
}

impl Index<usize> for Tables {
    type Output = Table;

    fn index(&self, t: usize) -> &Table {
        let (n, s) = self.place[t];
        &self.nodes[n as usize].tables[s as usize]
    }
}

impl IndexMut<usize> for Tables {
    /// Table `t` for a write: its node becomes the store's own.
    fn index_mut(&mut self, t: usize) -> &mut Table {
        let (n, s) = self.place[t];
        &mut self.node_mut(n).tables[s as usize]
    }
}
