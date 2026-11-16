//! The session a view root runs: a module whose systems a native library's
//! session drives (its `NativeSession`) runs on the root of the view that
//! mounts it, started by the [`SessionHost`] registered for the session's
//! binding. The views of the root read it through that binding: each read is
//! a state slot the host fills from the [`ViewSession`], whose revision cell
//! the session raises when the value changes, and the view's actions reach
//! what the session [lends](ViewSession::lend) the view's VM.
//!
//! A host is a plain function table, registered for the process by the
//! views whose modules run its session ([`register_session_host`]); the
//! session it starts is the root's own and lives as long as the root does.
//!
//! A reload swaps a session's build as one transaction across every session
//! running the reloaded file: each is [staged](ViewSession::stage) when the
//! patch arrives, touching nothing live, then
//! [proved](ViewSession::prepare) at the frame boundary, the session not
//! advancing until the revision [commits](ViewSession::commit) every proof
//! or, on the first that fails, [aborts](ViewSession::abort) those before
//! it. How a build swaps — at a tick boundary, in a shadow world, what it
//! keeps — is the session's own.

use std::any::Any;
use std::cell::RefCell;
use std::rc::{Rc, Weak};
use std::sync::{Arc, RwLock};

use viso_behavior::aot::NativeCode;
use viso_behavior::native::{Natives, Services};
use viso_behavior::{Module, Value};
use viso_dev_protocol::headless::SessionSheet;
use viso_dev_protocol::wire::{RecordSpan, SessionRefusal, SessionTier};
use viso_schema::view::SessionRead;
use viso_ui::resource::{AssetBytes, ResourceId};
use viso_ui::{NodeId, NodeStore, StateId};

/// A session a view root runs, as its views see it.
pub trait ViewSession: Any {
    /// Raises `cell` from now on each time the value `read` returns changes.
    fn observe(&mut self, read: &SessionRead, cell: StateId);

    /// Stops raising `cell`: the view read it was for is gone. A read no
    /// cell observes any more stops running.
    fn forget(&mut self, cell: StateId);

    /// What `read` last returned; `None` before the session first ran it,
    /// or for a read it does not answer.
    fn value(&self, read: &SessionRead) -> Option<&Value>;

    /// Lends the VM of a view reading the session what the view's actions on
    /// it ask.
    fn lend(&self, services: &mut Services);

    /// The session, for its host to reach its own type.
    fn as_any(&self) -> &dyn Any;

    /// Links `module`, a reloaded build, as this session's builds link,
    /// touching nothing live.
    ///
    /// # Errors
    ///
    /// Why it does not link.
    fn stage(&self, module: &Rc<Module>) -> Result<Staged, String>;

    /// The dev refusal code and the reason, when the session takes no live
    /// patch now, as one replaying a tape does.
    fn refuses_patch(&self) -> Option<(&'static str, &'static str)> {
        None
    }

    /// Proves the swap to `staged` at `tier`, the session not advancing until
    /// [`commit`](Self::commit) or [`abort`](Self::abort) settles it.
    ///
    /// # Errors
    ///
    /// Why the build was not swapped; the running session is unchanged.
    fn prepare(&mut self, staged: Staged, tier: SessionTier) -> Result<Proved, String>;

    /// Commits the swap [`prepare`](Self::prepare) proved, as dev revision
    /// `revision`.
    fn commit(&mut self, proved: Proved, revision: u64) -> SessionSwap;

    /// Puts back the build [`prepare`](Self::prepare) displaced.
    fn abort(&mut self, proved: Proved);

    // What a dev session asks of it; a session that keeps no such record
    // refuses.

    /// Keeps the last `seconds` of play from now on, for a replay.
    fn keep_history(&mut self, seconds: u32) {
        let _ = seconds;
    }

    /// Its simulation state, for a restart to restore.
    fn snapshot(&self) -> Option<Vec<u8>> {
        None
    }

    /// Restores `snapshot`, as [`snapshot`](Self::snapshot) wrote it; `None`
    /// for one it does not read.
    fn restore(&mut self, snapshot: &[u8]) -> Option<SessionRestore> {
        let _ = snapshot;
        None
    }

    /// The value of `system`'s state `state`, and the tick it is at.
    ///
    /// # Errors
    ///
    /// When it holds no such state.
    fn peek(&self, system: &str, state: &str) -> Result<(Value, u64), SessionRefusal> {
        let _ = (system, state);
        Err(SessionRefusal::UnknownState)
    }

    /// Starts recording `span` of play from a restarted world; the tick the
    /// recording ends at.
    ///
    /// # Errors
    ///
    /// When it cannot record now.
    fn start_recording(&mut self, span: RecordSpan) -> Result<u64, SessionRefusal> {
        let _ = span;
        Err(SessionRefusal::NotRunning)
    }

    /// The tape of the recording started for `until`, once the session ran
    /// to it: `None` until then.
    fn finish_recording(&mut self, until: u64) -> Option<Result<Vec<u8>, SessionRefusal>> {
        let _ = until;
        Some(Err(SessionRefusal::Ended))
    }

    /// The tick a replay of the last `millis` of play, or all its history
    /// keeps, starts from.
    ///
    /// # Errors
    ///
    /// When it keeps no history.
    fn replay_start(&self, millis: Option<u64>) -> Result<u64, SessionRefusal> {
        let _ = millis;
        Err(SessionRefusal::NoHistory)
    }

    /// Runs the play since `tick` again on the code running now: where it
    /// started and how many ticks it ran.
    ///
    /// # Errors
    ///
    /// When its history does not reach `tick`.
    fn replay_from(&mut self, tick: u64) -> Result<(u64, u64), SessionRefusal> {
        let _ = tick;
        Err(SessionRefusal::NoHistory)
    }
}

/// What restoring a session's snapshot set.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SessionRestore {
    /// The tick it resumes at.
    pub tick: u64,
    /// The states set from the snapshot.
    pub states: u32,
    /// The states that kept their initial value: absent from it, or of
    /// another schema.
    pub reset: u32,
    /// Whether part of it started afresh over the restored state.
    pub degraded: bool,
}

thread_local! {
    static HISTORY: std::cell::Cell<Option<u32>> = const { std::cell::Cell::new(None) };
}

/// Has the sessions this thread starts from now on keep the last `seconds`
/// of play, or none.
pub fn keep_session_history(seconds: Option<u32>) {
    HISTORY.with(|kept| kept.set(seconds));
}

/// The seconds of play a session starting now keeps.
pub fn session_history() -> Option<u32> {
    HISTORY.with(std::cell::Cell::get)
}

/// A build a session host linked for a reload, opaque but to the host.
pub type Staged = Box<dyn Any>;

/// A swap a session proved, opaque but to the session.
pub type Proved = Box<dyn Any>;

/// What a reload carried into a session.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SessionSwap {
    /// The tick the new build runs first.
    pub tick: u64,
    /// The states carried across, by stable identity and schema.
    pub carried: u32,
    /// The states that started over at their initializers.
    pub reset: u32,
    /// The entities a world rebuild kept by stable key.
    pub kept: u32,
}

/// A session shared by the root running it and the views reading it.
pub type SharedSession = Rc<RefCell<dyn ViewSession>>;

/// A session a view only refers to: the root owns it.
pub(crate) type WeakSession = Weak<RefCell<dyn ViewSession>>;

/// What a host is given to start a session.
pub struct MountCx<'a> {
    pub store: &'a mut NodeStore,
    /// The view's module.
    pub module: &'a Rc<Module>,
    /// The libraries the module links against.
    pub natives: &'a Arc<Natives>,
    /// The module compiled to Rust, in a release build.
    pub native: Option<&'static NativeCode>,
    /// The root the session runs on.
    pub owner: NodeId,
    /// The encoded bytes of the assets the view ships, by resource: what
    /// the session's scenes draw.
    pub assets: &'a [(ResourceId, AssetBytes)],
}

/// Starts the sessions of one binding.
#[derive(Debug)]
pub struct SessionHost {
    /// The binding of the session it starts, as a native library's
    /// `NativeSession` declares it.
    pub binding: &'static str,
    /// Starts the session the module makes on the owner, unless the owner
    /// runs one already, and returns the one it runs. When the module
    /// declares no system it stops the one the owner runs and returns
    /// `None`. A start that fails returns the line to log.
    pub mount: fn(&mut MountCx<'_>) -> Result<Option<SharedSession>, String>,
    /// The session the owner runs, if it runs one.
    pub running: fn(&NodeStore, NodeId) -> Option<SharedSession>,
    /// Links a reloaded build against the libraries for the session of a
    /// view whose session is not running yet: [`ViewSession::stage`].
    pub stage: fn(&Rc<Module>, &Natives) -> Result<Staged, String>,
    /// Draws a headless run of a module as a sheet of its frames, the PNG
    /// it writes; `None` for a session that draws none.
    pub sheet: Option<DrawSheet>,
}

/// Draws a headless run as a sheet of its frames: the PNG it writes, or why
/// it drew none.
pub type DrawSheet = fn(&SessionSheet) -> Result<Vec<u8>, String>;

static HOSTS: RwLock<Vec<&'static SessionHost>> = RwLock::new(Vec::new());

/// Registers `host` for its binding, replacing the one registered before.
pub fn register_session_host(host: &'static SessionHost) {
    let registered = HOSTS.read().unwrap_or_else(|e| e.into_inner());
    if registered.iter().any(|h| std::ptr::eq(*h, host)) {
        return;
    }
    drop(registered);
    let mut hosts = HOSTS.write().unwrap_or_else(|e| e.into_inner());
    hosts.retain(|h| h.binding != host.binding);
    hosts.push(host);
}

/// The host of the session `module`'s systems run under, if one is
/// registered.
pub fn session_host(module: &Module, natives: &Natives) -> Option<&'static SessionHost> {
    let binding = natives
        .library(module.session()?)?
        .session
        .as_ref()?
        .binding;
    let hosts = HOSTS.read().unwrap_or_else(|e| e.into_inner());
    hosts.iter().find(|h| h.binding == binding).copied()
}

/// The registered hosts that draw sheets.
pub fn sheet_hosts() -> Vec<&'static SessionHost> {
    let hosts = HOSTS.read().unwrap_or_else(|e| e.into_inner());
    hosts
        .iter()
        .filter(|h| h.sheet.is_some())
        .copied()
        .collect()
}

thread_local! {
    static DEVICES: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Lets the sessions this thread starts open the app's devices, such as
/// the default audio output: what an app's own window does, and a headless
/// run does not.
pub fn allow_session_devices() {
    DEVICES.set(true);
}

/// Takes back the leave [`allow_session_devices`] gave and the history
/// [`keep_session_history`] asked for, as a thread starts without them.
pub(crate) fn end_run() {
    DEVICES.set(false);
    HISTORY.with(|kept| kept.set(None));
}

/// Whether a session starting on this thread may open the app's devices.
pub fn session_devices_allowed() -> bool {
    DEVICES.get()
}

/// Starts the session `module` makes on `owner` through the host of the
/// session its systems run under, and returns the session `owner` runs. A start
/// that fails is queued for [`take_session_faults`].
pub fn mount_session(
    store: &mut NodeStore,
    module: &Rc<Module>,
    natives: &Arc<Natives>,
    native: Option<&'static NativeCode>,
    owner: NodeId,
    assets: &[(ResourceId, AssetBytes)],
) -> Option<SharedSession> {
    let Some(host) = session_host(module, natives) else {
        if !module.systems().is_empty() {
            queue_fault("the module declares systems, but no session host is registered".into());
        }
        return None;
    };
    let mut cx = MountCx {
        store,
        module,
        natives,
        native,
        owner,
        assets,
    };
    match (host.mount)(&mut cx) {
        Ok(session) => session,
        Err(line) => {
            queue_fault(line);
            None
        }
    }
}

/// The session `owner` runs, if it runs one, started by the host of the
/// session `module`'s systems run under.
pub fn running_session(
    store: &NodeStore,
    module: &Module,
    natives: &Natives,
    owner: NodeId,
) -> Option<SharedSession> {
    (session_host(module, natives)?.running)(store, owner)
}

/// Starts the session `host`'s module makes on `root` unless `root` runs one
/// already, and lets the view read it: what a view reading the session does
/// once its slots are linked, before its regions and values first evaluate,
/// so they read the session's values from the first frame.
pub fn mount_view_session(
    store: &mut NodeStore,
    host: &Rc<RefCell<crate::ViewHost>>,
    root: NodeId,
) {
    let Ok(mut view) = host.try_borrow_mut() else {
        return;
    };
    if !view.reads_session() {
        return;
    }
    let session = mount_session(
        store,
        view.module(),
        view.natives(),
        view.native(),
        root,
        view.assets(),
    );
    if let Some(session) = session {
        view.attach_session(&session);
    }
}

/// Links the session slots of an embedded view's host once its tree is
/// built, then starts the session on `root` and lets the view read it: each
/// read is a slot and its read, a tag (`0` a value every session has, by
/// its name, `1` a system's query, by the system's and function's names) and
/// the names.
#[doc(hidden)]
pub fn __link_session(
    cx: &mut viso_ui::BuildCx<'_>,
    host: &Rc<RefCell<crate::ViewHost>>,
    root: NodeId,
    reads: &[(usize, u8, &str, &str)],
) {
    cx.structure(|cx| {
        if let Ok(mut view) = host.try_borrow_mut() {
            for &(slot, tag, name, function) in reads {
                let read = match tag {
                    0 => SessionRead::Value(name.into()),
                    _ => SessionRead::System {
                        system: name.into(),
                        function: function.into(),
                    },
                };
                view.link_session(slot, read, cx.states);
            }
        }
        mount_view_session(cx.store, host, root);
    });
}

/// The most fault lines queued between two frames; the rest are counted.
const MAX_QUEUED_FAULTS: usize = 64;

#[derive(Default)]
struct FaultQueue {
    lines: Vec<String>,
    dropped: u32,
}

thread_local! {
    static FAULTS: RefCell<FaultQueue> = RefCell::default();
}

/// Queues `line` for [`take_session_faults`].
pub fn queue_fault(line: String) {
    FAULTS.with(|queue| {
        let mut queue = queue.borrow_mut();
        if queue.lines.len() < MAX_QUEUED_FAULTS {
            queue.lines.push(line);
        } else {
            queue.dropped += 1;
        }
    });
}

/// The faults the sessions of this thread raised since the last call, one
/// line each — a session that did not start, a system that faulted while it
/// ran — for the frame loop to log.
pub fn take_session_faults() -> Vec<String> {
    FAULTS.with(|queue| {
        let mut queue = queue.borrow_mut();
        let mut lines = std::mem::take(&mut queue.lines);
        let dropped = std::mem::take(&mut queue.dropped);
        if dropped > 0 {
            lines.push(format!("{dropped} more session faults were not reported"));
        }
        lines
    })
}
