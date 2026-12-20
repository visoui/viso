//! The item template of a `VirtualList`: the keyed `for` it virtualizes.
//!
//! The region evaluates its items and their keys as a `for` does, but mounts
//! none of them itself. It makes its parent, the list's scroll viewport, a
//! virtual list of that many rows keyed by each key's hash, and the list
//! mounts the rows of the window it shows: it builds each from the template on
//! a host of its own, through the view's regions, and recycles the host when
//! the row leaves the window. The region keeps what each mounted row is — its
//! host, key, item and fragment — so a change of the items re-delivers the
//! rows that stay, and a row the list builds on a recycled host drops what the
//! host showed before: its nodes went with the host's body, its instance
//! states go here.
//!
//! The items are shared with the value they were read from, and a change of
//! them is found by comparing the new items with the old from each end: only
//! the items between are keyed again, the list is told that splice so the
//! rows keep the extents they were measured at, and the mounted rows move
//! with it. A change to what the key, `sticky` or `list.full_line` read
//! besides the item asks every item again.

use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::rc::Rc;

use viso_behavior::{FaultKind, Value};
use viso_schema::LengthTerms;
use viso_ui::virtual_list::{
    ItemBuilder, ItemKey as RowKey, KeyOf, ListShape, StickyOf, attach_list, set_full_of,
    set_item_count, set_sticky_of, splice_estimated,
};
use viso_ui::{Columns, ListGrid};
use viso_ui::{NodeId, StructureCx};

use super::{Frag, Key, Mounted, Patch};
use crate::scope::Scope;

/// The entries and shape of a `VirtualList`'s item template.
#[derive(Clone, Copy)]
pub(super) struct ListEntries {
    pub(super) items: u32,
    pub(super) key: u32,
    pub(super) estimate: LengthTerms,
    pub(super) estimated: Option<u32>,
    pub(super) overscan: u32,
    pub(super) sticky: Option<u32>,
    pub(super) pages: bool,
    pub(super) lanes: Option<viso_schema::view::ListLanes>,
    pub(super) full: Option<u32>,
}

/// A mounted `VirtualList` item template.
pub(super) struct Rows {
    /// The viewport its list is attached to, once it is.
    viewport: Option<NodeId>,
    /// Shared with the list's row builder.
    set: Rc<RefCell<RowSet>>,
    /// Each item's key hash, by index, shared with the list's key map.
    hashes: Rc<RefCell<Vec<u64>>>,
    /// Whether each item's row heads a section, by index, shared with the
    /// list.
    heads: Rc<RefCell<Vec<bool>>>,
    /// Whether each item spans a grid's line, by index, shared with the
    /// list.
    full: Rc<RefCell<Vec<bool>>>,
}

/// What the list builds rows from and the rows it has mounted.
pub(super) struct RowSet {
    region: u32,
    /// The bindings the region runs with.
    scope: Scope,
    /// The items, shared with the value they were read from.
    values: Rc<Vec<Value>>,
    /// The entry naming an item's key, to key a row as it is built.
    key: u32,
    /// Every item's key hash, sorted: what a new key is checked against.
    sorted: Vec<u64>,
    pub(super) rows: Vec<Row>,
}

/// One mounted row.
pub(super) struct Row {
    host: NodeId,
    /// The item it shows, by index; `usize::MAX` once the item is gone.
    at: usize,
    hash: u64,
    pub(super) key: Key,
    value: Value,
    pub(super) frag: Frag,
}

/// The items a change of them replaced: `removed` from `at`, in place of
/// which `inserted` came.
#[derive(Clone, Copy)]
struct Splice {
    at: usize,
    removed: usize,
    inserted: usize,
}

/// Past this many items keyed again, the sorted hashes are sorted anew
/// rather than edited.
const RESORT: usize = 512;

/// Up to this many items keyed again, the sorted hashes are edited a hash at
/// a time; past it, merged with the change in one pass.
const FEW: usize = 8;

/// `sorted` without `gone` and with `fresh`, each sorted, in one pass.
fn merged(sorted: &[u64], gone: &[u64], fresh: &[u64]) -> Vec<u64> {
    let mut out = Vec::with_capacity(sorted.len() + fresh.len() - gone.len().min(sorted.len()));
    let (mut g, mut f) = (0, 0);
    for &h in sorted {
        while g < gone.len() && gone[g] < h {
            g += 1;
        }
        if g < gone.len() && gone[g] == h {
            g += 1;
            continue;
        }
        while f < fresh.len() && fresh[f] < h {
            out.push(fresh[f]);
            f += 1;
        }
        out.push(h);
    }
    out.extend_from_slice(&fresh[f..]);
    out
}

impl Rows {
    pub(super) fn new(region: u32) -> Rows {
        Rows {
            viewport: None,
            set: Rc::new(RefCell::new(RowSet {
                region,
                scope: Scope::default(),
                values: Rc::new(Vec::new()),
                key: 0,
                sorted: Vec::new(),
                rows: Vec::new(),
            })),
            hashes: Rc::new(RefCell::new(Vec::new())),
            heads: Rc::new(RefCell::new(Vec::new())),
            full: Rc::new(RefCell::new(Vec::new())),
        }
    }

    pub(super) fn shared(&self) -> &RefCell<RowSet> {
        &self.set
    }
}

/// The hash a row's key goes by in its list, `None` for a value without a
/// stable identity.
pub(crate) fn key_hash(value: &Value) -> Option<u64> {
    Key::of(value).map(|key| hash(&key))
}

fn hash(key: &Key) -> u64 {
    let mut hasher = std::hash::DefaultHasher::new();
    key.hash(&mut hasher);
    hasher.finish()
}

impl Patch<'_, '_> {
    /// Brings the item template under the viewport `parent` up to date: when
    /// its cells changed, its items and keys — every item's when
    /// `every_item`, else those that changed — the list's count and the rows
    /// that stay; then the mounted rows under `scope`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn rows(
        &mut self,
        rows: &mut Rows,
        list: ListEntries,
        scope: &Scope,
        parent: NodeId,
        touched: bool,
        every_item: bool,
        force: bool,
    ) {
        let attached = rows.viewport == Some(parent) && self.cx.lists.get(parent).is_some();
        let mut change = None;
        if touched && let Some(values) = self.iterate_shared(list.items, scope) {
            let every = every_item || !attached || !same_scope(&rows.set.borrow().scope, scope);
            change = self.take_items(rows, list, scope, values, every);
            if let Some((splice, every)) = change {
                let count = rows.hashes.borrow().len();
                if !attached {
                    self.attach(rows, list, scope, parent, count);
                } else if every {
                    set_item_count(self.cx.lists, parent, count);
                    if let Some(state) = self.cx.lists.get_mut(parent) {
                        state.mark_data_dirty();
                    }
                } else if splice.removed == splice.inserted {
                    if let Some(state) = self.cx.lists.get_mut(parent) {
                        state.mark_data_dirty();
                    }
                } else {
                    splice_estimated(
                        self.cx.lists,
                        parent,
                        splice.at,
                        splice.removed,
                        splice.inserted,
                    );
                }
            }
        }
        let mut set = rows.set.borrow_mut();
        if !same_scope(&set.scope, scope) {
            set.scope = scope.clone();
        }
        let RowSet {
            values,
            rows: mounted,
            ..
        } = &mut *set;
        match change {
            // Every row is found again by its key.
            Some((_, true)) if !mounted.is_empty() => {
                let at: HashMap<u64, usize> = mounted
                    .iter()
                    .enumerate()
                    .map(|(r, row)| (row.hash, r))
                    .collect();
                for row in mounted.iter_mut() {
                    row.at = usize::MAX;
                }
                for (i, h) in rows.hashes.borrow().iter().enumerate() {
                    if let Some(&r) = at.get(h) {
                        mounted[r].at = i;
                        mounted[r].value = values[i].clone();
                    }
                }
            }
            // The rows past the splice move with it; those in it are found
            // among the items put in.
            Some((s, false)) => {
                let hashes = rows.hashes.borrow();
                for row in mounted.iter_mut() {
                    if row.at == usize::MAX || row.at < s.at {
                        continue;
                    }
                    if row.at >= s.at + s.removed {
                        row.at = row.at - s.removed + s.inserted;
                        continue;
                    }
                    row.at = (s.at..s.at + s.inserted)
                        .find(|&i| hashes[i] == row.hash)
                        .unwrap_or(usize::MAX);
                    if row.at != usize::MAX {
                        row.value = values[row.at].clone();
                    }
                }
            }
            _ => {}
        }
        // A row whose item is gone leaves the window at the list's next
        // reconcile; until then it shows what it showed.
        for row in mounted.iter_mut() {
            let _ = self.frag(
                &mut row.frag,
                scope,
                Some(&row.value),
                row.host,
                None,
                force,
                !touched,
            );
        }
    }

    /// Takes `values` as the items: keys those that changed, or every one
    /// when `every`, checks no two share a key, and keeps their hashes,
    /// `sticky` and `list.full_line`; which items it replaced, and whether
    /// it asked every one. `None` when nothing changed, or after recording
    /// why the items cannot be taken.
    fn take_items(
        &mut self,
        rows: &mut Rows,
        list: ListEntries,
        scope: &Scope,
        values: Rc<Vec<Value>>,
        every: bool,
    ) -> Option<(Splice, bool)> {
        let old = Rc::clone(&rows.set.borrow().values);
        let splice = if every {
            Splice {
                at: 0,
                removed: old.len(),
                inserted: values.len(),
            }
        } else {
            if Rc::ptr_eq(&old, &values) {
                return None;
            }
            let n = old.len().min(values.len());
            let lead = (0..n).take_while(|&i| old[i].same(&values[i])).count();
            let tail = (0..n - lead)
                .take_while(|&k| old[old.len() - 1 - k].same(&values[values.len() - 1 - k]))
                .count();
            Splice {
                at: lead,
                removed: old.len() - lead - tail,
                inserted: values.len() - lead - tail,
            }
        };
        let Splice {
            at,
            removed,
            inserted,
        } = splice;
        if !every && removed == 0 && inserted == 0 {
            rows.set.borrow_mut().values = values;
            return None;
        }
        let mut fresh = Vec::with_capacity(inserted);
        for value in &values[at..at + inserted] {
            let key = self.evaluate(list.key, scope, Some(value))?;
            let Some(key) = Key::of(&key) else {
                return self.fail(
                    FaultKind::Unsupported,
                    "a `for` key is a float, a list, a closure or a handle, \
                     which has no stable identity",
                );
            };
            fresh.push(hash(&key));
        }
        let flag = |patch: &mut Self, entry: Option<u32>| -> Option<Vec<bool>> {
            let entry = entry?;
            Some(
                values[at..at + inserted]
                    .iter()
                    .map(|value| {
                        patch
                            .evaluate(entry, scope, Some(value))
                            .and_then(|on| on.as_int())
                            .is_some_and(|on| on != 0)
                    })
                    .collect(),
            )
        };
        let heads = flag(self, list.sticky);
        let full = flag(self, list.full);
        // No two items share a key: the new ones against those that stay
        // and against each other.
        let mut set = rows.set.borrow_mut();
        let mut hashes = rows.hashes.borrow_mut();
        let duplicate = if every || removed + inserted > RESORT {
            let mut sorted: Vec<u64> = hashes[..at]
                .iter()
                .chain(&fresh)
                .chain(&hashes[at + removed..])
                .copied()
                .collect();
            sorted.sort_unstable();
            let duplicate = sorted.windows(2).any(|w| w[0] == w[1]);
            if !duplicate {
                set.sorted = sorted;
            }
            duplicate
        } else {
            let mut gone: Vec<u64> = hashes[at..at + removed].to_vec();
            gone.sort_unstable();
            let mut seen: Vec<u64> = fresh.clone();
            seen.sort_unstable();
            let duplicate = seen.windows(2).any(|w| w[0] == w[1])
                || seen
                    .iter()
                    .any(|h| set.sorted.binary_search(h).is_ok() && gone.binary_search(h).is_err());
            if !duplicate {
                if removed + inserted <= FEW {
                    for h in &gone {
                        if let Ok(p) = set.sorted.binary_search(h) {
                            set.sorted.remove(p);
                        }
                    }
                    for &h in &seen {
                        if let Err(p) = set.sorted.binary_search(&h) {
                            set.sorted.insert(p, h);
                        }
                    }
                } else {
                    set.sorted = merged(&set.sorted, &gone, &seen);
                }
            }
            duplicate
        };
        if duplicate {
            drop((set, hashes));
            return self.fail(
                FaultKind::Unsupported,
                "two items of a `for` region share a key",
            );
        }
        hashes.splice(at..at + removed, fresh);
        for (flags, given) in [(&rows.heads, heads), (&rows.full, full)] {
            if let Some(given) = given {
                let mut flags = flags.borrow_mut();
                if every {
                    *flags = given;
                } else {
                    flags.splice(at..at + removed, given);
                }
            }
        }
        set.values = values;
        set.key = list.key;
        Some((splice, every))
    }

    /// Makes `parent` the list of `count` rows the template mounts, in place
    /// of any list it was.
    fn attach(
        &mut self,
        rows: &mut Rows,
        list: ListEntries,
        scope: &Scope,
        parent: NodeId,
        count: usize,
    ) {
        let Some(axis) = self.cx.store.scroll_axis(parent) else {
            self.fail::<()>(
                FaultKind::Internal,
                "a `VirtualList`'s items mount under a node that does not scroll",
            );
            return;
        };
        if let Some(prior) = self.cx.lists.get(parent) {
            let canvas = prior.canvas();
            self.cx
                .lists
                .remove(parent, self.cx.store, &mut *self.cx.effects);
            self.cx
                .store
                .free_tree(canvas, &mut *self.cx.effects, &mut *self.scratch);
            self.freed = true;
        }
        // An estimate read from a value is read as the list attaches; the
        // rows it measures refine it from then on.
        let estimate = list
            .estimated
            .and_then(|entry| self.evaluate(entry, scope, None))
            .and_then(|value| crate::layout_values::length(&value))
            .unwrap_or(list.estimate);
        let shape = ListShape {
            axis,
            estimated_row: self.cx.store.fold_extent(parent, estimate).max(1.0),
            overscan: list.overscan as usize,
            pages: list.pages,
            grid: list.lanes.map(|lanes| {
                let fold = |terms| self.cx.store.fold_extent(parent, terms).max(0.0);
                ListGrid {
                    columns: match lanes.columns {
                        0 => Columns::Adaptive {
                            min: fold(lanes.min),
                        },
                        n => Columns::Fixed(n),
                    },
                    gap: fold(lanes.gap),
                    cross_gap: fold(lanes.cross_gap),
                    masonry: lanes.masonry,
                }
            }),
        };
        let me = self.me.clone();
        let set = Rc::clone(&rows.set);
        let builder: ItemBuilder = Box::new(move |logical, cx| {
            let Some(host) = cx.parent() else {
                return;
            };
            let Some(mounted) = me.upgrade() else {
                return;
            };
            let Ok(mut mounted) = mounted.try_borrow_mut() else {
                return;
            };
            cx.structure(|cx| mounted.build_row(cx, &set, logical, host));
        });
        let hashes = Rc::clone(&rows.hashes);
        let key_of: KeyOf =
            Box::new(move |at| RowKey(hashes.borrow().get(at).copied().unwrap_or(at as u64)));
        attach_list(
            self.cx.store,
            self.cx.lists,
            parent,
            shape,
            count,
            builder,
            Some(key_of),
        );
        if list.sticky.is_some() {
            let heads = Rc::clone(&rows.heads);
            let sticky_of: StickyOf =
                Box::new(move |at| heads.borrow().get(at).copied().unwrap_or(false));
            set_sticky_of(self.cx.lists, parent, Some(sticky_of));
        }
        if list.full.is_some() {
            let full = Rc::clone(&rows.full);
            let full_of: StickyOf =
                Box::new(move |at| full.borrow().get(at).copied().unwrap_or(false));
            set_full_of(self.cx.lists, parent, Some(full_of));
        }
        rows.viewport = Some(parent);
    }

    /// Frees the instance states of every row `rows` mounted and the list's
    /// parked hosts; the viewport's own subtree goes with its node.
    pub(super) fn drop_rows(&mut self, rows: Rows) {
        let mounted = std::mem::take(&mut rows.set.borrow_mut().rows);
        for row in mounted {
            self.release(row.frag);
        }
        if let Some(viewport) = rows.viewport {
            self.cx
                .lists
                .remove(viewport, self.cx.store, &mut *self.cx.effects);
        }
    }
}

impl Mounted {
    /// Builds row `logical` of the item template `set` describes on the list
    /// host `host`, dropping the row the host showed before.
    fn build_row(
        &mut self,
        cx: &mut StructureCx<'_>,
        set: &Rc<RefCell<RowSet>>,
        logical: usize,
        host: NodeId,
    ) {
        let Mounted {
            me,
            regions,
            templates,
            cells,
            env,
            pulse,
            host: view,
            scratch,
            names,
            ..
        } = self;
        let mut patch = Patch {
            cx,
            me,
            regions,
            templates,
            cells,
            env,
            pulse: *pulse,
            host: view,
            changed: &[],
            bloom: 0,
            interacted: false,
            scratch,
            names,
            freed: false,
        };
        let mut set = set.borrow_mut();
        if let Some(at) = set.rows.iter().position(|row| row.host == host) {
            let row = set.rows.swap_remove(at);
            patch.release(row.frag);
        }
        let Some(value) = set.values.get(logical).cloned() else {
            return;
        };
        let scope = set.scope.clone();
        let Some(key) = patch
            .evaluate(set.key, &scope, Some(&value))
            .and_then(|key| Key::of(&key))
        else {
            return;
        };
        let hash = hash(&key);
        let mut frag = patch.build(set.region, 0, &scope, Some(&value), host);
        let _ = patch.frag(&mut frag, &scope, Some(&value), host, None, false, false);
        set.rows.push(Row {
            host,
            at: logical,
            hash,
            key,
            value,
            frag,
        });
        if patch.freed {
            patch.cx.bindings.collect(patch.cx.store, patch.cx.states);
        }
    }
}

/// Whether `a` and `b` bind the same values and keep the same states.
fn same_scope(a: &Scope, b: &Scope) -> bool {
    a.values == b.values
        && a.locals.len() == b.locals.len()
        && a.locals
            .iter()
            .zip(&b.locals)
            .all(|(x, y)| Rc::ptr_eq(x, y))
        && a.named.len() == b.named.len()
        && a.named.iter().zip(&b.named).all(|(x, y)| Rc::ptr_eq(x, y))
}

#[cfg(test)]
mod tests {
    use super::merged;

    #[test]
    fn a_merge_drops_the_gone_hashes_and_keeps_the_rest_sorted() {
        let mut state = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        for round in 0..50 {
            let mut sorted: Vec<u64> = (0..200 + round).map(|_| next() % 10_000).collect();
            sorted.sort_unstable();
            sorted.dedup();
            let gone: Vec<u64> = sorted.iter().copied().filter(|_| next() % 5 == 0).collect();
            let mut fresh: Vec<u64> = (0..30)
                .map(|_| 10_000 + next() % 10_000)
                .chain(gone.iter().copied().take(3))
                .collect();
            fresh.sort_unstable();
            fresh.dedup();
            let mut want: Vec<u64> = sorted
                .iter()
                .copied()
                .filter(|h| !gone.contains(h))
                .chain(fresh.iter().copied())
                .collect();
            want.sort_unstable();
            assert_eq!(merged(&sorted, &gone, &fresh), want, "round {round}");
        }
    }
}
