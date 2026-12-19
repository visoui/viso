//! Derived values and side effects: the read/derive end of the reactive link.
//!
//! [`StateStore`] is the write end — a write records a pending change that the
//! frame's flush turns into targeted node dirtying. This module adds the two
//! constructs that sit *downstream* of state:
//!
//! - [`Computed`] — a pure cached derivation. Its body reads state through a
//!   read-only [`ComputeCx`] (no `set`, so purity is a type-level guarantee),
//!   and every read is recorded against a [`DepCursor`] passed into the eval —
//!   an explicit cursor, not a thread-local, so dependency tracking stays
//!   local, testable, and free of hidden global state. Each eval refreshes the
//!   recorded dependency set into a reverse index so a later write to any
//!   dependency schedules a re-eval. On re-eval the new result is compared to
//!   the cached one and the downstream node is marked dirty *only if the value
//!   actually changed* — the memo boundary that keeps an unchanged derivation
//!   from rippling work outward.
//!
//! - [`Effect`] — a side effect with a lifecycle. Its body runs for effect (not
//!   value) and may return a cleanup closure. When a dependency changes the
//!   prior cleanup runs first and then the body re-runs (dependency restart);
//!   when the owning node is freed or unmounted the cleanup runs and the effect
//!   is cancelled. Effects run after the frame presents, never inside the
//!   flush: their writes are the next frame's transaction.
//!
//! Both constructs wake off their own compact reverse index from [`StateId`] to
//! the ids that read it — not the dirty bitset — but their wakes differ in kind
//! because their outputs do. A [`Computed`]'s output *is* a node's dirty class,
//! so [`ComputedStore::wake_computed`] re-evaluates each affected derivation and
//! marks its downstream node dirty *only when the value actually changed* — the
//! memo boundary in the wake itself. An [`Effect`] has no dirty class — its
//! output is the side effect — so routing it through the dirty bitset would
//! overload a bit that means "recompute layout/paint for this node"; instead
//! [`EffectStore::wake`] queues each affected effect for the post-present run. Keeping both off the
//! bitset leaves the dirty classes a clean eight, one meaning each; the compiled
//! [`BindingTable`](crate::binding::BindingTable) stays reserved for direct
//! state→node value bindings and the dynamic-script fallback.
//!
//! Both stores are keyed by compact generational ids so a stale handle is
//! detectable, matching [`crate::node::NodeId`] and [`StateId`].

use crate::component::NodeStore;
use crate::dirty::DirtyClass;
use crate::node::NodeId;
use crate::semantics::SemanticState;
use crate::state::{StateId, StateStore, StateValue};
use crate::task::{TaskFuture, TaskId, TaskOps};

/// A compact generational handle to a stored [`Computed`] cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ComputedId {
    index: u32,
    generation: u32,
}

impl ComputedId {
    /// The dense slot index.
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

/// A compact generational handle to a stored [`Effect`] cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct EffectId {
    index: u32,
    generation: u32,
}

impl EffectId {
    /// The dense slot index.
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

/// Records the state reads a [`Computed`] or [`Effect`] body performs during one
/// evaluation, so the caller can register (or refresh) the dynamic bindings that
/// wake it when a dependency changes.
///
/// This is the *explicit* alternative to a thread-local tracking stack: the body
/// reads state through a context that holds a `&mut DepCursor`, so every read
/// lands here with no hidden global state — the cursor is owned by the eval and
/// dropped when it ends. Dependencies are deduplicated so reading the same state
/// twice in one body records it once.
#[derive(Debug, Default)]
pub struct DepCursor {
    deps: Vec<StateId>,
    /// The window-wide environment fields read whose revision cells were
    /// not made yet, by tag.
    env: u32,
    /// Whether an effect's gate asked to be asked again next frame.
    retry: bool,
}

impl DepCursor {
    /// A fresh, empty cursor.
    #[inline]
    fn new() -> Self {
        Self {
            deps: Vec::new(),
            env: 0,
            retry: false,
        }
    }

    /// Clear the recorded dependencies, keeping the backing capacity so a reused
    /// cursor does not reallocate on the next evaluation.
    #[inline]
    fn reset(&mut self) {
        self.deps.clear();
        self.env = 0;
        self.retry = false;
    }

    /// Record the revision cells of the environment fields read before they
    /// were made, making them.
    fn record_env(&mut self, states: &mut StateStore) {
        for field in crate::adaptive::EnvField::ALL {
            if self.env & 1 << field.tag() != 0
                && let Some(cell) = states.env_cell(field)
            {
                self.record(cell);
            }
        }
        self.env = 0;
    }

    /// Record a dependency, deduplicating.
    #[inline]
    fn record(&mut self, id: StateId) {
        if !self.deps.contains(&id) {
            self.deps.push(id);
        }
    }

    /// The dependencies recorded this evaluation.
    #[inline]
    pub fn deps(&self) -> &[StateId] {
        &self.deps
    }
}

/// The read-only context a [`Computed`] or [`Effect`] body evaluates against.
///
/// It exposes `get` and nothing else: a body can read state but cannot write it,
/// so a derivation is pure by construction (there is no `set` to call). Each read
/// is recorded against the [`DepCursor`], building the dependency set that the
/// caller turns into dynamic bindings.
pub struct ComputeCx<'a> {
    states: &'a StateStore,
    cursor: &'a mut DepCursor,
}

impl<'a> ComputeCx<'a> {
    #[inline]
    fn new(states: &'a StateStore, cursor: &'a mut DepCursor) -> Self {
        Self { states, cursor }
    }

    /// Read a state value, recording it as a dependency of the current
    /// evaluation. `None` for a stale handle (still recorded, so the derivation
    /// re-runs if that slot is later reused and written).
    #[inline]
    pub fn get(&mut self, id: StateId) -> Option<StateValue> {
        self.cursor.record(id);
        self.states.get(id)
    }

    /// Read a state value without recording a dependency.
    #[inline]
    pub fn peek(&self, id: StateId) -> Option<StateValue> {
        self.states.get(id)
    }

    /// The text of text cell `id`, recorded as `get` records.
    #[inline]
    pub(crate) fn text(&mut self, id: StateId) -> Option<std::rc::Rc<str>> {
        self.cursor.record(id);
        self.states.text(id)
    }

    /// The adaptive environment; reading it records no dependency.
    #[inline]
    pub fn env(&self) -> &crate::adaptive::AdaptiveEnv {
        self.states.env()
    }

    /// The adaptive environment, read for window-wide field `field`: a
    /// change of the field re-evaluates the reader. A field anchored at a
    /// node (constraints, size class) is not window-wide and records
    /// nothing.
    pub fn env_of(&mut self, field: crate::adaptive::EnvField) -> &crate::adaptive::AdaptiveEnv {
        if !field.anchored() {
            match self.states.env().cell_of(field) {
                Some(cell) => self.cursor.record(cell),
                None => self.cursor.env |= 1 << field.tag(),
            }
        }
        self.states.env()
    }

    /// The state store's [epoch](crate::StateStore::epoch): while it stands,
    /// every cell reads as it did.
    #[inline]
    pub fn state_epoch(&self) -> u64 {
        self.states.epoch()
    }

    /// From an effect's gate: it cannot say now whether the body runs, so it
    /// is asked again next frame, its dependencies as they were.
    #[doc(hidden)]
    pub fn __retry(&mut self) {
        self.cursor.retry = true;
    }
}

/// What `f` makes of `states` now, its reads recorded nowhere: the first
/// value of a derivation a build makes, before the flush adopts it.
pub(crate) fn evaluate<T>(states: &StateStore, f: &mut impl FnMut(&mut ComputeCx<'_>) -> T) -> T {
    let mut cursor = DepCursor::new();
    f(&mut ComputeCx::new(states, &mut cursor))
}

/// The context an [`Effect`] body runs in: it reads state like a
/// [`ComputeCx`], recording each read as a dependency unless the effect
/// declared its dependencies up front, and it may write state. A write is
/// pending like any other: the flush schedules what it changes in its next
/// round, so an effect never re-enters itself synchronously.
pub struct EffectCx<'a> {
    states: &'a mut StateStore,
    cursor: &'a mut DepCursor,
    tasks: &'a mut TaskOps,
    /// The dense indices of the cells this run wrote, for the cross-frame
    /// cycle check.
    written: &'a mut Vec<u32>,
    /// The node the effect is scoped to, which owns what it spawns.
    node: NodeId,
    /// The tasks this run spawned, cancelled when the effect runs again or
    /// goes.
    spawned: &'a mut Vec<TaskId>,
    /// What this run asked to run when the effect runs again or goes.
    exits: &'a mut Vec<Exit>,
}

impl crate::Controls for EffectCx<'_> {
    fn control<P: 'static>(&self, id: crate::ControlId) -> Option<std::rc::Rc<P>> {
        self.states.controls.get(id)
    }
}

impl EffectCx<'_> {
    pub(crate) fn controls(&self) -> &crate::ControlTable {
        &self.states.controls
    }
}

impl EffectCx<'_> {
    /// Read a state value, recording it as a dependency of the run of an
    /// effect without declared dependencies.
    #[inline]
    pub fn get(&mut self, id: StateId) -> Option<StateValue> {
        self.cursor.record(id);
        self.states.get(id)
    }

    /// Read a state value without recording a dependency.
    #[inline]
    pub fn peek(&self, id: StateId) -> Option<StateValue> {
        self.states.get(id)
    }

    /// Write a state value; returns whether the id was live.
    #[inline]
    pub fn set(&mut self, id: StateId, value: StateValue) -> bool {
        self.written.push(id.index());
        self.states.set(id, value)
    }

    /// A typed write, as [`StateStore::write_cell`] makes it.
    #[inline]
    pub(crate) fn write_cell(&mut self, id: StateId, value: crate::typed_state::CellValue) -> bool {
        self.written.push(id.index());
        self.states.write_cell(id, value)
    }

    /// The text of text cell `id`, recorded as `get` records.
    #[inline]
    pub(crate) fn text(&mut self, id: StateId) -> Option<std::rc::Rc<str>> {
        self.cursor.record(id);
        self.states.text(id)
    }

    /// [`StateStore::touch`](crate::StateStore::touch): what reads `id`
    /// reads it again, as after a write.
    #[doc(hidden)]
    pub fn __touch(&mut self, id: StateId) -> bool {
        self.written.push(id.index());
        self.states.touch(id)
    }

    /// The adaptive environment; reading it records no dependency.
    #[inline]
    pub fn env(&self) -> &crate::adaptive::AdaptiveEnv {
        self.states.env()
    }

    /// Show `title` as the title of the window this runs in, as
    /// [`EventCx::set_window_title`](crate::EventCx::set_window_title) does.
    pub fn set_window_title(&mut self, title: impl Into<String>) {
        self.states.ask_window_title(title.into());
    }

    /// The state store's [epoch](crate::StateStore::epoch): while it stands,
    /// every cell reads as it did.
    #[inline]
    pub fn state_epoch(&self) -> u64 {
        self.states.epoch()
    }

    /// Run `future` as a task owned by `owner`, spawned when the flush round
    /// that runs the effect ends.
    #[doc(hidden)]
    pub fn __spawn_for(&mut self, owner: NodeId, future: TaskFuture) -> TaskId {
        self.tasks.spawn(Some(owner), future)
    }

    /// Run `future` as a task of this run of the effect: the effect running
    /// again, or going with its node, cancels it. Hold no borrow of UI state
    /// across its `.await`s; to write state when it ends, use
    /// [`spawn_then`](Self::spawn_then).
    pub fn spawn(&mut self, future: impl core::future::Future<Output = ()> + 'static) -> TaskId {
        let id = self
            .tasks
            .spawn(Some(self.node), crate::task::detached(future));
        self.spawned.push(id);
        id
    }

    /// Run `future` like [`spawn`](Self::spawn), then hand its output to
    /// `then` with an [`UpdateCx`](crate::context::UpdateCx) at the frame boundary
    /// after it ends, unless the effect ran again or went first.
    pub fn spawn_then<T: 'static>(
        &mut self,
        future: impl core::future::Future<Output = T> + 'static,
        then: impl FnOnce(&mut crate::context::UpdateCx<'_>, T) + 'static,
    ) -> TaskId {
        let id = self
            .tasks
            .spawn(Some(self.node), crate::task::then(future, then));
        self.spawned.push(id);
        id
    }

    /// Run `exit` with a context like this one when the effect runs again,
    /// before it does, or when it goes with its node, after the frame that
    /// frees the node presents: an undo that writes state.
    pub fn on_cleanup(&mut self, exit: impl FnOnce(&mut EffectCx<'_>) + 'static) {
        self.exits.push(Box::new(exit));
    }

    /// Drop task `id` when the flush round ends.
    pub fn cancel_task(&mut self, id: TaskId) {
        self.tasks.cancels.push(id);
    }
}

/// A cleanup closure returned by an effect body, run before the next restart or
/// on cancellation. Boxed because each effect carries its own.
pub type Cleanup = Box<dyn FnOnce()>;

/// A cleanup an effect run registered with
/// [`EffectCx::on_cleanup`]: it runs with a context.
type Exit = Box<dyn FnOnce(&mut EffectCx<'_>)>;

/// The boxed body of a [`Computed`]: reads state through the read-only context
/// and returns the derived value. `FnMut` so a body may own mutable scratch,
/// but its reads are pure with respect to the store.
type EvalFn = Box<dyn FnMut(&mut ComputeCx<'_>) -> StateValue>;

/// The body of a derivation that writes a cell, its value erased.
type DeriveFn = Box<dyn FnMut(&mut ComputeCx<'_>) -> crate::typed_state::CellValue>;

/// A derivation a build made, waiting for the flush to adopt it: the cell it
/// writes and its body.
pub(crate) struct Derivation {
    pub(crate) cell: StateId,
    pub(crate) eval: DeriveFn,
}

/// Where a derivation's value goes.
enum Body {
    /// Into `node`'s `class` dirtying, the value cached in the slot.
    Node {
        node: NodeId,
        class: DirtyClass,
        eval: EvalFn,
    },
    /// Into `cell`, which caches it.
    Cell { cell: StateId, eval: DeriveFn },
}

/// The boxed body of an [`Effect`]: runs for effect and returns an optional
/// [`Cleanup`] the next restart (or cancellation) runs first.
type EffectFn = Box<dyn FnMut(&mut EffectCx<'_>) -> Option<Cleanup>>;

/// The declared dependencies of an [`Effect`]: reads state, recording each
/// read as a dependency, and says whether the body runs this time.
type WhenFn = Box<dyn FnMut(&mut ComputeCx<'_>) -> bool>;

/// An effect a build registered on the [`NodeStore`](crate::NodeStore), which
/// the flush moves into the [`EffectStore`] and runs for the first time.
pub(crate) struct PendingEffect {
    node: NodeId,
    origin: EffectOrigin,
    /// Its declared dependencies; without them the body's reads are.
    when: Option<WhenFn>,
    body: EffectFn,
}

/// What an effect's mounter names it by, so a report about the effect can
/// point at its source: a view names an effect by its body's behavior chunk.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct EffectOrigin(pub u32);

impl EffectOrigin {
    /// An effect its mounter does not name.
    pub const NONE: Self = Self(u32::MAX);
}

/// An effect a reactive cycle runs through: the node it is mounted on and
/// its origin.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CycleEffect {
    pub node: NodeId,
    pub origin: EffectOrigin,
}

/// The effects registered since the last flush adopted them.
#[derive(Default)]
pub(crate) struct PendingEffects(Vec<PendingEffect>);

impl PendingEffects {
    pub(crate) fn push(
        &mut self,
        node: NodeId,
        origin: EffectOrigin,
        when: impl FnMut(&mut ComputeCx<'_>) -> bool + 'static,
        body: impl FnMut(&mut EffectCx<'_>) -> Option<Cleanup> + 'static,
    ) {
        self.0.push(PendingEffect {
            node,
            origin,
            when: Some(Box::new(when)),
            body: Box::new(body),
        });
    }

    /// [`push`](Self::push) for an effect whose body's reads are its
    /// dependencies.
    pub(crate) fn push_tracked(
        &mut self,
        node: NodeId,
        body: impl FnMut(&mut EffectCx<'_>) -> Option<Cleanup> + 'static,
    ) {
        self.0.push(PendingEffect {
            node,
            origin: EffectOrigin::NONE,
            when: None,
            body: Box::new(body),
        });
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(crate) fn clear(&mut self) {
        self.0.clear();
    }
}

/// The semantic-state projections a build without the projector registry —
/// the parts a view builds inside a node — registers, waiting for the flush
/// to adopt and run them.
#[derive(Default)]
pub(crate) struct PendingProjections(Vec<(NodeId, ProjectFn)>);

impl PendingProjections {
    pub(crate) fn push(&mut self, node: NodeId, project: ProjectFn) {
        self.0.push((node, project));
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(crate) fn clear(&mut self) {
        self.0.clear();
    }
}

/// A pure cached derivation over state.
///
/// The `eval` closure reads state through the [`ComputeCx`] and returns the
/// derived value. It must be pure — no I/O, timers, or native side effects — a
/// contract the read-only context makes hard to break. The store caches the last
/// result and the recorded dependency set.
struct ComputedSlot {
    /// The cached last result of a node derivation. `None` before the first
    /// evaluation.
    value: Option<StateValue>,
    /// The pure derivation body and where its value goes.
    body: Body,
    /// The dependency set recorded at the last evaluation.
    deps: Vec<StateId>,
    generation: u32,
    occupied: bool,
}

/// A side effect with cleanup and dependency-restart lifecycle.
struct EffectSlot {
    /// The node the effect is scoped to; freeing it cancels the effect.
    node: NodeId,
    /// What its mounter names it by.
    origin: EffectOrigin,
    /// The dependency set recorded at the last run.
    deps: Vec<StateId>,
    /// The declared dependencies, when the effect has them: their reads are
    /// the dependency set and they decide whether the body runs. Without
    /// them the body's own reads are.
    when: Option<WhenFn>,
    /// The effect body. Runs for effect and returns an optional cleanup that the
    /// next restart (or the cancellation) runs first.
    body: EffectFn,
    /// The cleanup returned by the most recent run, if any.
    cleanup: Option<Cleanup>,
    /// The tasks the most recent run spawned.
    tasks: Vec<TaskId>,
    /// What the most recent run asked to run with a context when it ends.
    exits: Vec<Exit>,
    /// The neighbours in the owning node's effect chain.
    prev: u32,
    next: u32,
    generation: u32,
    occupied: bool,
    /// Whether the effect waits in the run queue.
    queued: bool,
    /// How long the chain of effects that runs it is: 0 when a write from
    /// outside the effects queued it, else one more than the shortest chain
    /// whose last effect wrote what queued it. A chain reaching
    /// [`EFFECT_CHAIN`] is a cycle.
    chain: u8,
}

/// The store of pure cached derivations, keyed by generational [`ComputedId`].
///
/// Sits beside the [`StateStore`] in the app driver. Values are evaluated lazily
/// on first read and re-evaluated only when a recorded dependency changes; an
/// unchanged re-evaluation marks nothing dirty.
///
/// Waking is driven by a reverse index rather than the dirty bitset, mirroring
/// [`EffectStore`]: [`wake_computed`] looks up the derivations that read a
/// changed [`StateId`] and re-evaluates each, marking its downstream node dirty
/// only when the value changed. The index is `dep_index[state.index()] -> the
/// derivations depending on it`, refreshed for a derivation's dependencies on
/// every [`eval`] so a dependency it stops reading stops waking it.
///
/// [`wake_computed`]: ComputedStore::wake_computed
/// [`eval`]: ComputedStore::eval
#[derive(Default)]
pub struct ComputedStore {
    slots: Vec<ComputedSlot>,
    free: Vec<u32>,
    /// Reverse dependency index, aligned to [`StateStore`] dense indices:
    /// `dep_index[i]` holds every derivation that read the state at dense index
    /// `i` at its last eval.
    dep_index: Vec<Vec<ComputedId>>,
    /// Reused buffer of derivations to re-evaluate this wake, so a wake allocates
    /// nothing on the steady path.
    wake_scratch: Vec<ComputedId>,
    /// Which slots `wake_scratch` holds, by slot index, so gathering dedups in
    /// constant time.
    wake_marks: Vec<bool>,
    /// Reused dependency cursor for the derivation bodies' reads, so an eval
    /// allocates nothing.
    cursor: DepCursor,
    /// How many live derivations write a cell.
    cells_live: usize,
    /// The state store's freed-cell count at the last sweep.
    swept: u64,
}

impl ComputedStore {
    /// How many live derivations read `state` at their last evaluation.
    /// Cold: for an inspector asking about one state.
    pub fn readers_of(&self, state: StateId) -> u32 {
        let Some(deps) = self.dep_index.get(state.index() as usize) else {
            return 0;
        };
        let reads = |c: &&ComputedId| {
            self.slots.get(c.index as usize).is_some_and(|slot| {
                slot.occupied && slot.generation == c.generation && slot.deps.contains(&state)
            })
        };
        deps.iter().filter(reads).count() as u32
    }

    /// A fresh, empty store.
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a derivation that drives `node`'s `class` dirtying. The `eval`
    /// body is stored but not run until [`ComputedStore::eval`]; the returned
    /// [`ComputedId`] is the handle.
    pub fn alloc(
        &mut self,
        node: NodeId,
        class: DirtyClass,
        eval: impl FnMut(&mut ComputeCx<'_>) -> StateValue + 'static,
    ) -> ComputedId {
        self.alloc_body(Body::Node {
            node,
            class,
            eval: Box::new(eval),
        })
    }

    fn alloc_body(&mut self, body: Body) -> ComputedId {
        if let Some(index) = self.free.pop() {
            let slot = &mut self.slots[index as usize];
            debug_assert!(!slot.occupied);
            slot.occupied = true;
            slot.value = None;
            slot.body = body;
            slot.deps.clear();
            ComputedId {
                index,
                generation: slot.generation,
            }
        } else {
            let index = self.slots.len() as u32;
            self.slots.push(ComputedSlot {
                value: None,
                body,
                deps: Vec::new(),
                generation: 0,
                occupied: true,
            });
            ComputedId {
                index,
                generation: 0,
            }
        }
    }

    /// Take on the derivations builds made since the last call, each
    /// evaluated once now: what it read becomes what wakes it, and its cell
    /// takes the value, should a write since its build have moved it.
    /// Returns how many it took.
    pub fn adopt(&mut self, states: &mut StateStore) -> u32 {
        if states.derived.is_empty() {
            return 0;
        }
        let derived = core::mem::take(&mut states.derived);
        let taken = derived.len() as u32;
        for Derivation { cell, eval } in derived {
            if !states.is_live(cell) {
                continue;
            }
            let id = self.alloc_body(Body::Cell { cell, eval });
            self.cells_live += 1;
            self.derive(id, states);
        }
        taken
    }

    /// Re-evaluate derivation `id` into its cell. Returns whether the cell
    /// took a new value. A derivation whose cell is gone is freed.
    fn derive(&mut self, id: ComputedId, states: &mut StateStore) -> bool {
        let cell = match self.slots.get(id.index as usize) {
            Some(ComputedSlot {
                occupied: true,
                generation,
                body: Body::Cell { cell, .. },
                ..
            }) if *generation == id.generation => *cell,
            _ => return false,
        };
        if !states.is_live(cell) {
            self.free(id);
            return false;
        }
        let Body::Cell { eval, .. } = &mut self.slots[id.index as usize].body else {
            return false;
        };
        let cursor = &mut self.cursor;
        cursor.reset();
        let next = {
            let mut cx = ComputeCx::new(&*states, cursor);
            eval(&mut cx)
        };
        let mut cursor = core::mem::take(&mut self.cursor);
        cursor.record_env(states);
        self.refresh_deps(id, cursor.deps());
        self.cursor = cursor;
        let epoch = states.epoch();
        states.write_cell(cell, next);
        states.epoch() != epoch
    }

    /// How many live derivations write a cell.
    pub fn cells_live(&self) -> usize {
        self.cells_live
    }

    /// Free the derivations whose cell is gone, once enough cells were
    /// freed since the last sweep that some may be: a derivation nothing
    /// wakes would otherwise hold its body for good.
    pub fn sweep(&mut self, states: &StateStore) {
        let freed = states.freed_count();
        if self.cells_live == 0 || freed.saturating_sub(self.swept) < self.cells_live as u64 {
            return;
        }
        self.swept = freed;
        for index in 0..self.slots.len() {
            let slot = &self.slots[index];
            if let (true, Body::Cell { cell, .. }) = (slot.occupied, &slot.body)
                && !states.is_live(*cell)
            {
                let id = ComputedId {
                    index: index as u32,
                    generation: slot.generation,
                };
                self.free(id);
            }
        }
    }

    /// Free a derivation, bumping its generation so surviving handles go stale.
    /// Returns whether the id was live.
    pub fn free(&mut self, id: ComputedId) -> bool {
        match self.slots.get(id.index as usize) {
            Some(slot) if slot.occupied && slot.generation == id.generation => {
                // Drop reverse-index entries before the slot dies so a later
                // write to a former dependency cannot name a stale derivation.
                self.deindex(id);
                let slot = &mut self.slots[id.index as usize];
                if matches!(slot.body, Body::Cell { .. }) {
                    self.cells_live -= 1;
                }
                slot.occupied = false;
                slot.generation = slot.generation.wrapping_add(1);
                slot.deps.clear();
                slot.value = None;
                self.free.push(id.index);
                true
            }
            _ => false,
        }
    }

    /// Whether `id` refers to a currently-live derivation.
    #[inline]
    pub fn is_live(&self, id: ComputedId) -> bool {
        matches!(
            self.slots.get(id.index as usize),
            Some(slot) if slot.occupied && slot.generation == id.generation
        )
    }

    /// The cached value of a derivation, if it has been evaluated. `None` for a
    /// stale handle or a never-evaluated cell.
    #[inline]
    pub fn value(&self, id: ComputedId) -> Option<StateValue> {
        let slot = self.slots.get(id.index as usize)?;
        (slot.occupied && slot.generation == id.generation)
            .then_some(slot.value)
            .flatten()
    }

    /// Evaluate a derivation, refreshing its recorded dependency set into the
    /// reverse index that [`wake_computed`] reads.
    ///
    /// Returns whether the result changed from the cached value: `true` on the
    /// first evaluation and on any later one that produced a different value,
    /// `false` when the re-evaluation reproduced the cached result. The caller
    /// marks the downstream node dirty exactly when this returns `true` — an
    /// unchanged derivation propagates nothing (the memo boundary).
    ///
    /// The freshly observed dependencies replace the derivation's prior entries
    /// in the reverse index (deindex → refresh → reindex, matching
    /// [`EffectStore::run`]), so a dependency it stops reading stops waking it
    /// and a newly read one starts.
    ///
    /// [`wake_computed`]: ComputedStore::wake_computed
    pub fn eval(&mut self, id: ComputedId, states: &StateStore) -> bool {
        let Some(slot) = self.slots.get_mut(id.index as usize) else {
            return false;
        };
        if !slot.occupied || slot.generation != id.generation {
            return false;
        }

        let Body::Node { eval, .. } = &mut slot.body else {
            return false;
        };
        let cursor = &mut self.cursor;
        cursor.reset();
        let next = {
            let mut cx = ComputeCx::new(states, cursor);
            eval(&mut cx)
        };
        let cursor = core::mem::take(&mut self.cursor);
        self.refresh_deps(id, cursor.deps());
        self.cursor = cursor;

        let slot = &mut self.slots[id.index as usize];
        let changed = slot.value != Some(next);
        slot.value = Some(next);
        changed
    }

    /// Re-evaluate every derivation that read any of the `changed` states and
    /// mark its downstream node dirty when its value changed — the flush's
    /// computed pass. Each affected derivation re-evaluates once even if several
    /// of its dependencies changed in the same transaction. Returns how many
    /// derivations produced a changed value (and so dirtied their node).
    ///
    /// The memo boundary lives here: [`eval`] returns whether the value changed,
    /// and only then does the node's dirty class get set — an unchanged
    /// derivation touches no node. A re-eval may itself change a derivation's
    /// dependency set (recorded fresh in [`eval`]); the newly gathered set takes
    /// effect for the *next* wake, so a single wake is a fixed pass over the
    /// derivations the current index names — no cascade within one flush.
    ///
    /// [`eval`]: ComputedStore::eval
    pub fn wake_computed(
        &mut self,
        changed: &[StateId],
        states: &mut StateStore,
        nodes: &mut NodeStore,
    ) -> u32 {
        // Gather the affected derivations into the reused scratch, deduplicating
        // so a derivation reading two changed states re-evaluates once.
        self.wake_scratch.clear();
        self.wake_marks.resize(self.slots.len(), false);
        for &state in changed {
            let Some(deps) = self.dep_index.get(state.index() as usize) else {
                continue;
            };
            for &c in deps {
                let at = c.index as usize;
                // An entry an earlier occupant of the state's slot left: the
                // derivation read that state, not this one.
                if self.wake_marks[at] || !self.slots[at].deps.contains(&state) {
                    continue;
                }
                self.wake_marks[at] = true;
                self.wake_scratch.push(c);
            }
        }
        for c in &self.wake_scratch {
            self.wake_marks[c.index as usize] = false;
        }

        // Take the scratch out so `eval` can borrow `self` mutably; put it back
        // (empty) afterward to keep its capacity for the next wake.
        let mut targets = core::mem::take(&mut self.wake_scratch);
        let mut dirtied = 0;
        for &c in &targets {
            if matches!(
                self.slots.get(c.index as usize).map(|slot| &slot.body),
                Some(Body::Cell { .. })
            ) {
                // Its cell's change wakes what reads it in the next round.
                if self.derive(c, states) {
                    dirtied += 1;
                }
                continue;
            }
            // A stale id here means the derivation was freed since indexing;
            // `eval` rejects it, so nothing dirties on a dead derivation.
            if self.eval(c, states)
                && let Some(slot) = self.slots.get(c.index as usize)
                && slot.occupied
                && slot.generation == c.generation
                && let Body::Node { node, class, .. } = slot.body
            {
                let cause = nodes.set_dirty_cause(crate::dirty::DirtyCause::Computed);
                nodes.mark_dirty(node, class);
                nodes.set_dirty_cause(cause);
                dirtied += 1;
            }
        }
        targets.clear();
        self.wake_scratch = targets;
        dirtied
    }

    /// Add `id` to the reverse index for each of its currently recorded
    /// dependencies. Call after refreshing `slot.deps`.
    fn reindex(&mut self, id: ComputedId) {
        let deps = core::mem::take(&mut self.slots[id.index as usize].deps);
        for &dep in &deps {
            let i = dep.index() as usize;
            if i >= self.dep_index.len() {
                self.dep_index.resize_with(i + 1, Vec::new);
            }
            if !self.dep_index[i].contains(&id) {
                self.dep_index[i].push(id);
            }
        }
        self.slots[id.index as usize].deps = deps;
    }

    /// Remove `id` from the reverse index for each of its recorded dependencies.
    /// Leaves `slot.deps` intact (the caller clears it if the derivation dies).
    fn deindex(&mut self, id: ComputedId) {
        let deps = core::mem::take(&mut self.slots[id.index as usize].deps);
        for &dep in &deps {
            if let Some(bucket) = self.dep_index.get_mut(dep.index() as usize) {
                bucket.retain(|&c| c != id);
            }
        }
        self.slots[id.index as usize].deps = deps;
    }

    /// Record `deps` as what derivation `id` read, refreshing its reverse-index
    /// entries only when they differ from those of its last run.
    fn refresh_deps(&mut self, id: ComputedId, deps: &[StateId]) {
        if self.slots[id.index as usize].deps == deps {
            return;
        }
        self.deindex(id);
        let slot = &mut self.slots[id.index as usize];
        slot.deps.clear();
        slot.deps.extend_from_slice(deps);
        self.reindex(id);
    }
}

/// The store of side effects, keyed by generational [`EffectId`].
///
/// Each effect holds the node it is scoped to, its recorded dependency set,
/// its body, and the cleanup its last run returned. A dependency change
/// restarts the effect (cleanup then re-run); freeing the owning node cancels
/// it (cleanup then drop).
///
/// Effects never run inside the state flush. [`adopt`] and [`wake`] only queue
/// them; the frame runs the queue once, after `Submit`, through
/// [`run_queued`]. So a frame presents what its flush derived without waiting
/// on side effects, and an effect's writes land in the next frame's
/// transaction. A value the same frame must show is a `Computed`, never an
/// effect.
///
/// Waking is driven by a reverse index rather than the dirty bitset: [`wake`]
/// looks up the effects that read a changed [`StateId`]. The index is
/// `dep_index[state.index()] -> the effects depending on it`, rebuilt for an
/// effect's dependencies on every run so a dependency an effect stops reading
/// stops waking it. A second index chains each node's effects, so unmounting a
/// node cancels its effects without a scan.
///
/// [`adopt`]: EffectStore::adopt
/// [`wake`]: EffectStore::wake
/// [`run_queued`]: EffectStore::run_queued
#[derive(Default)]
pub struct EffectStore {
    slots: Vec<EffectSlot>,
    free: Vec<u32>,
    /// How many slots are occupied: zero lets a node free skip the lookup.
    live: u32,
    /// Reverse dependency index, aligned to [`StateStore`] dense indices:
    /// `dep_index[i]` holds every effect that read the state at dense index `i`
    /// on its last run.
    dep_index: Vec<Vec<EffectId>>,
    /// Head of each node's effect chain, by node slot index; [`NO_EFFECT`]
    /// when the node owns none.
    node_head: Vec<u32>,
    /// The effects to run after `Submit`, in the order they were queued, each
    /// once. A stale id (cancelled since) is skipped.
    queue: Vec<EffectId>,
    /// The queue being run, kept to reuse its capacity.
    running: Vec<EffectId>,
    /// The dense indices of the cells this frame's effects wrote, with the
    /// chain each writer ran at; and, sorted by cell with each cell's
    /// shortest chain, those last frame's wrote: a wake by one of the latter
    /// continues its chain.
    writes: Vec<u32>,
    write_chains: Vec<u8>,
    last_writes: Vec<(u32, u8)>,
    /// The effects the last run cut as a cycle, and the cells effects wrote
    /// that woke them.
    cycles: Vec<CycleEffect>,
    cycle_cells: Vec<StateId>,
    /// The tasks effect bodies spawned and cancelled, for the node store.
    tasks: TaskOps,
    /// Reused dependency cursor for the effects' reads, so a run allocates
    /// nothing for it.
    cursor: DepCursor,
    /// Whether this store stands in for the window's during a build that
    /// reached no effect store: it holds no effects, and the nodes freed
    /// through it are kept in `orphans` for the window's store to cancel.
    stands_in: bool,
    /// The nodes freed through a stand-in store, whose effects the window's
    /// store has not cancelled yet.
    orphans: Vec<NodeId>,
    /// The exits of effects gone, with the node each was scoped to, to run
    /// with a context in the next run.
    gone_exits: Vec<(NodeId, Exit)>,
    /// The effects whose gate asked to be asked again next frame.
    retry: Vec<EffectId>,
}

/// The end of a node's effect chain.
const NO_EFFECT: u32 = u32::MAX;

/// The shortest chain that wrote the cell at dense index `cell` in `writes`,
/// sorted by cell, if effects wrote it.
#[inline]
fn last_chain(writes: &[(u32, u8)], cell: u32) -> Option<u8> {
    writes
        .binary_search_by_key(&cell, |w| w.0)
        .ok()
        .map(|i| writes[i].1)
}

/// How long a chain of effects, each woken a frame after the one before wrote
/// what it reads, may grow before its last is cut as a cycle: the same bound
/// one frame's flush has.
const EFFECT_CHAIN: u8 = crate::flush::SETTLE_ROUNDS as u8;

impl EffectStore {
    /// How many live effects read `state` at their last run. Cold: for an
    /// inspector asking about one state.
    pub fn readers_of(&self, state: StateId) -> u32 {
        let Some(deps) = self.dep_index.get(state.index() as usize) else {
            return 0;
        };
        let reads =
            |e: &&EffectId| self.is_live(**e) && self.slots[e.index as usize].deps.contains(&state);
        deps.iter().filter(reads).count() as u32
    }

    /// A fresh, empty store.
    pub fn new() -> Self {
        Self::default()
    }

    /// A store standing in for the window's where a build reaches none: a
    /// node freed through it keeps its effects until
    /// [`take_orphans`](Self::take_orphans) hands it to the window's.
    pub(crate) fn stand_in() -> Self {
        Self {
            stands_in: true,
            ..Self::default()
        }
    }

    /// The nodes freed through this stand-in store.
    pub(crate) fn take_orphans(&mut self) -> Vec<NodeId> {
        core::mem::take(&mut self.orphans)
    }

    /// Cancels the effects of the nodes a build freed through a stand-in
    /// store ([`NodeStore::orphan_effects`](crate::NodeStore)), each running
    /// its cleanup, before anything else runs or is added. Returns how many
    /// it cancelled.
    pub fn cancel_orphans(&mut self, store: &mut crate::NodeStore) -> u32 {
        let Some(orphans) = store.take_effect_orphans() else {
            return 0;
        };
        orphans
            .into_iter()
            .map(|node| self.cancel_for_node(node))
            .sum()
    }

    /// Register an effect scoped to `node`. The `body` is stored but not run
    /// until it is queued and the queue runs, or [`EffectStore::run`].
    pub fn alloc(
        &mut self,
        node: NodeId,
        body: impl FnMut(&mut EffectCx<'_>) -> Option<Cleanup> + 'static,
    ) -> EffectId {
        self.insert(node, EffectOrigin::NONE, None, Box::new(body))
    }

    /// Register an effect scoped to `node` whose dependencies `when` declares:
    /// the states `when` reads are the dependency set, and a run whose `when`
    /// returns `false` leaves the effect as it was — no cleanup, no body. The
    /// body's own reads record nothing. Not run until it is queued and the
    /// queue runs, or [`EffectStore::run`].
    pub fn alloc_when(
        &mut self,
        node: NodeId,
        when: impl FnMut(&mut ComputeCx<'_>) -> bool + 'static,
        body: impl FnMut(&mut EffectCx<'_>) -> Option<Cleanup> + 'static,
    ) -> EffectId {
        self.insert(
            node,
            EffectOrigin::NONE,
            Some(Box::new(when)),
            Box::new(body),
        )
    }

    /// Moves the effects registered on `store` since the last call into the
    /// store and queues each for its first run, in registration order; an
    /// effect whose node was freed meanwhile is dropped. Then queues the
    /// effects of the nodes [`NodeStore::wake_effects`](crate::NodeStore)
    /// named. Returns how many it queued.
    pub fn adopt(&mut self, store: &mut crate::NodeStore) -> u32 {
        // Effects of nodes freed where no store reached go before any added:
        // a new node may reuse a freed node's slot.
        self.cancel_orphans(store);
        let pending = std::mem::take(&mut store.pending_effects_mut().0);
        let mut queued = 0;
        for effect in pending {
            if !store.arena().is_live(effect.node) {
                continue;
            }
            let id = self.insert(effect.node, effect.origin, effect.when, effect.body);
            if self.enqueue(id, 0) {
                queued += 1;
            }
        }
        for node in store.take_effect_wakes() {
            queued += self.wake_node(node);
        }
        queued
    }

    /// Queues every live effect scoped to `node`, at the start of a chain.
    /// Returns how many it newly queued.
    fn wake_node(&mut self, node: NodeId) -> u32 {
        let Some(&head) = self.node_head.get(node.index() as usize) else {
            return 0;
        };
        let mut queued = 0;
        let mut cursor = head;
        while cursor != NO_EFFECT {
            let slot = &self.slots[cursor as usize];
            let next = slot.next;
            if slot.node == node {
                let id = EffectId {
                    index: cursor,
                    generation: slot.generation,
                };
                if self.enqueue(id, 0) {
                    queued += 1;
                }
            }
            cursor = next;
        }
        queued
    }

    fn insert(
        &mut self,
        node: NodeId,
        origin: EffectOrigin,
        when: Option<WhenFn>,
        body: EffectFn,
    ) -> EffectId {
        let n = node.index() as usize;
        if n >= self.node_head.len() {
            self.node_head.resize(n + 1, NO_EFFECT);
        }
        let next = self.node_head[n];
        let id = if let Some(index) = self.free.pop() {
            let slot = &mut self.slots[index as usize];
            debug_assert!(!slot.occupied);
            debug_assert!(slot.cleanup.is_none(), "freed effect kept a cleanup");
            slot.occupied = true;
            slot.queued = false;
            slot.chain = 0;
            slot.node = node;
            slot.origin = origin;
            slot.deps.clear();
            slot.when = when;
            slot.body = body;
            slot.cleanup = None;
            slot.tasks.clear();
            slot.exits.clear();
            slot.prev = NO_EFFECT;
            slot.next = next;
            EffectId {
                index,
                generation: slot.generation,
            }
        } else {
            let index = self.slots.len() as u32;
            self.slots.push(EffectSlot {
                node,
                origin,
                deps: Vec::new(),
                when,
                body,
                cleanup: None,
                tasks: Vec::new(),
                exits: Vec::new(),
                prev: NO_EFFECT,
                next,
                generation: 0,
                occupied: true,
                queued: false,
                chain: 0,
            });
            EffectId {
                index,
                generation: 0,
            }
        };
        if next != NO_EFFECT {
            self.slots[next as usize].prev = id.index;
        }
        self.node_head[n] = id.index;
        self.live += 1;
        id
    }

    /// Whether `id` refers to a currently-live effect.
    #[inline]
    pub fn is_live(&self, id: EffectId) -> bool {
        matches!(
            self.slots.get(id.index as usize),
            Some(slot) if slot.occupied && slot.generation == id.generation
        )
    }

    /// Whether an effect waits to run.
    #[inline]
    pub fn has_queued(&self) -> bool {
        !self.queue.is_empty() || !self.gone_exits.is_empty() || !self.tasks.is_empty()
    }

    /// Queue a live effect to run after `Submit`, once however often it is
    /// queued before the queue runs, at the shortest `chain` that queued it.
    /// Returns whether it was newly queued.
    fn enqueue(&mut self, id: EffectId, chain: u8) -> bool {
        let slot = &mut self.slots[id.index as usize];
        if !slot.occupied || slot.generation != id.generation {
            return false;
        }
        if slot.queued {
            slot.chain = slot.chain.min(chain);
            return false;
        }
        slot.queued = true;
        slot.chain = chain;
        self.queue.push(id);
        true
    }

    /// Moves the effects the last [`run_queued`] cut as a cycle onto
    /// `effects`, and the cells effects wrote that woke them onto `cells`.
    ///
    /// [`run_queued`]: Self::run_queued
    pub fn take_cycles(&mut self, effects: &mut Vec<CycleEffect>, cells: &mut Vec<StateId>) {
        effects.append(&mut self.cycles);
        cells.append(&mut self.cycle_cells);
    }

    /// Run every queued effect once, in queue order — the frame's `RunEffects`
    /// phase. What a body writes stays pending for the next frame's flush; an
    /// effect a run wakes is not run again here. Returns how many ran.
    ///
    /// An effect at the end of a chain of [`EFFECT_CHAIN`] effects, each
    /// woken a frame after the one before wrote what it reads, is a cycle
    /// across frames: it is skipped, and its node waits in
    /// [`take_cycles`](Self::take_cycles). A pipeline a handler drives every
    /// frame is no cycle however long it runs: its chain starts again at the
    /// handler's write.
    pub fn run_queued(&mut self, states: &mut StateStore) -> u32 {
        self.run_gone_exits(states);
        if self.queue.is_empty() {
            self.requeue_retries();
            self.settle_writes();
            return 0;
        }
        let mut running = core::mem::take(&mut self.running);
        core::mem::swap(&mut running, &mut self.queue);
        let mut ran = 0;
        for &id in &running {
            let Some(slot) = self.slots.get_mut(id.index as usize) else {
                continue;
            };
            if slot.generation != id.generation || !slot.occupied {
                continue;
            }
            slot.queued = false;
            if slot.chain >= EFFECT_CHAIN {
                slot.chain = 0;
                let effect = CycleEffect {
                    node: slot.node,
                    origin: slot.origin,
                };
                if !self.cycles.contains(&effect) {
                    self.cycles.push(effect);
                }
                for &dep in &slot.deps {
                    if last_chain(&self.last_writes, dep.index()).is_some()
                        && !self.cycle_cells.contains(&dep)
                    {
                        self.cycle_cells.push(dep);
                    }
                }
                continue;
            }
            if self.run(id, states) {
                ran += 1;
            }
        }
        running.clear();
        self.running = running;
        self.requeue_retries();
        self.settle_writes();
        ran
    }

    /// Runs the exits of the effects gone since the last run, each with a
    /// context scoped to the node it was.
    fn run_gone_exits(&mut self, states: &mut StateStore) {
        if self.gone_exits.is_empty() {
            return;
        }
        let mut cursor = DepCursor::new();
        let (mut spawned, mut exits) = (Vec::new(), Vec::new());
        for (node, exit) in core::mem::take(&mut self.gone_exits) {
            exit(&mut EffectCx {
                states,
                cursor: &mut cursor,
                tasks: &mut self.tasks,
                written: &mut self.writes,
                node,
                spawned: &mut spawned,
                exits: &mut exits,
            });
        }
        self.write_chains.resize(self.writes.len(), 0);
    }

    /// Queues for the next run the effects whose gate could not look in
    /// this one.
    fn requeue_retries(&mut self) {
        for id in core::mem::take(&mut self.retry) {
            self.enqueue(id, 0);
        }
    }

    /// Makes this frame's writes last frame's: each cell once, at the
    /// shortest chain that wrote it.
    fn settle_writes(&mut self) {
        debug_assert_eq!(self.writes.len(), self.write_chains.len());
        self.last_writes.clear();
        self.last_writes
            .extend(self.writes.drain(..).zip(self.write_chains.drain(..)));
        self.last_writes.sort_unstable();
        self.last_writes.dedup_by_key(|w| w.0);
    }

    /// Run (or re-run) an effect now: run any prior cleanup first, then the
    /// body, recording its dependency set into the reverse index that [`wake`]
    /// reads.
    ///
    /// This is both the first run and the dependency restart — a restart is just
    /// "cleanup then run again". The recorded dependencies replace the effect's
    /// prior entries in the reverse index, so a dependency the body stops reading
    /// stops waking it and a newly read one starts.
    ///
    /// [`wake`]: EffectStore::wake
    pub fn run(&mut self, id: EffectId, states: &mut StateStore) -> bool {
        let Some(slot) = self.slots.get_mut(id.index as usize) else {
            return false;
        };
        if !slot.occupied || slot.generation != id.generation {
            return false;
        }

        let mut cursor = core::mem::take(&mut self.cursor);
        cursor.reset();
        let slot = &mut self.slots[id.index as usize];
        let go = match &mut slot.when {
            Some(when) => when(&mut ComputeCx::new(states, &mut cursor)),
            None => true,
        };
        if core::mem::take(&mut cursor.retry) {
            // The gate could not look now: it is asked again next frame, its
            // dependencies as they were.
            self.cursor = cursor;
            if !self.retry.contains(&id) {
                self.retry.push(id);
            }
            return false;
        }
        if go {
            // Dependency restart: the prior run's cleanup runs before the re-run,
            // its tasks are cancelled and its exits run.
            if let Some(cleanup) = slot.cleanup.take() {
                cleanup();
            }
            self.tasks.cancels.append(&mut slot.tasks);
            let node = slot.node;
            let mut untracked = DepCursor::new();
            let (mut spawned, mut exits) = (Vec::new(), Vec::new());
            for exit in core::mem::take(&mut slot.exits) {
                exit(&mut EffectCx {
                    states,
                    cursor: &mut untracked,
                    tasks: &mut self.tasks,
                    written: &mut self.writes,
                    node,
                    spawned: &mut spawned,
                    exits: &mut exits,
                });
            }
            spawned.clear();
            exits.clear();
            // Declared dependencies stand; the body's reads record nothing.
            let cursor = if slot.when.is_some() {
                &mut untracked
            } else {
                &mut cursor
            };
            let mut cx = EffectCx {
                states,
                cursor,
                tasks: &mut self.tasks,
                written: &mut self.writes,
                node,
                spawned: &mut spawned,
                exits: &mut exits,
            };
            let next_cleanup = (slot.body)(&mut cx);
            let slot = &mut self.slots[id.index as usize];
            slot.cleanup = next_cleanup;
            slot.tasks = spawned;
            slot.exits = exits;
            self.write_chains.resize(self.writes.len(), slot.chain);
        }

        self.refresh_deps(id, cursor.deps());
        self.cursor = cursor;
        true
    }

    /// Takes the task spawns and cancellations effect bodies recorded.
    pub fn take_task_ops(&mut self) -> TaskOps {
        std::mem::take(&mut self.tasks)
    }

    /// Queue every effect that read any of the `changed` states — the flush's
    /// effect pass. Each affected effect is queued once even if several of its
    /// dependencies changed, or several flush rounds woke it. Returns how many
    /// it newly queued.
    pub fn wake(&mut self, changed: &[StateId]) -> u32 {
        let mut queued = 0;
        for &state in changed {
            let Some(deps) = self.dep_index.get(state.index() as usize) else {
                continue;
            };
            let chain =
                last_chain(&self.last_writes, state.index()).map_or(0, |c| c.saturating_add(1));
            for i in 0..deps.len() {
                let id = self.dep_index[state.index() as usize][i];
                // An entry an earlier occupant of the state's slot left: the
                // effect read that state, not this one.
                if !self.slots[id.index as usize].deps.contains(&state) {
                    continue;
                }
                if self.enqueue(id, chain) {
                    queued += 1;
                }
            }
        }
        queued
    }

    /// Appends to `out` the effects a change of `changed` would run again, once each in first-woken order, running none of them.
    pub fn woken_by(&self, changed: &[StateId], out: &mut Vec<CycleEffect>) {
        for &state in changed {
            let Some(deps) = self.dep_index.get(state.index() as usize) else {
                continue;
            };
            for eff in deps {
                let Some(slot) = self.slots.get(eff.index as usize) else {
                    continue;
                };
                let effect = CycleEffect {
                    node: slot.node,
                    origin: slot.origin,
                };
                if slot.occupied
                    && slot.generation == eff.generation
                    && slot.deps.contains(&state)
                    && !out.contains(&effect)
                {
                    out.push(effect);
                }
            }
        }
    }

    /// Cancel an effect: run its pending cleanup, drop its index entries, and
    /// free the slot. Returns whether the id was live. Idempotent for a stale
    /// handle.
    pub fn cancel(&mut self, id: EffectId) -> bool {
        if !self.is_live(id) {
            return false;
        }
        self.release(id);
        true
    }

    /// Cancel every effect scoped to `node`, running each pending cleanup — the
    /// unmount path. Called when a node is freed so its effects release their
    /// resources deterministically. Walks the node's own chain, so its cost is
    /// the node's effect count. Returns how many effects were cancelled.
    pub fn cancel_for_node(&mut self, node: NodeId) -> u32 {
        if self.stands_in {
            self.orphans.push(node);
            return 0;
        }
        if self.live == 0 {
            return 0;
        }
        let Some(&head) = self.node_head.get(node.index() as usize) else {
            return 0;
        };
        let mut cancelled = 0;
        let mut cursor = head;
        while cursor != NO_EFFECT {
            let slot = &self.slots[cursor as usize];
            let next = slot.next;
            // A chain holds the effects of the node now in this slot, and
            // until they are cancelled those of a node freed through a
            // stand-in store before it: only `node`'s go.
            if slot.node == node {
                let id = EffectId {
                    index: cursor,
                    generation: slot.generation,
                };
                self.release(id);
                cancelled += 1;
            }
            cursor = next;
        }
        cancelled
    }

    /// Cancel *every* live effect, running each pending cleanup — the
    /// whole-store teardown path. A window owns exactly one node tree's effects
    /// in its own [`EffectStore`], so dropping that window closes them all
    /// through here, releasing their resources deterministically before the
    /// store is discarded. Returns how many effects were cancelled.
    pub fn cancel_all(&mut self) -> u32 {
        let mut cancelled = 0;
        for index in 0..self.slots.len() {
            if !self.slots[index].occupied {
                continue;
            }
            let id = EffectId {
                index: index as u32,
                generation: self.slots[index].generation,
            };
            self.release(id);
            cancelled += 1;
        }
        self.queue.clear();
        cancelled
    }

    /// Run a live effect's cleanup, unlink it from both indexes and free its
    /// slot. A queue entry for it goes stale with the generation bump.
    fn release(&mut self, id: EffectId) {
        let slot = &mut self.slots[id.index as usize];
        if let Some(cleanup) = slot.cleanup.take() {
            cleanup();
        }
        self.tasks.cancels.append(&mut slot.tasks);
        let node = slot.node;
        self.gone_exits
            .extend(slot.exits.drain(..).map(|exit| (node, exit)));
        self.deindex(id);
        let EffectSlot {
            node, prev, next, ..
        } = self.slots[id.index as usize];
        if prev == NO_EFFECT {
            self.node_head[node.index() as usize] = next;
        } else {
            self.slots[prev as usize].next = next;
        }
        if next != NO_EFFECT {
            self.slots[next as usize].prev = prev;
        }
        let slot = &mut self.slots[id.index as usize];
        slot.occupied = false;
        slot.queued = false;
        slot.chain = 0;
        slot.generation = slot.generation.wrapping_add(1);
        slot.deps.clear();
        slot.prev = NO_EFFECT;
        slot.next = NO_EFFECT;
        self.free.push(id.index);
        self.live -= 1;
    }

    /// Add `id` to the reverse index for each of its currently recorded
    /// dependencies. Call after refreshing `slot.deps`.
    fn reindex(&mut self, id: EffectId) {
        let deps = core::mem::take(&mut self.slots[id.index as usize].deps);
        for &dep in &deps {
            let i = dep.index() as usize;
            if i >= self.dep_index.len() {
                self.dep_index.resize_with(i + 1, Vec::new);
            }
            if !self.dep_index[i].contains(&id) {
                self.dep_index[i].push(id);
            }
        }
        self.slots[id.index as usize].deps = deps;
    }

    /// Remove `id` from the reverse index for each of its recorded dependencies.
    /// Leaves `slot.deps` intact (the caller clears it if the effect is dying).
    fn deindex(&mut self, id: EffectId) {
        let deps = core::mem::take(&mut self.slots[id.index as usize].deps);
        for &dep in &deps {
            if let Some(bucket) = self.dep_index.get_mut(dep.index() as usize) {
                bucket.retain(|&e| e != id);
            }
        }
        self.slots[id.index as usize].deps = deps;
    }

    /// Record `deps` as what effect `id` read, refreshing its reverse-index
    /// entries only when they differ from those of its last run.
    fn refresh_deps(&mut self, id: EffectId, deps: &[StateId]) {
        if self.slots[id.index as usize].deps == deps {
            return;
        }
        self.deindex(id);
        let slot = &mut self.slots[id.index as usize];
        slot.deps.clear();
        slot.deps.extend_from_slice(deps);
        self.reindex(id);
    }
}

/// The boxed body of a semantic-state projection: reads the control's reactive
/// cell(s) through the read-only context and returns the live accessibility
/// state to write into the node's side column. `FnMut` so a body may own mutable
/// scratch, but its reads are pure with respect to the store (the same read-only
/// [`ComputeCx`] a [`Computed`] uses — no `set`).
type ProjectFn = Box<dyn FnMut(&mut ComputeCx<'_>) -> SemanticState>;

/// One semantic-state projection: derives a node's live accessibility state from
/// its control's reactive cell(s). Structurally a [`Computed`] whose downstream
/// effect is *writing a node column* (`set_semantic_state`) rather than marking a
/// dirty class — so it lives apart from [`ComputedStore`], whose slot caches a
/// [`StateValue`] and whose contract is pure derivation to a dirty class. The
/// projection carries no value cache: its output lands in the
/// node's [`SemanticState`](crate::semantics::SemanticState) column, and
/// `set_semantic_state` marks `SEMANTICS`, so the memo boundary is "only the
/// cells in this frame's `changed` set wake it" — an unchanged frame projects
/// nothing.
struct ProjectSlot {
    /// The node whose `semantic_state` column this projection writes.
    node: NodeId,
    /// The dependency set recorded at the last projection.
    deps: Vec<StateId>,
    /// The pure projection body.
    project: ProjectFn,
    generation: u32,
    occupied: bool,
    /// The next slot of a projection on a node at the same node index,
    /// [`NO_SLOT`] for none.
    next: u32,
}

/// No projection slot.
const NO_SLOT: u32 = u32::MAX;

/// The store of semantic-state projections, keyed by generational [`ProjectId`].
///
/// This is the parallel binding that keeps the semantics derive pass single-layer:
/// a control's reactive cell drives a projection here that,
/// in the flush phase where both the [`StateStore`] and [`NodeStore`] are live,
/// reads the cell value and writes the node's `semantic_state` column via
/// [`NodeStore::set_semantic_state`]. The semantics derive pass then reads only
/// that node column (`&self`), never the state store — mirroring the `focused`
/// slot (live state reaches semantics through a node column, not a cross-layer
/// read).
///
/// Waking is driven by a reverse index, exactly like [`ComputedStore`] and
/// [`EffectStore`]: [`wake`](SemanticProjector::wake) looks up the projections
/// that read a changed [`StateId`] and re-runs each. The index is
/// `dep_index[state.index()] -> the projections depending on it`, refreshed for a
/// projection's dependencies on every run.
#[derive(Default)]
pub struct SemanticProjector {
    slots: Vec<ProjectSlot>,
    free: Vec<u32>,
    /// Reverse dependency index, aligned to [`StateStore`] dense indices:
    /// `dep_index[i]` holds every projection that read the state at dense index
    /// `i` at its last run.
    dep_index: Vec<Vec<ProjectId>>,
    /// Reused buffer of projections to re-run this wake, so a wake allocates
    /// nothing on the steady path.
    wake_scratch: Vec<ProjectId>,
    /// Which slots `wake_scratch` holds, by slot index, so gathering dedups in
    /// constant time.
    wake_marks: Vec<bool>,
    /// Reused dependency cursor for the projection body's reads. Held here (rather
    /// than freshly constructed per `project`) so its backing `Vec` keeps its
    /// capacity across projections and wakes — the last piece that makes a
    /// steady-state wake allocate nothing.
    cursor: DepCursor,
    /// The first slot of a projection on a node at each node index,
    /// [`NO_SLOT`] for none; the rest follow [`ProjectSlot::next`].
    by_node: Vec<u32>,
    /// The nodes [`sweep`](Self::sweep) takes from the store, reused.
    freed_scratch: Vec<NodeId>,
}

/// A compact generational handle to a stored semantic-state projection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ProjectId {
    index: u32,
    generation: u32,
}

impl ProjectId {
    /// The dense slot index.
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

impl SemanticProjector {
    /// A fresh, empty store.
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a projection that writes `node`'s live semantic state, in
    /// place of the one it had: each writes the whole state, so a node has
    /// one, and a part built again binds without piling them up. The
    /// `project` body is stored but not run until [`project`](Self::project); the
    /// returned [`ProjectId`] is the handle.
    pub fn alloc(
        &mut self,
        node: NodeId,
        project: impl FnMut(&mut ComputeCx<'_>) -> SemanticState + 'static,
    ) -> ProjectId {
        self.free_for_node(node);
        let project: ProjectFn = Box::new(project);
        let at = node.index() as usize;
        if at >= self.by_node.len() {
            self.by_node.resize(at + 1, NO_SLOT);
        }
        let next = self.by_node[at];
        let id = if let Some(index) = self.free.pop() {
            let slot = &mut self.slots[index as usize];
            debug_assert!(!slot.occupied);
            slot.occupied = true;
            slot.node = node;
            slot.deps.clear();
            slot.project = project;
            slot.next = next;
            ProjectId {
                index,
                generation: slot.generation,
            }
        } else {
            let index = self.slots.len() as u32;
            self.slots.push(ProjectSlot {
                node,
                deps: Vec::new(),
                project,
                generation: 0,
                occupied: true,
                next,
            });
            ProjectId {
                index,
                generation: 0,
            }
        };
        self.by_node[at] = id.index;
        id
    }

    /// Moves the projections registered on `store` since the last call into
    /// the registry and runs each once, so its node carries its live state;
    /// one whose node was freed meanwhile is dropped. Returns how many ran.
    pub fn adopt(&mut self, states: &StateStore, store: &mut crate::NodeStore) -> u32 {
        let pending = std::mem::take(&mut store.pending_projections_mut().0);
        let mut ran = 0;
        for (node, project) in pending {
            if !store.arena().is_live(node) {
                continue;
            }
            let id = self.alloc(node, project);
            if self.project(id, states, store) {
                ran += 1;
            }
        }
        ran
    }

    /// Whether `id` refers to a currently-live projection.
    #[inline]
    pub fn is_live(&self, id: ProjectId) -> bool {
        matches!(
            self.slots.get(id.index as usize),
            Some(slot) if slot.occupied && slot.generation == id.generation
        )
    }

    /// Run (or re-run) a projection: evaluate its body against `states` and write
    /// the result into `node`'s `semantic_state` column, recording its dependency
    /// set into the reverse index that [`wake`](Self::wake) reads.
    ///
    /// This is both the initial projection (a control's first frame carries its
    /// live state) and the dependency restart. The recorded dependencies replace
    /// the projection's prior entries in the reverse index, so a dependency the
    /// body stops reading stops waking it and a newly read one starts. Returns
    /// whether the projection ran (a live id).
    pub fn project(&mut self, id: ProjectId, states: &StateStore, nodes: &mut NodeStore) -> bool {
        let Some(slot) = self.slots.get_mut(id.index as usize) else {
            return false;
        };
        if !slot.occupied || slot.generation != id.generation {
            return false;
        }
        // A projection outlives no node: one whose node was freed goes.
        if !nodes.arena().is_live(slot.node) {
            self.free(id);
            return false;
        }

        // Reuse the projector's cursor so the body's dependency reads recycle a
        // buffer instead of allocating a fresh `Vec` per projection. Take it out
        // so `project` can borrow `slot` mutably; put it back afterward.
        let mut cursor = core::mem::take(&mut self.cursor);
        cursor.reset();
        let slot = &mut self.slots[id.index as usize];
        let state = {
            let mut cx = ComputeCx::new(states, &mut cursor);
            (slot.project)(&mut cx)
        };
        let node = slot.node;
        nodes.set_semantic_state(node, state);

        self.refresh_deps(id, cursor.deps());
        self.cursor = cursor;
        true
    }

    /// Re-run every projection that read any of the `changed` states, writing each
    /// affected node's `semantic_state` column — the flush's semantic-projection
    /// pass. Each affected projection re-runs once even if several of its
    /// dependencies changed in the same transaction. Returns how many projections
    /// ran (and so touched a node column).
    pub fn wake(&mut self, changed: &[StateId], states: &StateStore, nodes: &mut NodeStore) -> u32 {
        // Gather the affected projections into the reused scratch, deduplicating
        // so a projection reading two changed states re-runs once.
        self.wake_scratch.clear();
        self.wake_marks.resize(self.slots.len(), false);
        for &state in changed {
            let Some(deps) = self.dep_index.get(state.index() as usize) else {
                continue;
            };
            for &p in deps {
                let at = p.index as usize;
                // An entry an earlier occupant of the state's slot left.
                if self.wake_marks[at] || !self.slots[at].deps.contains(&state) {
                    continue;
                }
                self.wake_marks[at] = true;
                self.wake_scratch.push(p);
            }
        }
        for p in &self.wake_scratch {
            self.wake_marks[p.index as usize] = false;
        }

        // Take the scratch out so `project` can borrow `self` mutably; put it back
        // (empty) afterward to keep its capacity for the next wake.
        let mut targets = core::mem::take(&mut self.wake_scratch);
        let mut ran = 0;
        for &p in &targets {
            if self.project(p, states, nodes) {
                ran += 1;
            }
        }
        targets.clear();
        self.wake_scratch = targets;
        ran
    }

    /// Free a projection, bumping its generation so surviving handles go stale.
    /// Returns whether the id was live.
    pub fn free(&mut self, id: ProjectId) -> bool {
        match self.slots.get(id.index as usize) {
            Some(slot) if slot.occupied && slot.generation == id.generation => {
                self.deindex(id);
                self.unlink(id.index);
                let slot = &mut self.slots[id.index as usize];
                slot.occupied = false;
                slot.generation = slot.generation.wrapping_add(1);
                slot.deps.clear();
                // What the body holds goes now, not when the slot is reused.
                slot.project = Box::new(|_| SemanticState::default());
                self.free.push(id.index);
                true
            }
            _ => false,
        }
    }

    /// Free the projections of the nodes `nodes` freed since the last sweep
    /// that carried a semantic state: one whose cells went with its node is
    /// never woken again to find out. Each freed node finds its projections
    /// through the slots kept for its node index, so a sweep costs the nodes
    /// freed, not the projections kept.
    pub fn sweep(&mut self, nodes: &mut NodeStore) {
        let mut freed = std::mem::take(&mut self.freed_scratch);
        nodes.take_freed_stated(&mut freed);
        for &node in &freed {
            self.free_for_node(node);
        }
        freed.clear();
        self.freed_scratch = freed;
    }

    /// Free every projection scoped to `node` — the node-teardown path, mirroring
    /// [`EffectStore::cancel_for_node`]. Returns how many projections were freed.
    pub fn free_for_node(&mut self, node: NodeId) -> u32 {
        let mut freed = 0;
        let mut at = self
            .by_node
            .get(node.index() as usize)
            .copied()
            .unwrap_or(NO_SLOT);
        while at != NO_SLOT {
            let slot = &self.slots[at as usize];
            let next = slot.next;
            if slot.node == node {
                let id = ProjectId {
                    index: at,
                    generation: slot.generation,
                };
                self.free(id);
                freed += 1;
            }
            at = next;
        }
        freed
    }

    /// Takes slot `index` out of the slots kept for its node index.
    fn unlink(&mut self, index: u32) {
        let slot = &self.slots[index as usize];
        let (node, next) = (slot.node.index() as usize, slot.next);
        let Some(&head) = self.by_node.get(node) else {
            return;
        };
        if head == index {
            self.by_node[node] = next;
            return;
        }
        let mut at = head;
        while at != NO_SLOT {
            let follow = self.slots[at as usize].next;
            if follow == index {
                self.slots[at as usize].next = next;
                return;
            }
            at = follow;
        }
    }

    /// Add `id` to the reverse index for each of its currently recorded
    /// dependencies. Call after refreshing `slot.deps`.
    fn reindex(&mut self, id: ProjectId) {
        let deps = core::mem::take(&mut self.slots[id.index as usize].deps);
        for &dep in &deps {
            let i = dep.index() as usize;
            if i >= self.dep_index.len() {
                self.dep_index.resize_with(i + 1, Vec::new);
            }
            if !self.dep_index[i].contains(&id) {
                self.dep_index[i].push(id);
            }
        }
        self.slots[id.index as usize].deps = deps;
    }

    /// Remove `id` from the reverse index for each of its recorded dependencies.
    /// Leaves `slot.deps` intact (the caller clears it if the projection is dying).
    fn deindex(&mut self, id: ProjectId) {
        let deps = core::mem::take(&mut self.slots[id.index as usize].deps);
        for &dep in &deps {
            if let Some(bucket) = self.dep_index.get_mut(dep.index() as usize) {
                bucket.retain(|&p| p != id);
            }
        }
        self.slots[id.index as usize].deps = deps;
    }

    /// Record `deps` as what projection `id` read, refreshing its reverse-index
    /// entries only when they differ from those of its last run.
    fn refresh_deps(&mut self, id: ProjectId, deps: &[StateId]) {
        if self.slots[id.index as usize].deps == deps {
            return;
        }
        self.deindex(id);
        let slot = &mut self.slots[id.index as usize];
        slot.deps.clear();
        slot.deps.extend_from_slice(deps);
        self.reindex(id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::component::{BuildCx, LeafStyle};
    use crate::node::NodeArena;
    use std::cell::RefCell;
    use std::rc::Rc;

    fn state(store: &mut StateStore, v: StateValue) -> StateId {
        store.alloc(v)
    }
    fn node(arena: &mut NodeArena) -> NodeId {
        arena.alloc()
    }
    /// Queue the effects `changed` wakes and run the queue, as a frame's flush
    /// and `RunEffects` phase do; how many ran.
    fn wake_run(effects: &mut EffectStore, changed: &[StateId], states: &mut StateStore) -> u32 {
        effects.wake(changed);
        effects.run_queued(states)
    }

    /// Build a single leaf into `store` and return its id — a real
    /// `NodeStore`-resident node so `mark_dirty`/`dirty` have somewhere to land
    /// (a bare `NodeArena` id has no SoA row).
    fn sink_node(store: &mut NodeStore) -> NodeId {
        BuildCx::new(store).leaf(LeafStyle::default()).id()
    }

    // --- Computed -----------------------------------------------------------

    #[test]
    fn computed_first_eval_records_deps_and_reports_change() {
        let mut states = StateStore::new();
        let mut arena = NodeArena::new();
        let mut computed = ComputedStore::new();

        let n = state(&mut states, StateValue::Int(2));
        let sink = node(&mut arena);

        // A derivation that doubles `n`, driving the sink node's PAINT.
        let c = computed.alloc(sink, DirtyClass::PAINT, move |cx| match cx.get(n) {
            Some(StateValue::Int(v)) => StateValue::Int(v * 2),
            _ => StateValue::Int(0),
        });

        // First eval: value goes from "unset" to 4, so it reports changed, and
        // records `n` as a dependency so a later wake finds it.
        assert!(computed.eval(c, &states));
        assert_eq!(computed.value(c), Some(StateValue::Int(4)));
    }

    #[test]
    fn computed_reeval_after_dep_change_reports_change() {
        let mut states = StateStore::new();
        let mut arena = NodeArena::new();
        let mut computed = ComputedStore::new();

        let n = state(&mut states, StateValue::Int(2));
        let sink = node(&mut arena);
        let c = computed.alloc(sink, DirtyClass::PAINT, move |cx| match cx.get(n) {
            Some(StateValue::Int(v)) => StateValue::Int(v * 2),
            _ => StateValue::Int(0),
        });

        computed.eval(c, &states);
        states.set(n, StateValue::Int(5));
        assert!(
            computed.eval(c, &states),
            "a dependency change that alters the result reports changed"
        );
        assert_eq!(computed.value(c), Some(StateValue::Int(10)));
    }

    #[test]
    fn unchanged_computed_result_propagates_nothing() {
        let mut states = StateStore::new();
        let mut arena = NodeArena::new();
        let mut computed = ComputedStore::new();

        // Result is a step function: 0 for n < 10, else 1. Bumping n within the
        // same step must not report a change — the memo boundary.
        let n = state(&mut states, StateValue::Int(2));
        let sink = node(&mut arena);
        let c = computed.alloc(sink, DirtyClass::PAINT, move |cx| match cx.get(n) {
            Some(StateValue::Int(v)) if v >= 10 => StateValue::Int(1),
            _ => StateValue::Int(0),
        });

        assert!(computed.eval(c, &states), "first eval changes");
        states.set(n, StateValue::Int(3));
        assert!(
            !computed.eval(c, &states),
            "same step → unchanged result → no propagation"
        );
        states.set(n, StateValue::Int(42));
        assert!(
            computed.eval(c, &states),
            "crossing the step boundary changes the result"
        );
    }

    #[test]
    fn freed_computed_is_stale() {
        let mut states = StateStore::new();
        let mut arena = NodeArena::new();
        let mut computed = ComputedStore::new();
        let n = state(&mut states, StateValue::Int(1));
        let sink = node(&mut arena);
        let c = computed.alloc(sink, DirtyClass::PAINT, move |cx| {
            cx.get(n);
            StateValue::Int(0)
        });
        assert!(computed.is_live(c));
        assert!(computed.free(c));
        assert!(!computed.is_live(c));
        assert!(!computed.free(c), "double free is rejected");
        assert!(
            !computed.eval(c, &states),
            "a stale handle evaluates nothing"
        );
    }

    #[test]
    fn computed_wake_dirties_node_only_on_change() {
        let mut states = StateStore::new();
        let mut store = NodeStore::new();
        let mut computed = ComputedStore::new();

        // A real node so `mark_dirty` has somewhere to land; a step function so a
        // write can leave the derived value unchanged.
        let sink = sink_node(&mut store);
        let n = state(&mut states, StateValue::Int(2));
        let c = computed.alloc(sink, DirtyClass::PAINT, move |cx| match cx.get(n) {
            Some(StateValue::Int(v)) if v >= 10 => StateValue::Int(1),
            _ => StateValue::Int(0),
        });

        // Seed: first eval records the dependency (its value is irrelevant here).
        computed.eval(c, &states);
        store.clear_dirty();

        // Same-step write: wake re-evaluates, value is unchanged, node stays clean.
        states.set(n, StateValue::Int(3));
        let mut changed = Vec::new();
        states.take_pending(&mut changed);
        assert_eq!(
            computed.wake_computed(&changed, &mut states, &mut store),
            0,
            "unchanged derivation dirties nothing"
        );
        assert!(
            store.dirty(sink).is_empty(),
            "node untouched on unchanged eval"
        );

        // Step-crossing write: wake re-evaluates, value changes, node goes dirty.
        states.set(n, StateValue::Int(42));
        changed.clear();
        states.take_pending(&mut changed);
        assert_eq!(computed.wake_computed(&changed, &mut states, &mut store), 1);
        assert!(
            store.dirty(sink).contains(DirtyClass::PAINT),
            "changed derivation dirties its node's class"
        );
    }

    #[test]
    fn computed_stops_waking_on_dropped_dependency() {
        let mut states = StateStore::new();
        let mut store = NodeStore::new();
        let mut computed = ComputedStore::new();

        let sink = sink_node(&mut store);
        let gate = state(&mut states, StateValue::Bool(true));
        let inner = state(&mut states, StateValue::Int(0));

        // Reads `inner` only while `gate` is true. Once `gate` flips false the
        // body stops reading `inner`, so `inner` must stop waking it.
        let c = computed.alloc(sink, DirtyClass::PAINT, move |cx| {
            if matches!(cx.get(gate), Some(StateValue::Bool(true))) {
                cx.get(inner)
            } else {
                Some(StateValue::Int(-1))
            }
            .unwrap_or(StateValue::Int(0))
        });
        computed.eval(c, &states); // deps = {gate, inner}
        store.clear_dirty();

        // Flip the gate: wakes via `gate`, value changes, and this eval does NOT
        // read `inner`, so `inner` drops out of the reverse index.
        states.set(gate, StateValue::Bool(false));
        let mut changed = Vec::new();
        states.take_pending(&mut changed);
        assert_eq!(computed.wake_computed(&changed, &mut states, &mut store), 1);
        store.clear_dirty();

        // Writing `inner` now wakes nothing — it is no longer a dependency.
        states.set(inner, StateValue::Int(99));
        changed.clear();
        states.take_pending(&mut changed);
        assert_eq!(
            computed.wake_computed(&changed, &mut states, &mut store),
            0,
            "dropped dep stops waking"
        );
    }

    #[test]
    fn freed_computed_drops_from_reverse_index() {
        let mut states = StateStore::new();
        let mut store = NodeStore::new();
        let mut computed = ComputedStore::new();

        let sink = sink_node(&mut store);
        let n = state(&mut states, StateValue::Int(0));
        let c = computed.alloc(sink, DirtyClass::PAINT, move |cx| {
            cx.get(n).unwrap_or(StateValue::Int(0))
        });
        computed.eval(c, &states);
        assert!(computed.free(c));

        // A write to a former dependency of the freed derivation wakes nothing.
        states.set(n, StateValue::Int(7));
        let mut changed = Vec::new();
        states.take_pending(&mut changed);
        assert_eq!(
            computed.wake_computed(&changed, &mut states, &mut store),
            0,
            "a freed derivation is out of the reverse index"
        );
    }

    // --- Effect -------------------------------------------------------------

    #[test]
    fn a_node_freed_out_of_the_stores_reach_has_its_effects_cancelled_before_any_runs() {
        let mut store = NodeStore::new();
        let mut states = StateStore::new();
        let mut effects = EffectStore::new();
        let n = state(&mut states, StateValue::Int(0));
        let owner = sink_node(&mut store);
        let log: Rc<RefCell<Vec<&'static str>>> = Rc::new(RefCell::new(Vec::new()));
        let body_log = Rc::clone(&log);
        let e = effects.alloc(owner, move |cx| {
            cx.get(n);
            body_log.borrow_mut().push("run");
            let cl = Rc::clone(&body_log);
            let cleanup: Cleanup = Box::new(move || cl.borrow_mut().push("cleanup"));
            Some(cleanup)
        });
        assert!(effects.run(e, &mut states));
        // A list row built again in place frees the old row's nodes through
        // the stand-in store a build lends.
        let mut stand_in = EffectStore::stand_in();
        store.free_tree(owner, &mut stand_in, &mut Vec::new());
        store.orphan_effects(stand_in.take_orphans());
        // A write it read wakes it, yet the frame's effects cancel it first.
        states.set(n, StateValue::Int(1));
        let mut changed = Vec::new();
        states.take_pending(&mut changed);
        effects.wake(&changed);
        crate::flush::run_effects(&mut store, &mut states, &mut effects);
        assert_eq!(*log.borrow(), ["run", "cleanup"], "cancelled, not run");
        assert!(!effects.run(e, &mut states), "the effect is gone");
    }

    #[test]
    fn effect_dep_change_runs_cleanup_then_reruns() {
        let mut states = StateStore::new();
        let mut arena = NodeArena::new();
        let mut effects = EffectStore::new();

        let n = state(&mut states, StateValue::Int(1));
        let owner = node(&mut arena);

        // The body appends "run" and its cleanup appends "cleanup", so the log
        // records the exact lifecycle order.
        let log: Rc<RefCell<Vec<&'static str>>> = Rc::new(RefCell::new(Vec::new()));
        let body_log = Rc::clone(&log);
        let e = effects.alloc(owner, move |cx| {
            cx.get(n);
            body_log.borrow_mut().push("run");
            let cl = Rc::clone(&body_log);
            let cleanup: Cleanup = Box::new(move || cl.borrow_mut().push("cleanup"));
            Some(cleanup)
        });

        // First run: body only, no prior cleanup.
        assert!(effects.run(e, &mut states));
        assert_eq!(*log.borrow(), ["run"]);

        // A dependency write, delivered through wake, restarts the effect:
        // the prior cleanup runs, then the body.
        states.set(n, StateValue::Int(2));
        let mut changed = Vec::new();
        states.take_pending(&mut changed);
        assert_eq!(
            wake_run(&mut effects, &changed, &mut states),
            1,
            "one effect re-ran"
        );
        assert_eq!(*log.borrow(), ["run", "cleanup", "run"]);
    }

    #[test]
    fn effect_only_wakes_on_its_own_deps() {
        let mut states = StateStore::new();
        let mut arena = NodeArena::new();
        let mut effects = EffectStore::new();

        let watched = state(&mut states, StateValue::Int(0));
        let other = state(&mut states, StateValue::Int(0));
        let owner = node(&mut arena);

        let runs = Rc::new(RefCell::new(0u32));
        let runs_body = Rc::clone(&runs);
        let e = effects.alloc(owner, move |cx| {
            cx.get(watched);
            *runs_body.borrow_mut() += 1;
            None
        });
        assert!(effects.run(e, &mut states));
        assert_eq!(*runs.borrow(), 1);

        // Writing an unrelated state wakes nothing.
        states.set(other, StateValue::Int(9));
        let mut changed = Vec::new();
        states.take_pending(&mut changed);
        assert_eq!(wake_run(&mut effects, &changed, &mut states), 0);
        assert_eq!(*runs.borrow(), 1, "unrelated write does not re-run");

        // Writing the watched state does.
        states.set(watched, StateValue::Int(1));
        changed.clear();
        states.take_pending(&mut changed);
        assert_eq!(wake_run(&mut effects, &changed, &mut states), 1);
        assert_eq!(*runs.borrow(), 2);
    }

    #[test]
    fn a_state_reusing_a_freed_slot_wakes_none_of_its_readers() {
        let mut states = StateStore::new();
        let mut arena = NodeArena::new();
        let mut effects = EffectStore::new();

        let watched = state(&mut states, StateValue::Int(0));
        let owner = node(&mut arena);
        let runs = Rc::new(RefCell::new(0u32));
        let runs_body = Rc::clone(&runs);
        let e = effects.alloc(owner, move |cx| {
            cx.get(watched);
            *runs_body.borrow_mut() += 1;
            None
        });
        assert!(effects.run(e, &mut states));

        assert!(states.free(watched));
        let successor = state(&mut states, StateValue::Int(0));
        assert_eq!(successor.index(), watched.index(), "the slot is reused");
        states.set(successor, StateValue::Int(1));
        let mut changed = Vec::new();
        states.take_pending(&mut changed);
        assert_eq!(wake_run(&mut effects, &changed, &mut states), 0);
        assert_eq!(
            *runs.borrow(),
            1,
            "the effect read the freed state, not this one"
        );
    }

    #[test]
    fn effect_reading_two_changed_states_reruns_once() {
        let mut states = StateStore::new();
        let mut arena = NodeArena::new();
        let mut effects = EffectStore::new();

        let a = state(&mut states, StateValue::Int(0));
        let b = state(&mut states, StateValue::Int(0));
        let owner = node(&mut arena);

        let runs = Rc::new(RefCell::new(0u32));
        let runs_body = Rc::clone(&runs);
        let e = effects.alloc(owner, move |cx| {
            cx.get(a);
            cx.get(b);
            *runs_body.borrow_mut() += 1;
            None
        });
        effects.run(e, &mut states);
        assert_eq!(*runs.borrow(), 1);

        // Both dependencies change in one transaction; the effect restarts once.
        states.set(a, StateValue::Int(1));
        states.set(b, StateValue::Int(1));
        let mut changed = Vec::new();
        states.take_pending(&mut changed);
        assert_eq!(
            wake_run(&mut effects, &changed, &mut states),
            1,
            "restarts once, not twice"
        );
        assert_eq!(*runs.borrow(), 2);
    }

    #[test]
    fn node_unmount_runs_effect_cleanup() {
        let mut states = StateStore::new();
        let mut arena = NodeArena::new();
        let mut effects = EffectStore::new();

        let n = state(&mut states, StateValue::Int(1));
        let owner = node(&mut arena);

        let cleaned = Rc::new(RefCell::new(false));
        let cleaned_body = Rc::clone(&cleaned);
        let e = effects.alloc(owner, move |cx| {
            cx.get(n);
            let flag = Rc::clone(&cleaned_body);
            let cleanup: Cleanup = Box::new(move || *flag.borrow_mut() = true);
            Some(cleanup)
        });
        effects.run(e, &mut states);
        assert!(!*cleaned.borrow());

        // Unmount: freeing the node cancels its effects, running each cleanup.
        assert_eq!(effects.cancel_for_node(owner), 1);
        assert!(*cleaned.borrow(), "unmount ran the pending cleanup");
        assert!(!effects.is_live(e), "cancelled effect is stale");

        // And a later write to what was a dependency wakes nothing.
        states.set(n, StateValue::Int(2));
        let mut changed = Vec::new();
        states.take_pending(&mut changed);
        assert_eq!(
            wake_run(&mut effects, &changed, &mut states),
            0,
            "a cancelled effect is out of the reverse index"
        );
    }

    #[test]
    fn a_gated_effect_runs_only_when_its_gate_says_and_tracks_only_the_gate() {
        let mut states = StateStore::new();
        let mut arena = NodeArena::new();
        let mut effects = EffectStore::new();
        let watched = state(&mut states, StateValue::Int(1));
        let read = state(&mut states, StateValue::Int(0));
        let out = state(&mut states, StateValue::Int(0));
        let owner = node(&mut arena);
        let log: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
        let (gate_log, body_log) = (Rc::clone(&log), Rc::clone(&log));
        // Runs when `watched / 10` changes; the body reads `read`, untracked,
        // and writes `out`.
        let mut last = None;
        let e = effects.alloc_when(
            owner,
            move |cx| {
                let tens = match cx.get(watched) {
                    Some(StateValue::Int(n)) => n / 10,
                    _ => -1,
                };
                gate_log.borrow_mut().push(format!("gate {tens}"));
                last.replace(tens) != Some(tens)
            },
            move |cx| {
                let seen = cx.get(read);
                body_log.borrow_mut().push(format!("run {seen:?}"));
                cx.set(out, StateValue::Int(7));
                let cl = Rc::clone(&body_log);
                Some(Box::new(move || cl.borrow_mut().push("cleanup".into())) as Cleanup)
            },
        );
        assert!(effects.run(e, &mut states));
        assert_eq!(*log.borrow(), ["gate 0", "run Some(Int(0))"]);
        let mut changed = Vec::new();
        states.take_pending(&mut changed);
        assert_eq!(changed, [out], "the body's write is pending");

        // The body's read is not a dependency.
        states.set(read, StateValue::Int(5));
        states.take_pending(&mut changed);
        assert_eq!(wake_run(&mut effects, &changed, &mut states), 0);
        // A change the gate rejects keeps the effect and its cleanup.
        states.set(watched, StateValue::Int(9));
        states.take_pending(&mut changed);
        assert_eq!(wake_run(&mut effects, &changed, &mut states), 1);
        assert_eq!(log.borrow().len(), 3, "{:?}", log.borrow());
        // One it accepts cleans up and re-runs.
        states.set(watched, StateValue::Int(12));
        states.take_pending(&mut changed);
        wake_run(&mut effects, &changed, &mut states);
        assert_eq!(
            log.borrow()[3..],
            [
                "gate 1".to_string(),
                "cleanup".into(),
                "run Some(Int(5))".into()
            ]
        );
        assert!(effects.cancel(e));
        assert_eq!(log.borrow().last().map(String::as_str), Some("cleanup"));
    }

    #[test]
    fn effect_stops_waking_on_dropped_dependency() {
        let mut states = StateStore::new();
        let mut arena = NodeArena::new();
        let mut effects = EffectStore::new();

        let gate = state(&mut states, StateValue::Bool(true));
        let inner = state(&mut states, StateValue::Int(0));
        let owner = node(&mut arena);

        // The body reads `inner` only while `gate` is true. Once `gate` flips
        // false the body stops reading `inner`, so `inner` must stop waking it.
        let runs = Rc::new(RefCell::new(0u32));
        let runs_body = Rc::clone(&runs);
        let e = effects.alloc(owner, move |cx| {
            *runs_body.borrow_mut() += 1;
            if matches!(cx.get(gate), Some(StateValue::Bool(true))) {
                cx.get(inner);
            }
            None
        });
        effects.run(e, &mut states); // runs=1, deps={gate, inner}

        // Flip the gate: wakes via `gate`, re-runs, and this run does NOT read
        // `inner`, so `inner` drops out of the reverse index.
        states.set(gate, StateValue::Bool(false));
        let mut changed = Vec::new();
        states.take_pending(&mut changed);
        assert_eq!(wake_run(&mut effects, &changed, &mut states), 1); // runs=2, deps={gate}
        assert_eq!(*runs.borrow(), 2);

        // Now writing `inner` must wake nothing — it is no longer a dependency.
        states.set(inner, StateValue::Int(99));
        changed.clear();
        states.take_pending(&mut changed);
        assert_eq!(
            wake_run(&mut effects, &changed, &mut states),
            0,
            "dropped dep stops waking"
        );
        assert_eq!(*runs.borrow(), 2);
    }

    // --- SemanticProjector --------------------------------------------------

    #[test]
    fn set_semantic_state_marks_semantics_dirty() {
        // The write end of the projection: a live-guarded assign that marks the
        // node SEMANTICS-dirty (an accessibility-state change invalidates
        // SEMANTICS), and a stale handle is a no-op.
        let mut store = NodeStore::new();
        let leaf = sink_node(&mut store);
        assert!(store.dirty(leaf).is_empty(), "a fresh build starts clean");

        store.set_semantic_state(leaf, SemanticState::checked(true));
        assert!(
            store.dirty(leaf).contains(DirtyClass::SEMANTICS),
            "a semantic-state write invalidates SEMANTICS"
        );
        assert_eq!(
            store.semantic_state(leaf),
            Some(SemanticState::checked(true))
        );
    }

    #[test]
    fn a_sweep_frees_the_projections_of_the_freed_nodes_alone() {
        let mut states = StateStore::new();
        let mut store = NodeStore::new();
        let mut projectors = SemanticProjector::new();
        let mut effects = EffectStore::default();
        let checked = state(&mut states, StateValue::Bool(true));
        let nodes: Vec<NodeId> = (0..4).map(|_| sink_node(&mut store)).collect();
        let ids: Vec<Vec<ProjectId>> = nodes
            .iter()
            .map(|&node| {
                (0..2)
                    .map(|_| {
                        let id = projectors.alloc(node, move |cx| match cx.get(checked) {
                            Some(StateValue::Bool(b)) => SemanticState::checked(b),
                            _ => SemanticState::default(),
                        });
                        projectors.project(id, &states, &mut store);
                        id
                    })
                    .collect()
            })
            .collect();
        store.free_tree(nodes[1], &mut effects, &mut Vec::new());
        projectors.sweep(&mut store);
        for (at, ids) in ids.iter().enumerate() {
            assert!(!projectors.is_live(ids[0]), "the second replaced the first");
            assert_eq!(projectors.is_live(ids[1]), at != 1, "node {at}");
        }
        // A node taking the freed slot carries projections of its own.
        let reused = sink_node(&mut store);
        let id = projectors.alloc(reused, |_| SemanticState::checked(false));
        projectors.project(id, &states, &mut store);
        assert_eq!(projectors.free_for_node(nodes[1]), 0);
        assert_eq!(projectors.free_for_node(reused), 1);
        assert_eq!(projectors.free_for_node(nodes[2]), 1);
        assert!(projectors.is_live(ids[0][1]) && projectors.is_live(ids[3][1]));
    }

    #[test]
    fn projection_seeds_first_frame_state_into_the_derived_tree() {
        // A control registers a projection reading its `checked` cell; the very
        // first `project` writes the node column, so the first derive already
        // carries the live state — no toggle needed.
        let mut states = StateStore::new();
        let mut store = NodeStore::new();
        let mut projectors = SemanticProjector::new();

        let root = sink_node(&mut store);
        let checked = state(&mut states, StateValue::Bool(true));

        let id = projectors.alloc(root, move |cx| match cx.get(checked) {
            Some(StateValue::Bool(b)) => SemanticState::checked(b),
            _ => SemanticState::default(),
        });
        assert!(projectors.project(id, &states, &mut store));

        let tree = store.derive_semantics(root);
        assert_eq!(
            tree.root().and_then(|n| n.state),
            Some(SemanticState::checked(true)),
            "the first projection seeds the derived tree's live state"
        );
    }

    #[test]
    fn cell_change_wakes_the_projection_and_updates_the_tree() {
        // The steady-state path: flipping the bound cell wakes exactly the
        // projection that read it, which rewrites the node column, so the next
        // derive reflects the new live state.
        let mut states = StateStore::new();
        let mut store = NodeStore::new();
        let mut projectors = SemanticProjector::new();

        let root = sink_node(&mut store);
        let checked = state(&mut states, StateValue::Bool(false));
        let id = projectors.alloc(root, move |cx| match cx.get(checked) {
            Some(StateValue::Bool(b)) => SemanticState::checked(b),
            _ => SemanticState::default(),
        });
        projectors.project(id, &states, &mut store);
        assert_eq!(
            store.derive_semantics(root).root().and_then(|n| n.state),
            Some(SemanticState::checked(false)),
        );

        // Flip the cell and wake, exactly as the flush phase does.
        states.set(checked, StateValue::Bool(true));
        let mut changed = Vec::new();
        states.take_pending(&mut changed);
        assert_eq!(
            projectors.wake(&changed, &states, &mut store),
            1,
            "the cell's one projection re-runs"
        );
        assert_eq!(
            store.derive_semantics(root).root().and_then(|n| n.state),
            Some(SemanticState::checked(true)),
            "the derived tree tracks the new live state"
        );
    }
}
