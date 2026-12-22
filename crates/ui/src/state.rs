//! Centralized reactive state: a SoA store of scalar values keyed by a compact
//! generational [`StateId`], plus a per-frame pending write-set.
//!
//! State is the write end of the reactive link. A write updates the stored
//! value and records the id in a per-frame pending set; nothing recomputes at
//! write time. The frame's flush phase drains the pending set once, looks each
//! changed id up in the binding table, and marks the bound nodes dirty — so
//! many writes in one transaction collapse into a single flush and a single
//! targeted recompute.
//!
//! The store holds a small set of scalar value kinds behind one type-erased
//! [`StateValue`] enum; a text cell keeps its text beside it, its value the
//! revision each change of text raises. The typed [`State<T>`](crate::State)
//! reads and writes them as `T`.
//!
//! A [`StateKey`] side map gives each cell a durable, position-independent
//! identity, so a transactional hot reload can match a state cell in the old
//! build to the same cell in a recompiled build and carry its value across.
//! The key is a 128-bit value the compiler mints (it has the layout of the
//! compiler's stable symbol identity); the store treats it as an opaque pair of
//! `u64`s and never depends on the compiler crate.

use std::collections::HashMap;
use std::rc::Rc;

use crate::adaptive::AdaptiveEnv;
use crate::typed_state::CellValue;

pub use viso_schema::state::{StateKey, StateValue};

/// A compact generational handle to a stored state value.
///
/// Like [`crate::node::NodeId`], the generation makes a handle to a freed slot
/// detectably stale, so a binding or a script can hold one safely across frames.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct StateId {
    index: u32,
    generation: u32,
}

impl StateId {
    /// The dense slot index — the key into side-storage aligned to the store.
    #[inline]
    pub fn index(self) -> u32 {
        self.index
    }
    /// The generation this handle was minted at.
    #[inline]
    pub fn generation(self) -> u32 {
        self.generation
    }
}

/// The outcome of migrating one state cell across a hot reload, so the engine
/// can account for what was preserved versus reset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StateMigration {
    /// The prior value survived unchanged (same key, compatible value).
    Kept,
    /// The prior value survived after a safe widening conversion.
    Widened,
    /// No prior cell matched the key, or the prior value was incompatible: the
    /// cell was (re)initialized and its runtime value reset.
    Reset,
}

/// A slot in the state store: the current value plus the generation that
/// validates handles to it.
struct StateSlot {
    value: StateValue,
    generation: u32,
    occupied: bool,
    /// The slot belongs to a reserved block: freeing it keeps it out of the
    /// free list until the block is released.
    kept: bool,
    /// The cell is in the pending write-set.
    pending: bool,
}

impl StateSlot {
    fn free() -> StateSlot {
        StateSlot {
            value: StateValue::Int(0),
            generation: 0,
            occupied: false,
            kept: true,
            pending: false,
        }
    }
}

/// An open instance scope's state cursor: where its next local cell goes.
#[derive(Debug, Clone, Copy)]
struct StateScope {
    /// The next slot of the scope's block, or `None` for a scope without a
    /// block, whose cells are ordinary allocations.
    next: Option<u32>,
    /// The scope's block.
    base: u32,
    end: u32,
    /// Where the scope's ordinary cells begin in `scope_log`.
    log: u32,
}

/// What an open instance scope allocated, reported when it closes: the
/// block it filled, and the ordinary slots it took past it (all of them for a
/// scope without a block), listed in the scope log from `log`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ScopeSlots {
    /// The block's base and length (`0` without a block).
    pub base: u32,
    pub len: u32,
    /// How many of its slots were filled, in order.
    pub filled: u32,
    /// Where the scope's ordinary slots begin in the scope log.
    pub log: u32,
}

/// The centralized SoA state store: value slots, a free list for slot reuse,
/// and the per-frame pending write-set.
///
/// It sits beside the [`crate::component::NodeStore`] in the app driver. Writes
/// are O(1) and allocation-free on the steady path (the pending set is a reused
/// buffer); the flush drains the pending set once per frame.
///
/// The local cells of a template instance come from a block of
/// consecutive slots, so a binding names its source as an offset from the
/// block's base; see [`crate::binding`].
#[derive(Default)]
pub struct StateStore {
    slots: Vec<StateSlot>,
    free: Vec<u32>,
    /// Released blocks by length: each entry's bases.
    blocks: Vec<(u32, Vec<u32>)>,
    /// The open instance scopes, innermost last.
    scopes: Vec<StateScope>,
    /// The loose cells of the open scopes.
    scope_log: Vec<StateId>,
    /// Ids written since the last drain, deduplicated so one id appears once
    /// however many times it was set this frame.
    pending: Vec<StateId>,
    /// Durable identity → current cell, populated only for cells that carry a
    /// [`StateKey`] (compiler-declared state). This is a cold-path map touched
    /// at build/reload time, never on a frame path, so a hash map
    /// is fine.
    keys: HashMap<StateKey, StateId>,
    /// The key each keyed cell is mapped from, by slot index: a freed cell
    /// finds its mapping here instead of in a scan of `keys`.
    key_at: HashMap<u32, StateKey>,
    /// The adaptive environment, published through revision cells of this
    /// store.
    pub(crate) env: AdaptiveEnv,
    /// Rises with every change to what a [`get`](Self::get) returns.
    epoch: u64,
    /// The built controls' parts, which their handles read.
    pub(crate) controls: crate::control::ControlTable,
    /// The values of the window's `@shared` states.
    pub(crate) shared: crate::shared_state::SharedStates,
    /// The title a handler asked the window to show since the driver last
    /// looked.
    title_ask: Option<String>,
    /// The text of each text cell, by slot index. The cell's own value is
    /// its revision, raised with each change of its text.
    texts: HashMap<u32, Rc<str>>,
    /// The cells of the derivations built since the flush last adopted them.
    pub(crate) derived: Vec<crate::reactive::Derivation>,
    /// How many cells have been freed, ever.
    freed: u64,
    /// The input event being dispatched, while one is.
    event: Option<u64>,
    /// How many input events have been dispatched.
    events: u64,
}

impl StateStore {
    /// A fresh, empty store.
    pub fn new() -> Self {
        Self::default()
    }

    /// Mints the handle of a control built later against this store, before
    /// the next frame ends; see [`BuildCx::handle`](crate::BuildCx::handle).
    pub fn handle<H: crate::ControlHandle>(&mut self) -> H {
        H::from_id(self.controls.reserve())
    }

    /// Asks the window this store belongs to to show `title`; the driver
    /// applies it once the frame's state settles. The last ask of a frame
    /// wins.
    pub fn ask_window_title(&mut self, title: String) {
        self.title_ask = Some(title);
    }

    /// The title asked since the last call, if any.
    pub fn take_window_title_ask(&mut self) -> Option<String> {
        self.title_ask.take()
    }

    /// Whether a title was asked since the last take.
    pub fn has_window_title_ask(&self) -> bool {
        self.title_ask.is_some()
    }

    /// Allocate a state cell holding `initial`, reusing a free slot when
    /// possible. The returned [`StateId`] is the binding key.
    pub fn alloc(&mut self, initial: StateValue) -> StateId {
        self.epoch += 1;
        if let Some(index) = self.free.pop() {
            let slot = &mut self.slots[index as usize];
            debug_assert!(!slot.occupied);
            slot.occupied = true;
            slot.value = initial;
            StateId {
                index,
                generation: slot.generation,
            }
        } else {
            let index = self.slots.len() as u32;
            self.slots.push(StateSlot {
                value: initial,
                generation: 0,
                occupied: true,
                kept: false,
                pending: false,
            });
            StateId {
                index,
                generation: 0,
            }
        }
    }

    /// Allocate a cell local to the innermost open instance scope: the next
    /// slot of its block, or an ordinary cell the scope records. Outside every
    /// scope it is [`alloc`](Self::alloc).
    ///
    /// Only an instance's own cells come here — a component's states, a
    /// region mount's kept states. A cell shared beyond the instance (an
    /// environment or interaction cell allocated on first use) goes through
    /// [`alloc`](Self::alloc), so it does not die with the instance.
    pub fn alloc_local(&mut self, initial: StateValue) -> StateId {
        let Some(scope) = self.scopes.last_mut() else {
            return self.alloc(initial);
        };
        match scope.next {
            Some(next) if next < scope.end => {
                scope.next = Some(next + 1);
                let slot = &mut self.slots[next as usize];
                debug_assert!(!slot.occupied && slot.kept);
                slot.occupied = true;
                slot.value = initial;
                self.epoch += 1;
                StateId {
                    index: next,
                    generation: slot.generation,
                }
            }
            _ => {
                let id = self.alloc(initial);
                self.scope_log.push(id);
                id
            }
        }
    }

    /// Open an instance scope whose local cells fill a block of `len` slots,
    /// or, with `None`, are ordinary cells the scope lists.
    pub(crate) fn open_scope(&mut self, len: Option<u32>) {
        let (next, base, end) = match len {
            Some(len) => {
                let base = self.reserve_block(len);
                (Some(base), base, base + len)
            }
            None => (None, 0, 0),
        };
        self.scopes.push(StateScope {
            next,
            base,
            end,
            log: self.scope_log.len() as u32,
        });
    }

    /// Close the innermost instance scope and report its cells. Its logged
    /// cells stay listed until [`drop_scope_log`](Self::drop_scope_log).
    pub(crate) fn close_scope(&mut self) -> ScopeSlots {
        let scope = self.scopes.pop().expect("an open instance scope");
        ScopeSlots {
            base: scope.base,
            len: scope.end - scope.base,
            filled: scope.next.map_or(0, |next| next - scope.base),
            log: scope.log,
        }
    }

    /// The loose cells of a closed scope, from its `log` position.
    pub(crate) fn scope_log(&self, log: u32) -> &[StateId] {
        &self.scope_log[log as usize..]
    }

    /// Forget the loose cells logged from `log` on.
    pub(crate) fn drop_scope_log(&mut self, log: u32) {
        self.scope_log.truncate(log as usize);
    }

    /// Reserve a block of `len` consecutive free slots, reusing a released
    /// block of that length when there is one.
    fn reserve_block(&mut self, len: u32) -> u32 {
        if let Some((_, bases)) = self.blocks.iter_mut().find(|(n, _)| *n == len)
            && let Some(base) = bases.pop()
        {
            return base;
        }
        let base = self.slots.len() as u32;
        self.slots.extend((0..len).map(|_| StateSlot::free()));
        base
    }

    /// Turn the ordinary cells at `base..base + len` into a block, kept until
    /// [`release_block`](Self::release_block).
    pub(crate) fn keep_block(&mut self, base: u32, len: u32) {
        for slot in &mut self.slots[base as usize..(base + len) as usize] {
            slot.kept = true;
        }
    }

    /// Turn the block at `base..base + len` back into ordinary slots: its
    /// cells live on as ordinary cells and its empty slots join the free
    /// list.
    pub(crate) fn unkeep_block(&mut self, base: u32, len: u32) {
        for index in base..base + len {
            let slot = &mut self.slots[index as usize];
            slot.kept = false;
            if !slot.occupied {
                self.free.push(index);
            }
        }
    }

    /// Free every cell of the block at `base..base + len` and keep the block
    /// for the next of its length.
    pub(crate) fn release_block(&mut self, base: u32, len: u32) {
        for index in base..base + len {
            if let Some(id) = self.live_id(index) {
                self.free(id);
            }
        }
        match self.blocks.iter_mut().find(|(n, _)| *n == len) {
            Some((_, bases)) => bases.push(base),
            None => self.blocks.push((len, vec![base])),
        }
    }

    /// Free a state cell, bumping its generation so surviving handles go stale.
    /// Returns whether the id was live.
    pub fn free(&mut self, id: StateId) -> bool {
        match self.slots.get_mut(id.index as usize) {
            Some(slot) if slot.occupied && slot.generation == id.generation => {
                self.epoch += 1;
                self.freed += 1;
                slot.occupied = false;
                slot.pending = false;
                slot.generation = slot.generation.wrapping_add(1);
                if !slot.kept {
                    self.free.push(id.index);
                }
                if !self.texts.is_empty() {
                    self.texts.remove(&id.index);
                }
                // Drop the durable-key mapping to this exact cell, so a reused
                // slot never resurrects a stale identity.
                if let Some(key) = self.key_at.remove(&id.index)
                    && self.keys.get(&key) == Some(&id)
                {
                    self.keys.remove(&key);
                }
                true
            }
            _ => false,
        }
    }

    /// Whether `id` refers to a currently-live cell.
    #[inline]
    pub fn is_live(&self, id: StateId) -> bool {
        matches!(
            self.slots.get(id.index as usize),
            Some(slot) if slot.occupied && slot.generation == id.generation
        )
    }

    /// The live cell at dense index `index`, if one is. Cold path.
    pub fn live_id(&self, index: u32) -> Option<StateId> {
        let slot = self.slots.get(index as usize)?;
        slot.occupied.then_some(StateId {
            index,
            generation: slot.generation,
        })
    }

    /// The durable identity `id` carries, if it is a compiler-declared cell.
    pub fn key_of(&self, id: StateId) -> Option<StateKey> {
        self.key_at
            .get(&id.index)
            .copied()
            .filter(|key| self.keys.get(key) == Some(&id))
    }

    /// Maps `key` to `id`, unmapping the cell it named before.
    fn map_key(&mut self, key: StateKey, id: StateId) {
        if let Some(prior) = self.keys.insert(key, id)
            && prior != id
            && self.key_at.get(&prior.index) == Some(&key)
        {
            self.key_at.remove(&prior.index);
        }
        self.key_at.insert(id.index, key);
    }

    /// The current value of a live cell. `None` for a stale/out-of-range handle.
    #[inline]
    pub fn get(&self, id: StateId) -> Option<StateValue> {
        let slot = self.slots.get(id.index as usize)?;
        (slot.occupied && slot.generation == id.generation).then_some(slot.value)
    }

    /// Write a new value and record the id in this frame's pending set.
    ///
    /// The recompute is deferred to the flush; only a genuine change (a value
    /// that differs from what is stored) is recorded, so re-setting the same
    /// value schedules no work. A live id already pending stays a single entry.
    /// Returns whether the write landed (the id was live).
    pub fn set(&mut self, id: StateId, value: StateValue) -> bool {
        let Some(slot) = self.slots.get_mut(id.index as usize) else {
            return false;
        };
        if !slot.occupied || slot.generation != id.generation {
            return false;
        }
        if same(slot.value, value) {
            // No change: nothing to invalidate, nothing to flush.
            return true;
        }
        slot.value = value;
        self.epoch += 1;
        if !slot.pending {
            slot.pending = true;
            self.pending.push(id);
        }
        true
    }

    /// Record `id` in this frame's pending set without changing its value,
    /// so what reads it reads again: a cell standing for a value held more
    /// exactly elsewhere (a view's `i64` or `f64` state) that changed below
    /// what the cell shows. Returns whether the id was live.
    pub fn touch(&mut self, id: StateId) -> bool {
        let Some(slot) = self.slots.get_mut(id.index as usize) else {
            return false;
        };
        if !slot.occupied || slot.generation != id.generation {
            return false;
        }
        if !slot.pending {
            slot.pending = true;
            self.pending.push(id);
        }
        true
    }

    /// The store's epoch: it rises with every change to what
    /// [`get`](Self::get) returns for any id, so a reader that saw an epoch
    /// knows every cell is as it was then while the epoch stands.
    #[inline]
    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    /// Opens the dispatch of one input event: the view handlers it runs
    /// commit as one transaction, until [`__end_event`](Self::__end_event).
    #[doc(hidden)]
    pub fn __begin_event(&mut self) {
        self.events += 1;
        self.event = Some(self.events);
    }

    /// Closes the input event [`__begin_event`](Self::__begin_event) opened.
    #[doc(hidden)]
    pub fn __end_event(&mut self) {
        self.event = None;
    }

    /// The input event being dispatched, while one is.
    #[doc(hidden)]
    #[inline]
    pub fn __event(&self) -> Option<u64> {
        self.event
    }

    /// Whether any write is waiting to be flushed this frame.
    #[inline]
    pub fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    /// Move this frame's pending write-set into `out` (appended), leaving the
    /// store's pending set empty but with its capacity intact for next frame.
    /// The flush phase consumes it exactly once; `out` is caller-owned so the
    /// drain allocates nothing on the steady path.
    pub fn take_pending(&mut self, out: &mut Vec<StateId>) {
        for id in &self.pending {
            if let Some(slot) = self.slots.get_mut(id.index as usize) {
                slot.pending = false;
            }
        }
        out.append(&mut self.pending);
    }

    /// How many slots the store holds, live or free.
    pub fn slot_count(&self) -> usize {
        self.slots.len()
    }

    /// How many cells are live. Cold: it counts them, for a test or an
    /// inspector.
    pub fn live_count(&self) -> usize {
        self.slots.iter().filter(|slot| slot.occupied).count()
    }

    /// How many cells have been freed since the store was made, a count that
    /// only grows: a side table keyed by cell need sweep out the freed only
    /// when it moved.
    pub fn freed_count(&self) -> u64 {
        self.freed
    }

    /// Whether a build made derivations the flush has not adopted yet.
    #[inline]
    pub fn has_derived(&self) -> bool {
        !self.derived.is_empty()
    }

    /// Allocate a text cell holding `text`, local to the innermost open
    /// instance scope as [`alloc_local`](Self::alloc_local)'s cells are.
    pub fn alloc_text_local(&mut self, text: Rc<str>) -> StateId {
        let id = self.alloc_local(StateValue::Int(0));
        self.texts.insert(id.index, text);
        id
    }

    /// The text text cell `id` holds; `None` for a stale id or a cell that
    /// holds no text.
    pub fn text(&self, id: StateId) -> Option<Rc<str>> {
        if !self.is_live(id) {
            return None;
        }
        self.texts.get(&id.index).cloned()
    }

    /// Write `text` into text cell `id`; what reads the cell reads it again
    /// unless it held `text` already. Returns whether `id` is a live text
    /// cell.
    pub fn set_text(&mut self, id: StateId, text: Rc<str>) -> bool {
        if !self.is_live(id) {
            return false;
        }
        let Some(held) = self.texts.get_mut(&id.index) else {
            return false;
        };
        if **held == *text {
            return true;
        }
        *held = text;
        let revision = match self.get(id) {
            Some(StateValue::Int(n)) => n,
            _ => 0,
        };
        self.set(id, StateValue::Int(revision.wrapping_add(1)))
    }

    /// Write `value` into cell `id` when the cell holds a value of its kind:
    /// a typed write never turns a cell into another kind. Returns whether
    /// the write landed.
    pub fn write_cell(&mut self, id: StateId, value: CellValue) -> bool {
        match value {
            CellValue::Text(text) => self.set_text(id, text),
            CellValue::Scalar(value) => {
                let held = match self.slots.get(id.index as usize) {
                    Some(slot) if slot.occupied && slot.generation == id.generation => slot.value,
                    _ => return false,
                };
                if core::mem::discriminant(&held) != core::mem::discriminant(&value)
                    || self.texts.contains_key(&id.index)
                {
                    return false;
                }
                self.set(id, value)
            }
        }
    }

    /// Attach a durable [`StateKey`] to a live cell, so a later hot reload can
    /// find it by identity. Cold path (build/reload only). A key already mapped
    /// is repointed to `id`; the id must be live for the mapping to land.
    /// Returns whether the mapping was recorded.
    pub fn bind_key(&mut self, id: StateId, key: StateKey) -> bool {
        if !self.is_live(id) {
            return false;
        }
        self.map_key(key, id);
        true
    }

    /// The live cell currently mapped to `key`, if any. Cold path.
    #[inline]
    pub fn id_for_key(&self, key: StateKey) -> Option<StateId> {
        self.keys.get(&key).copied().filter(|&id| self.is_live(id))
    }

    /// Migrate one state cell across a hot reload, keyed by durable identity.
    /// Cold path — runs once per reload, never on a frame.
    ///
    /// `key` identifies the cell in both builds. `new_initial` is the recompiled
    /// initializer. `widen` is the compiler's safe-widening rule: given the prior
    /// value and the new initializer (which carries the new type via its
    /// variant), it returns `Some(v)` to keep the prior value — possibly widened
    /// into the new type — or `None` if the change is incompatible.
    ///
    /// - key hit + `widen` keeps the value unchanged → [`StateMigration::Kept`];
    /// - key hit + `widen` returns a converted value → [`StateMigration::Widened`];
    /// - no live cell for the key, or `widen` returns `None` → the cell is
    ///   (re)allocated with `new_initial` and [`StateMigration::Reset`].
    ///
    /// The returned id is always live and mapped to `key`. A reset of an existing
    /// keyed cell reuses that cell's slot (its value overwritten) so surviving
    /// bindings by [`StateId`] stay valid where the identity persisted.
    pub fn migrate_state(
        &mut self,
        key: StateKey,
        new_initial: StateValue,
        widen: impl FnOnce(StateValue, StateValue) -> Option<StateValue>,
    ) -> (StateId, StateMigration) {
        if let Some(id) = self.id_for_key(key) {
            // SAFETY of unwrap: id_for_key only returns live ids.
            let prior = self.get(id).expect("keyed cell is live");
            match widen(prior, new_initial) {
                Some(v) if v == prior => (id, StateMigration::Kept),
                Some(v) => {
                    // A widening conversion: overwrite in place, no pending
                    // write (the reload flush marks bound nodes wholesale).
                    if let Some(slot) = self.slots.get_mut(id.index as usize) {
                        slot.value = v;
                    }
                    self.epoch += 1;
                    (id, StateMigration::Widened)
                }
                None => {
                    // Incompatible: reset the value in the same slot, keeping
                    // identity so bindings remain valid.
                    if let Some(slot) = self.slots.get_mut(id.index as usize) {
                        slot.value = new_initial;
                    }
                    self.epoch += 1;
                    (id, StateMigration::Reset)
                }
            }
        } else {
            // New state this build: allocate and map.
            let id = self.alloc(new_initial);
            self.map_key(key, id);
            (id, StateMigration::Reset)
        }
    }
}

/// Whether a cell holding `a` holds `b`: equal, or both a float that is no
/// number, which a write of again (a 0/0 each frame) changes nothing.
#[inline]
fn same(a: StateValue, b: StateValue) -> bool {
    match (a, b) {
        (StateValue::Float(x), StateValue::Float(y)) => x == y || (x.is_nan() && y.is_nan()),
        _ => a == b,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writing_no_number_again_changes_nothing() {
        let mut states = StateStore::new();
        let id = states.alloc(StateValue::Float(0.0));
        states.set(id, StateValue::Float(f32::NAN));
        let mut changed = Vec::new();
        states.take_pending(&mut changed);
        assert_eq!(changed, [id]);
        changed.clear();
        states.set(id, StateValue::Float(f32::NAN));
        states.take_pending(&mut changed);
        assert!(
            changed.is_empty(),
            "a NaN written over a NaN wakes no reader"
        );
    }

    #[test]
    fn alloc_get_set_roundtrips() {
        let mut store = StateStore::new();
        let id = store.alloc(StateValue::Int(1));
        assert_eq!(store.get(id), Some(StateValue::Int(1)));
        assert!(store.set(id, StateValue::Int(42)));
        assert_eq!(store.get(id), Some(StateValue::Int(42)));
    }

    #[test]
    fn set_records_pending_and_dedupes() {
        let mut store = StateStore::new();
        let a = store.alloc(StateValue::Int(0));
        let b = store.alloc(StateValue::Bool(false));
        assert!(!store.has_pending());

        store.set(a, StateValue::Int(1));
        store.set(a, StateValue::Int(2)); // same id again -> still one entry
        store.set(b, StateValue::Bool(true));
        assert!(store.has_pending());

        let mut out = Vec::new();
        store.take_pending(&mut out);
        assert_eq!(out, vec![a, b], "each changed id once, insertion order");
        assert!(!store.has_pending(), "drain empties the pending set");
    }

    #[test]
    fn setting_same_value_schedules_nothing() {
        let mut store = StateStore::new();
        let id = store.alloc(StateValue::Float(1.5));
        assert!(store.set(id, StateValue::Float(1.5)));
        assert!(
            !store.has_pending(),
            "a no-op write must not schedule a flush"
        );
    }

    #[test]
    fn freed_handle_is_stale() {
        let mut store = StateStore::new();
        let id = store.alloc(StateValue::Int(7));
        assert!(store.free(id));
        assert!(!store.is_live(id));
        assert_eq!(store.get(id), None);
        assert!(
            !store.set(id, StateValue::Int(9)),
            "stale write is rejected"
        );
    }

    #[test]
    fn migrate_keeps_value_on_identical_key() {
        let mut store = StateStore::new();
        let key = StateKey::from_parts(1, 2);
        let id = store.alloc(StateValue::Int(7));
        assert!(store.bind_key(id, key));
        store.set(id, StateValue::Int(41));

        // Same key, same type: prior value 41 kept, identity preserved.
        let (new_id, outcome) =
            store.migrate_state(key, StateValue::Int(0), |prior, _new| Some(prior));
        assert_eq!(new_id, id, "identity preserved across migration");
        assert_eq!(outcome, StateMigration::Kept);
        assert_eq!(store.get(new_id), Some(StateValue::Int(41)));
    }

    #[test]
    fn migrate_widens_value() {
        let mut store = StateStore::new();
        let key = StateKey::from_parts(9, 9);
        let id = store.alloc(StateValue::Int(3));
        store.bind_key(id, key);

        // Int -> Float safe widening: engine's closure converts the prior value.
        let (new_id, outcome) =
            store.migrate_state(key, StateValue::Float(0.0), |prior, _new| match prior {
                StateValue::Int(n) => Some(StateValue::Float(n as f32)),
                other => Some(other),
            });
        assert_eq!(new_id, id);
        assert_eq!(outcome, StateMigration::Widened);
        assert_eq!(store.get(new_id), Some(StateValue::Float(3.0)));
    }

    #[test]
    fn migrate_resets_on_incompatible_or_new() {
        let mut store = StateStore::new();
        let key = StateKey::from_parts(4, 4);

        // New key: allocated fresh, reported Reset.
        let (id, outcome) = store.migrate_state(key, StateValue::Bool(true), |_p, _n| None);
        assert_eq!(outcome, StateMigration::Reset);
        assert_eq!(store.get(id), Some(StateValue::Bool(true)));

        // Existing key but incompatible change: value reset, identity kept.
        store.set(id, StateValue::Bool(false));
        let (again, outcome) = store.migrate_state(key, StateValue::Bool(true), |_p, _n| None);
        assert_eq!(again, id, "reset reuses the same slot");
        assert_eq!(outcome, StateMigration::Reset);
        assert_eq!(store.get(again), Some(StateValue::Bool(true)));
    }

    #[test]
    fn freeing_a_keyed_cell_drops_the_mapping() {
        let mut store = StateStore::new();
        let key = StateKey::from_parts(5, 6);
        let id = store.alloc(StateValue::Int(1));
        store.bind_key(id, key);
        assert_eq!(store.id_for_key(key), Some(id));
        store.free(id);
        assert_eq!(store.id_for_key(key), None, "freed cell drops its key");
    }

    #[test]
    fn a_key_repointed_stays_with_its_new_cell_when_the_old_one_goes() {
        let mut store = StateStore::new();
        let key = StateKey::from_parts(7, 8);
        let old = store.alloc(StateValue::Int(1));
        let new = store.alloc(StateValue::Int(2));
        store.bind_key(old, key);
        store.bind_key(new, key);
        assert_eq!(store.key_of(old), None);
        assert_eq!(store.key_of(new), Some(key));
        store.free(old);
        assert_eq!(
            store.id_for_key(key),
            Some(new),
            "the old cell took nothing"
        );
        store.free(new);
        assert_eq!(store.id_for_key(key), None);
    }

    #[test]
    fn reused_slot_bumps_generation() {
        let mut store = StateStore::new();
        let a = store.alloc(StateValue::Int(1));
        store.free(a);
        let b = store.alloc(StateValue::Int(2));
        assert_eq!(a.index(), b.index());
        assert_ne!(a.generation(), b.generation());
        assert!(!store.is_live(a));
        assert!(store.is_live(b));
    }
}
