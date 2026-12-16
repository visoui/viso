//! Structure hooks: the seam through which a mounted view re-shapes its own
//! subtree when the states its control-flow regions read change.
//!
//! A region (a conditional, a match, a keyed repetition) mounts, switches and
//! reorders retained nodes rather than rebuilding the tree. The UI runtime does
//! not know how a region decides what to mount — that is the view's compiled
//! behavior — so a view registers one hook with the union of the state cells
//! its regions read, and the frame's flush runs it once per frame in which one
//! of them changed. A hook edits the tree in place: it allocates, moves and
//! frees nodes, and binds and prunes their state edges.
//!
//! Each hook belongs to a node and goes when that node is freed, so a row
//! rebuilt as a list recycles it leaves no hook behind. Hooks run on the cold
//! structural path only: a changed cell finds the hooks it wakes in a sorted
//! index, so a frame costs one binary search per changed cell however many
//! hooks there are, and a tree without regions registers none.

use crate::binding::BindingTable;
use crate::component::NodeStore;
use crate::node::NodeId;
use crate::reactive::EffectStore;
use crate::state::{StateId, StateStore, StateValue};
use crate::virtual_list::VirtualLists;

/// The stores a structure hook edits.
pub struct StructureCx<'a> {
    /// The retained tree.
    pub store: &'a mut NodeStore,
    /// The state cells, read by the regions' selectors and by new bindings.
    pub states: &'a mut StateStore,
    /// The state edges of the nodes a hook mounts and frees.
    pub bindings: &'a mut BindingTable,
    /// The effects a freed node cancels.
    pub effects: &'a mut EffectStore,
    /// The virtual lists a hook mounts, scrolls and frees.
    pub lists: &'a mut VirtualLists,
}

/// A structure hook's body, called with the frame's changed cells.
type HookBody = Box<dyn FnMut(&mut StructureCx<'_>, &[StateId])>;

/// A registered hook's identity, unique for the life of its store: an id is
/// never reused, so removing a hook the store has already dropped removes
/// nothing. Ids grow in registration order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct StructureHookId(u32);

/// A registered hook: its identity, the node it belongs to, and its body.
struct StructureHook {
    id: StructureHookId,
    owner: NodeId,
    run: HookBody,
}

/// A cell's place in the dependency index: its index, then its generation.
fn cell_key(id: StateId) -> u64 {
    (u64::from(id.index()) << 32) | u64::from(id.generation())
}

/// The registered hooks of a store, in registration order, and which hooks
/// each cell wakes.
#[derive(Default)]
pub(crate) struct StructureHooks {
    /// Ascending by id.
    hooks: Vec<StructureHook>,
    /// Every hook's cells, `(cell, hook)` ascending: a changed cell finds the
    /// hooks it wakes by a binary search.
    deps: Vec<(u64, StructureHookId)>,
    /// The id the next hook takes.
    next: u32,
    /// The memory-trim revision cell, once a hook asked for it.
    trim: Option<StateId>,
    /// The store's count of freed nodes when the hooks of freed owners were
    /// last dropped.
    swept: u64,
    /// The hooks a run wakes, reused.
    woken: Vec<StructureHookId>,
    /// How deep runs of the hooks nest: while one runs its hooks are out of
    /// `hooks`, so a hook removed meanwhile is kept in `removed` and dropped
    /// once the run puts them back.
    running: u32,
    removed: Vec<StructureHookId>,
}

impl StructureHooks {
    /// Drops every hook and forgets the trim cell; ids already handed out
    /// stay retired.
    pub(crate) fn clear(&mut self) {
        self.hooks.clear();
        self.deps.clear();
        self.trim = None;
    }

    /// Drops the hooks whose owner is gone, and their index entries.
    fn sweep(&mut self, arena: &crate::node::NodeArena, freed: u64) {
        if self.swept == freed {
            return;
        }
        self.swept = freed;
        let before = self.hooks.len();
        self.hooks.retain(|hook| arena.is_live(hook.owner));
        if self.hooks.len() != before {
            self.reindex();
        }
    }

    /// Drops the index entries of hooks no longer registered.
    fn reindex(&mut self) {
        let hooks = &self.hooks;
        self.deps
            .retain(|&(_, id)| hooks.binary_search_by_key(&id, |h| h.id).is_ok());
    }
}

impl NodeStore {
    /// Registers `run` to re-shape the tree whenever a cell of `deps` changes,
    /// and returns its id. The hook belongs to node `owner`: it goes when
    /// `owner` is freed, or when it is
    /// [removed](Self::remove_structure_hook) or the store is
    /// [`clear`](Self::clear)ed.
    pub fn add_structure_hook(
        &mut self,
        owner: NodeId,
        deps: impl IntoIterator<Item = StateId>,
        run: impl FnMut(&mut StructureCx<'_>, &[StateId]) + 'static,
    ) -> StructureHookId {
        let freed = self.freed_count();
        let (arena, hooks) = self.arena_and_structure_hooks();
        hooks.sweep(arena, freed);
        let id = StructureHookId(hooks.next);
        hooks.next += 1;
        let mut keys: Vec<u64> = deps.into_iter().map(cell_key).collect();
        keys.sort_unstable();
        keys.dedup();
        for key in keys {
            let at = hooks.deps.partition_point(|&d| d < (key, id));
            hooks.deps.insert(at, (key, id));
        }
        hooks.hooks.push(StructureHook {
            id,
            owner,
            run: Box::new(run),
        });
        id
    }

    /// Drops hook `id`, as a view re-mounting what it registered does, and
    /// returns whether it was registered. A hook removed while the hooks run,
    /// itself or another, runs no more and is dropped once the run ends; the
    /// answer then is whether it may have been.
    pub fn remove_structure_hook(&mut self, id: StructureHookId) -> bool {
        let hooks = self.structure_hooks_mut();
        match hooks.hooks.binary_search_by_key(&id, |hook| hook.id) {
            Ok(at) => {
                hooks.hooks.remove(at);
                hooks.deps.retain(|&(_, h)| h != id);
                true
            }
            Err(_) if hooks.running > 0 && id.0 < hooks.next && !hooks.removed.contains(&id) => {
                hooks.removed.push(id);
                hooks.deps.retain(|&(_, h)| h != id);
                true
            }
            Err(_) => false,
        }
    }

    /// How many registered structure hooks whose owner lives watch
    /// `state`. Cold: for an inspector asking about one state.
    pub fn hooks_watching(&self, state: StateId) -> u32 {
        let hooks = self.structure_hooks();
        let key = cell_key(state);
        let from = hooks.deps.partition_point(|&(cell, _)| cell < key);
        hooks.deps[from..]
            .iter()
            .take_while(|&&(cell, _)| cell == key)
            .filter(|&&(_, id)| {
                hooks
                    .hooks
                    .binary_search_by_key(&id, |hook| hook.id)
                    .is_ok_and(|at| self.arena().is_live(hooks.hooks[at].owner))
            })
            .count() as u32
    }

    /// The number of registered structure hooks whose owner lives.
    pub fn structure_hook_count(&self) -> usize {
        let arena = self.arena();
        self.structure_hooks()
            .hooks
            .iter()
            .filter(|hook| arena.is_live(hook.owner))
            .count()
    }

    /// The revision cell raised when the app is asked to give memory back,
    /// allocated in `states` on first ask. A hook keeping content it can
    /// rebuild — a preserved branch switched away — depends on it and drops
    /// that content when it changes.
    pub fn memory_trim_cell(&mut self, states: &mut StateStore) -> StateId {
        if let Some(cell) = self.structure_hooks().trim {
            return cell;
        }
        let cell = states.alloc(StateValue::Int(0));
        self.structure_hooks_mut().trim = Some(cell);
        cell
    }

    /// Raises the memory-trim cell so the next settle runs the hooks that
    /// depend on it, and returns whether any hook ever asked for it.
    pub fn request_memory_trim(&mut self, states: &mut StateStore) -> bool {
        let Some(cell) = self.structure_hooks().trim else {
            return false;
        };
        let revision = match states.get(cell) {
            Some(StateValue::Int(n)) => n.wrapping_add(1),
            _ => 0,
        };
        states.set(cell, StateValue::Int(revision))
    }
}

/// Runs every structure hook whose dependencies meet `changed`, the frame's
/// drained write set, in registration order, and returns how many ran. Call
/// it after [`NodeStore::flush_state_transactions`], so a node a hook frees
/// has already taken its dirty marks and a node it mounts starts clean of
/// stale ones. A hook whose owner was freed does not run: it is dropped.
///
/// A hook registered while the hooks run (a region mounting a nested view)
/// joins the registry after them and first runs on a later frame.
pub fn run_structure_hooks(
    store: &mut NodeStore,
    states: &mut StateStore,
    bindings: &mut BindingTable,
    effects: &mut EffectStore,
    lists: &mut VirtualLists,
    changed: &[StateId],
) -> u32 {
    if changed.is_empty() || store.structure_hooks().hooks.is_empty() {
        return 0;
    }
    let freed = store.freed_count();
    let (arena, registry) = store.arena_and_structure_hooks();
    registry.sweep(arena, freed);
    let mut woken = std::mem::take(&mut registry.woken);
    woken.clear();
    for &id in changed {
        let key = cell_key(id);
        let at = registry.deps.partition_point(|&(k, _)| k < key);
        woken.extend(
            registry.deps[at..]
                .iter()
                .take_while(|&&(k, _)| k == key)
                .map(|&(_, hook)| hook),
        );
    }
    if woken.is_empty() {
        registry.woken = woken;
        return 0;
    }
    woken.sort_unstable();
    woken.dedup();
    let mut hooks = std::mem::take(&mut registry.hooks);
    registry.running += 1;
    let mut ran = 0;
    let mut from = 0;
    for &id in &woken {
        let Ok(at) = hooks[from..].binary_search_by_key(&id, |h| h.id) else {
            continue;
        };
        from += at;
        let hook = &mut hooks[from];
        if !store.arena().is_live(hook.owner) || store.structure_hooks().removed.contains(&id) {
            continue;
        }
        let mut cx = StructureCx {
            store: &mut *store,
            states: &mut *states,
            bindings: &mut *bindings,
            effects: &mut *effects,
            lists: &mut *lists,
        };
        (hook.run)(&mut cx, changed);
        ran += 1;
    }
    let freed = store.freed_count();
    let (arena, registry) = store.arena_and_structure_hooks();
    registry.running -= 1;
    if !registry.removed.is_empty() {
        let removed = &registry.removed;
        hooks.retain(|hook| !removed.contains(&hook.id));
        if registry.running == 0 {
            registry.removed.clear();
        }
    }
    let added = std::mem::replace(&mut registry.hooks, hooks);
    registry.hooks.extend(added);
    registry.woken = woken;
    registry.swept = freed.wrapping_sub(1);
    registry.sweep(arena, freed);
    ran
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use super::*;
    use crate::state::StateValue;

    #[test]
    fn a_hook_runs_only_when_a_dependency_changed() {
        let mut store = NodeStore::new();
        let mut states = StateStore::new();
        let mut bindings = BindingTable::new();
        let mut effects = EffectStore::default();
        let read = states.alloc(StateValue::Int(0));
        let other = states.alloc(StateValue::Int(0));
        let runs = Rc::new(Cell::new(0));
        let seen = Rc::clone(&runs);
        let owner = store.alloc_owner();
        store.add_structure_hook(owner, [read], move |_, _| seen.set(seen.get() + 1));
        let mut run = |changed: &[StateId]| {
            run_structure_hooks(
                &mut store,
                &mut states,
                &mut bindings,
                &mut effects,
                &mut crate::virtual_list::VirtualLists::new(),
                changed,
            )
        };
        assert_eq!(run(&[other]), 0);
        assert_eq!(run(&[other, read]), 1);
        assert_eq!(runs.get(), 1);
    }

    #[test]
    fn a_hook_removed_while_the_hooks_run_runs_no_more_and_is_gone_after() {
        let mut store = NodeStore::new();
        let mut states = StateStore::new();
        let mut bindings = BindingTable::new();
        let mut effects = EffectStore::default();
        let read = states.alloc(StateValue::Int(0));
        let owner = store.alloc_owner();
        let later: Rc<Cell<Option<StructureHookId>>> = Rc::default();
        let runs = Rc::new(Cell::new(0));
        // The first hook re-registers itself each run, as a view re-mounting
        // does, and removes the second before it runs.
        let me: Rc<Cell<Option<StructureHookId>>> = Rc::default();
        fn mount(
            store: &mut NodeStore,
            owner: NodeId,
            read: StateId,
            me: Rc<Cell<Option<StructureHookId>>>,
            later: Rc<Cell<Option<StructureHookId>>>,
        ) {
            let again = (Rc::clone(&me), Rc::clone(&later));
            let id = store.add_structure_hook(owner, [read], move |cx, _| {
                if let Some(prior) = again.0.take() {
                    cx.store.remove_structure_hook(prior);
                }
                if let Some(other) = again.1.take() {
                    cx.store.remove_structure_hook(other);
                }
                mount(
                    cx.store,
                    owner,
                    read,
                    Rc::clone(&again.0),
                    Rc::clone(&again.1),
                );
            });
            me.set(Some(id));
        }
        mount(&mut store, owner, read, Rc::clone(&me), Rc::clone(&later));
        let counted = Rc::clone(&runs);
        later.set(Some(store.add_structure_hook(
            owner,
            [read],
            move |_, _| {
                counted.set(counted.get() + 1);
            },
        )));
        for _ in 0..3 {
            run_structure_hooks(
                &mut store,
                &mut states,
                &mut bindings,
                &mut effects,
                &mut crate::virtual_list::VirtualLists::new(),
                &[read],
            );
            assert_eq!(store.structure_hook_count(), 1, "one hook, re-mounted");
        }
        assert_eq!(runs.get(), 0, "removed before its turn, it never ran");
    }

    #[test]
    fn a_removed_hook_stops_running_and_its_id_is_never_reused() {
        let mut store = NodeStore::new();
        let mut states = StateStore::new();
        let mut bindings = BindingTable::new();
        let mut effects = EffectStore::default();
        let read = states.alloc(StateValue::Int(0));
        let owner = store.alloc_owner();
        let first = store.add_structure_hook(owner, [read], |_, _| {});
        let second = store.add_structure_hook(owner, [read], |_, _| {});
        assert_ne!(first, second);
        assert!(store.remove_structure_hook(first));
        assert!(!store.remove_structure_hook(first));
        let ran = run_structure_hooks(
            &mut store,
            &mut states,
            &mut bindings,
            &mut effects,
            &mut crate::virtual_list::VirtualLists::new(),
            &[read],
        );
        assert_eq!(ran, 1);
        store.clear();
        let owner = store.alloc_owner();
        let third = store.add_structure_hook(owner, [read], |_, _| {});
        assert!(!store.remove_structure_hook(second));
        assert!(third != first && third != second);
        assert_eq!(store.structure_hook_count(), 1);
    }

    #[test]
    fn a_hook_goes_with_its_owner() {
        let mut store = NodeStore::new();
        let mut states = StateStore::new();
        let mut bindings = BindingTable::new();
        let mut effects = EffectStore::default();
        let read = states.alloc(StateValue::Int(0));
        let runs = Rc::new(Cell::new(0));
        let kept = store.alloc_owner();
        for _ in 0..100 {
            let owner = store.alloc_owner();
            let seen = Rc::clone(&runs);
            store.add_structure_hook(owner, [read], move |_, _| seen.set(seen.get() + 1));
            store.free_tree(owner, &mut effects, &mut Vec::new());
        }
        let seen = Rc::clone(&runs);
        store.add_structure_hook(kept, [read], move |_, _| seen.set(seen.get() + 1));
        assert_eq!(store.structure_hook_count(), 1);
        assert_eq!(
            store.structure_hooks().hooks.len(),
            1,
            "the hooks of freed owners were dropped as the next registered"
        );
        let ran = run_structure_hooks(
            &mut store,
            &mut states,
            &mut bindings,
            &mut effects,
            &mut crate::virtual_list::VirtualLists::new(),
            &[read],
        );
        assert_eq!((ran, runs.get()), (1, 1));
        assert_eq!(Rc::strong_count(&runs), 2, "the dropped closures let go");
    }

    #[test]
    fn hooks_run_in_registration_order_whichever_cell_woke_them() {
        let mut store = NodeStore::new();
        let mut states = StateStore::new();
        let mut bindings = BindingTable::new();
        let mut effects = EffectStore::default();
        let (a, b) = (
            states.alloc(StateValue::Int(0)),
            states.alloc(StateValue::Int(0)),
        );
        let order = Rc::new(std::cell::RefCell::new(Vec::new()));
        let owner = store.alloc_owner();
        for (k, deps) in [vec![b], vec![a, b], vec![a]].into_iter().enumerate() {
            let order = Rc::clone(&order);
            store.add_structure_hook(owner, deps, move |_, _| order.borrow_mut().push(k));
        }
        run_structure_hooks(
            &mut store,
            &mut states,
            &mut bindings,
            &mut effects,
            &mut crate::virtual_list::VirtualLists::new(),
            &[b, a],
        );
        assert_eq!(*order.borrow(), [0, 1, 2]);
    }
}
