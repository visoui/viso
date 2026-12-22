//! UI tasks: futures a handler spawns, owned by the handler's node.
//!
//! A handler spawns through [`EventCx::spawn`](crate::EventCx::spawn),
//! [`EventCx::spawn_then`](crate::EventCx::spawn_then) or
//! [`EventCx::spawn_with`](crate::EventCx::spawn_with). The spawn is queued on
//! the context and handed to the node store under the node whose handler ran,
//! so freeing that node's subtree drops the task.
//!
//! Polling and committing are apart. A task is polled as soon as it wakes —
//! between frames, when the loop is kicked — since its future holds no UI
//! state. What it writes back is a [`Commit`]: the continuation of a finished
//! task, or an [`AsyncCx`] update of a running one. Commits queue on the store
//! in the order they were made and run with an
//! [`UpdateCx`](crate::context::UpdateCx) at the wake that queued them (or at
//! the next frame boundary, for one queued in a frame); their writes join the
//! next frame's transaction, and a commit whose owner was freed meanwhile is
//! dropped. A runtime that owns its tasks by another node than
//! the dispatching one (a component's tasks belong to the component) names
//! that owner with each spawn.

use std::cell::RefCell;
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;

pub use viso_runtime::TaskId;

use crate::context::UpdateCx;
use crate::node::NodeId;
use crate::state::{StateId, StateValue};

/// The state-writing tail of a finished task, run with an [`UpdateCx`].
pub type Continuation = Box<dyn FnOnce(&mut UpdateCx<'_>)>;

/// A task's future as the store holds it.
pub type TaskFuture = Pin<Box<dyn Future<Output = Option<Continuation>>>>;

/// The spawns and cancellations one dispatch recorded, in the order the
/// handler made them; a spawn naming no owner belongs to the dispatching node.
#[derive(Default)]
pub struct TaskOps {
    pub(crate) spawns: Vec<(TaskId, Option<NodeId>, Spawn)>,
    pub(crate) cancels: Vec<TaskId>,
}

/// A recorded spawn: the future itself, or what makes it once the store
/// knows the task's owner and can hand it an [`AsyncCx`].
pub(crate) enum Spawn {
    Future(TaskFuture),
    WithCx(Box<dyn FnOnce(AsyncCx) -> TaskFuture>),
}

impl TaskOps {
    /// Whether the dispatch spawned and cancelled nothing.
    pub fn is_empty(&self) -> bool {
        self.spawns.is_empty() && self.cancels.is_empty()
    }

    /// Records a spawn of `future` owned by `owner`, or by the dispatching
    /// node.
    pub(crate) fn spawn(&mut self, owner: Option<NodeId>, future: TaskFuture) -> TaskId {
        let id = TaskId::fresh();
        self.spawns.push((id, owner, Spawn::Future(future)));
        id
    }

    /// Records a spawn of the future `make` builds from the task's
    /// [`AsyncCx`].
    pub(crate) fn spawn_with(
        &mut self,
        owner: Option<NodeId>,
        make: Box<dyn FnOnce(AsyncCx) -> TaskFuture>,
    ) -> TaskId {
        let id = TaskId::fresh();
        self.spawns.push((id, owner, Spawn::WithCx(make)));
        id
    }
}

/// A write a task hands back, run with an [`UpdateCx`] while its owner lives.
pub struct Commit(CommitKind);

enum CommitKind {
    Run(Continuation),
    Set(StateId, StateValue),
}

impl Commit {
    /// Run the write against the frame's state.
    pub fn run(self, cx: &mut UpdateCx<'_>) {
        match self.0 {
            CommitKind::Run(then) => then(cx),
            CommitKind::Set(id, value) => {
                cx.set(id, value);
            }
        }
    }
}

/// The store's queue of commits, shared with every [`AsyncCx`] it handed out.
#[derive(Default)]
pub(crate) struct Commits {
    queue: RefCell<Vec<(NodeId, Commit)>>,
}

impl Commits {
    pub(crate) fn push_run(&self, owner: NodeId, then: Continuation) {
        self.queue
            .borrow_mut()
            .push((owner, Commit(CommitKind::Run(then))));
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.queue.borrow().is_empty()
    }

    /// Move the queued commits whose owner `live` keeps onto `out`, in the
    /// order they were made; the rest are dropped.
    pub(crate) fn take(&self, out: &mut Vec<Commit>, live: impl Fn(NodeId) -> bool) {
        let mut queue = self.queue.borrow_mut();
        out.extend(
            queue
                .drain(..)
                .filter(|(owner, _)| live(*owner))
                .map(|(_, commit)| commit),
        );
    }

    pub(crate) fn clear(&self) {
        self.queue.borrow_mut().clear();
    }
}

/// A running task's way back to UI state.
///
/// A future spawned through [`EventCx::spawn_with`](crate::EventCx::spawn_with)
/// gets one. Each write it makes is queued and runs at the next frame
/// boundary, in order with the task's other writes, while the task's owner
/// lives; the future itself never holds a borrow of UI state, so it may
/// report as often as it likes across its `.await`s. Writes made within one
/// frame land in that frame's one transaction.
///
/// ```ignore
/// cx.spawn_with(move |acx| async move {
///     for part in 0..parts {
///         fetch(part).await;
///         acx.set(progress, StateValue::Int(part + 1));
///     }
///     acx.update(move |cx| { cx.set(done, StateValue::Bool(true)); });
/// });
/// ```
#[derive(Clone)]
pub struct AsyncCx {
    commits: Rc<Commits>,
    owner: NodeId,
}

impl AsyncCx {
    pub(crate) fn new(commits: Rc<Commits>, owner: NodeId) -> Self {
        Self { commits, owner }
    }

    /// The node that owns the task: freeing it drops the task and its
    /// queued writes.
    pub fn owner(&self) -> NodeId {
        self.owner
    }

    /// Write `value` to state `id` when the commit runs.
    pub fn set(&self, id: StateId, value: StateValue) {
        self.commits
            .queue
            .borrow_mut()
            .push((self.owner, Commit(CommitKind::Set(id, value))));
    }

    /// Run `then` with an [`UpdateCx`] when the commit runs.
    pub fn update(&self, then: impl FnOnce(&mut UpdateCx<'_>) + 'static) {
        self.commits.push_run(self.owner, Box::new(then));
    }
}

/// The rounds a commit run gives tasks that its own commits spawn or wake: a
/// task chain whose steps finish at once advances several steps in one run,
/// and one that keeps waking itself yields to the next.
pub const FRAME_ROUNDS: u32 = 8;

/// Run the tasks' writes: poll the due tasks, run every
/// queued commit, and repeat while those runs spawned or woke tasks, for up to
/// `rounds` rounds. `scratch` is reused across calls.
pub fn commit_tasks(
    store: &mut crate::NodeStore,
    states: &mut crate::StateStore,
    bindings: &crate::BindingTable,
    scratch: &mut Vec<Commit>,
    rounds: u32,
) {
    for _ in 0..rounds {
        store.poll_tasks(1);
        if !store.commits_pending() {
            break;
        }
        store.take_commits(scratch);
        for commit in scratch.drain(..) {
            commit.run(&mut UpdateCx::__new(states, bindings, store));
        }
        if !store.tasks_woken() {
            break;
        }
    }
}

/// Wrap a unit future as a task that finishes with no continuation.
pub(crate) fn detached(future: impl Future<Output = ()> + 'static) -> TaskFuture {
    Box::pin(async move {
        future.await;
        None
    })
}

/// Wrap `future` as a task whose output `then` writes back.
pub(crate) fn then<T: 'static>(
    future: impl Future<Output = T> + 'static,
    then: impl FnOnce(&mut UpdateCx<'_>, T) + 'static,
) -> TaskFuture {
    Box::pin(async move {
        let output = future.await;
        Some(Box::new(move |cx: &mut UpdateCx<'_>| then(cx, output)) as Continuation)
    })
}
