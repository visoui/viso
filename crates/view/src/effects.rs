//! A view's `effect`s, run by the node store's effect scheduler after the
//! commit that mounts them and after each commit that changes what they
//! depend on.
//!
//! An effect is two closures on the node it is mounted on. Its gate reads the
//! cells its `when (..)` list reads — the dependencies the scheduler wakes it
//! on — then evaluates the list and compares it with the last value: the run
//! policy decides from that whether the body runs. The body runs as one
//! transaction whose writes land like a handler's, and returns the cleanup
//! closure the scheduler runs before the next run and when the node is freed.
//!
//! A hot reload cancels the effects mounted against the prior module before it
//! swaps the module in, so each cleanup runs against the code that created it;
//! an effect it missed is inert once the swap raised the host's epoch.

use std::cell::RefCell;
use std::rc::Rc;

use viso_behavior::{ComponentEffect, EffectRun, Value};
use viso_ui::adaptive::AdaptiveEnv;
use viso_ui::{
    BuildCx, Cleanup, ComputeCx, EffectCx, EffectOrigin, EffectStore, NodeId, StateId, StateValue,
    StructureCx, TaskFuture, TaskId,
};

use crate::host::{StateCells, ViewHost};
use crate::resources::Resource;
use crate::scope::Scope;

/// Mounts each effect of the view `host` runs on `owner`, its root node, in
/// the empty scope. They first run in the next flush. The root also owns the
/// tasks the view starts outside region content, and the session its
/// module's systems make.
pub fn mount_effects(cx: &mut StructureCx<'_>, host: &Rc<RefCell<ViewHost>>, owner: NodeId) {
    let store = &mut *cx.store;
    let effects = match host.try_borrow_mut() {
        Ok(mut view) => {
            view.set_root(owner);
            let session = crate::session::mount_session(
                store,
                view.module(),
                view.natives(),
                view.native(),
                owner,
                view.assets(),
            );
            if let Some(session) = session {
                view.attach_session(&session);
            }
            if view.effects().is_empty() {
                return;
            }
            view.own_effects(owner);
            view.effects().to_vec()
        }
        Err(_) => return,
    };
    let scope = Rc::new(Scope::EMPTY);
    for effect in effects {
        mount_effect(cx, host, effect, Rc::clone(&scope), owner);
    }
}

/// [`mount_effects`] for the view a macro expansion built, on its root `root`.
#[doc(hidden)]
pub fn __mount_effects(cx: &mut BuildCx<'_>, host: &Rc<RefCell<ViewHost>>, root: NodeId) {
    cx.structure(|cx| mount_effects(cx, host, root));
}

/// Cancels every effect mounted against the view `host` runs, each running
/// its cleanup: what a hot reload does before it swaps the module, and what
/// dropping the view does.
pub fn release_effects(host: &Rc<RefCell<ViewHost>>, effects: &mut EffectStore) {
    let owners = match host.try_borrow_mut() {
        Ok(mut view) => view.take_effect_owners(),
        Err(_) => return,
    };
    for owner in owners {
        effects.cancel_for_node(owner);
    }
}

/// Mounts `effect` of the view `host` runs on `owner`, run in `scope`, named
/// by its body's entry in the view's handler table, and returns what its
/// closures share, through which its mounter moves it to another scope. An
/// effect region content mounts is owned by the node it mounts on alone: the
/// hot reload of a view with regions rebuilds the view, freeing that node.
///
/// Dependencies that call a closure value, whose reads are not known, wake
/// it on every cell of the view: a dynamic fallback, counted as it mounts.
pub(crate) fn mount_effect(
    cx: &mut StructureCx<'_>,
    host: &Rc<RefCell<ViewHost>>,
    effect: ComponentEffect,
    scope: Rc<Scope>,
    owner: NodeId,
) -> Option<Rc<Mount>> {
    let store = &mut *cx.store;
    let (epoch, loads) = host
        .try_borrow_mut()
        .map(|mut view| {
            if effect.deps.is_some_and(|deps| view.reads_opaque(deps)) {
                cx.bindings.counters().record_dynamic_fallback();
            }
            let store = match effect.resource.and_then(|load| load.shared) {
                Some(pool) => view.pool(pool),
                None => Rc::default(),
            };
            (view.epoch(), store)
        })
        .ok()?;
    let mount = Rc::new(Mount {
        host: Rc::clone(host),
        scope: RefCell::new(scope),
        epoch,
    });
    let shared = Rc::clone(&mount);
    let mut gate = Gate {
        mount: Rc::clone(&mount),
        deps: effect.deps,
        run: effect.run,
        mounted: false,
        last: None,
        cells: Vec::new(),
        resource: None,
    };
    let body = effect.body;
    match effect.resource {
        Some(load) => {
            let resource = Resource::new(mount, body, load, owner, loads);
            if let Ok(mut view) = host.try_borrow_mut() {
                view.resources.retain(|r| r.strong_count() > 0);
                view.resources.push(Rc::downgrade(&resource));
            }
            gate.resource = Some(Rc::clone(&resource));
            store.add_effect_from(
                owner,
                EffectOrigin(body),
                move |cx| gate.open(cx),
                move |cx| {
                    resource.changed(&mut Writes(cx));
                    None
                },
            );
        }
        None => store.add_effect_from(
            owner,
            EffectOrigin(body),
            move |cx| gate.open(cx),
            move |cx| mount.run(body, cx),
        ),
    }
    Some(shared)
}

/// What an effect's closures share: the view and the scope it runs in. The
/// effect keeps the view alive while the node it is mounted on lives, as a
/// handler does.
pub(crate) struct Mount {
    host: Rc<RefCell<ViewHost>>,
    /// The scope it runs in now: a kept `for` item whose value changed moves
    /// it to the item's new scope.
    scope: RefCell<Rc<Scope>>,
    /// The host's epoch when it mounted.
    epoch: u64,
}

impl Mount {
    /// The scope it runs in now.
    pub(crate) fn scope(&self) -> Rc<Scope> {
        Rc::clone(&self.scope.borrow())
    }

    /// Moves it to `scope`, which its next gate and body run in.
    pub(crate) fn rescope(&self, scope: Rc<Scope>) {
        *self.scope.borrow_mut() = scope;
    }

    /// The host, while it still runs the module the effect was mounted from.
    pub(crate) fn live(&self) -> Option<Rc<RefCell<ViewHost>>> {
        let live = self
            .host
            .try_borrow()
            .is_ok_and(|view| view.epoch() == self.epoch);
        live.then(|| Rc::clone(&self.host))
    }

    /// The host's epoch when it mounted.
    pub(crate) fn epoch(&self) -> u64 {
        self.epoch
    }

    /// Runs body `body`, returning its cleanup.
    fn run(self: &Rc<Self>, body: u32, cx: &mut EffectCx<'_>) -> Option<Cleanup> {
        let host = self.live()?;
        let value = host
            .try_borrow_mut()
            .ok()?
            .run_effect(body, &self.scope(), &mut Writes(cx))?;
        if !matches!(value, Value::Closure(_)) {
            return None;
        }
        let mount = Rc::clone(self);
        Some(Box::new(move || {
            if let Some(host) = mount.live()
                && let Ok(mut view) = host.try_borrow_mut()
            {
                view.run_cleanup(&value, &mount.scope());
            }
        }))
    }
}

/// An effect's gate: its dependencies and when its body runs.
struct Gate {
    mount: Rc<Mount>,
    /// The region entry computing the dependency values.
    deps: Option<u32>,
    run: EffectRun,
    /// Whether the gate opened before.
    mounted: bool,
    /// The dependency values the last opening computed.
    last: Option<Value>,
    /// Scratch for the cells the dependencies read.
    cells: Vec<StateId>,
    /// The resource whose key the dependencies are.
    resource: Option<Rc<Resource>>,
}

impl Gate {
    /// Reads the dependencies' cells and says whether the body runs now.
    fn open(&mut self, cx: &mut ComputeCx<'_>) -> bool {
        // A view busy now, mid-dispatch, is asked again next frame rather
        // than missing the run.
        let Ok(mut view) = self.mount.host.try_borrow_mut() else {
            cx.__retry();
            return false;
        };
        if view.epoch() != self.mount.epoch {
            return false;
        }
        let first = !std::mem::replace(&mut self.mounted, true);
        let Some(deps) = self.deps else {
            return first;
        };
        let scope = self.mount.scope();
        self.cells.clear();
        view.entry_cells(deps, &scope, &mut self.cells);
        for &id in &self.cells {
            cx.get(id);
        }
        let value = match view.evaluate(deps, &scope, None, &Reads(cx)) {
            Ok(value) => value,
            Err(fault) => {
                view.record_fault(fault);
                return false;
            }
        };
        let changed = self.last.as_ref() != Some(&value);
        if let Some(resource) = &self.resource {
            resource.key(&value);
        }
        self.last = Some(value);
        match self.run {
            EffectRun::Mount => first,
            EffectRun::Change => !first && changed,
            EffectRun::MountAndChange => first || changed,
        }
    }
}

/// The cells a gate evaluates against: reading records nothing, and nothing
/// writes.
struct Reads<'a, 'b>(&'a ComputeCx<'b>);

impl StateCells for Reads<'_, '_> {
    fn epoch(&self) -> Option<u64> {
        Some(self.0.state_epoch())
    }

    fn get(&self, id: StateId) -> Option<StateValue> {
        self.0.peek(id)
    }

    fn set(&mut self, _: StateId, _: StateValue) -> bool {
        false
    }

    fn env(&self) -> &AdaptiveEnv {
        self.0.env()
    }
}

/// The cells a body runs against: reading records nothing, and a write lands
/// in the next round of the flush.
pub(crate) struct Writes<'a, 'b>(pub(crate) &'a mut EffectCx<'b>);

impl StateCells for Writes<'_, '_> {
    fn epoch(&self) -> Option<u64> {
        Some(self.0.state_epoch())
    }

    fn get(&self, id: StateId) -> Option<StateValue> {
        self.0.peek(id)
    }

    fn set(&mut self, id: StateId, value: StateValue) -> bool {
        self.0.set(id, value)
    }

    fn touch(&mut self, id: StateId) -> bool {
        self.0.__touch(id)
    }

    fn env(&self) -> &AdaptiveEnv {
        self.0.env()
    }

    fn spawn(&mut self, owner: NodeId, future: TaskFuture) -> Option<TaskId> {
        Some(self.0.__spawn_for(owner, future))
    }

    fn cancel_task(&mut self, id: TaskId) {
        self.0.cancel_task(id);
    }

    fn ask_window_title(&mut self, title: String) {
        self.0.set_window_title(title);
    }
}
