//! A session whose ticks run on a simulation thread ([`SimThread`]): the
//! module crosses as its encoding, each side decoding and linking its own
//! VM, and the `@persist` states reach the app's store through a mailbox —
//! the main thread loads the module's keys before the game starts, and the
//! simulation thread's writes come back to it, applied once a frame.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::{Arc, Mutex, mpsc};

use viso_behavior::aot::NativeCode;
use viso_behavior::native::Natives;
use viso_behavior::persist::{Persist, PersistReport, PersistStore, SharedStore};
use viso_behavior::{Budget, Module, Vm};
use viso_game::{GameError, MakeVm, Scheduler, SimThread};

use crate::session::describe_fault;

/// Where a session's ticks run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionExecutor {
    /// In the frame, on the thread that owns the window: what a dev session
    /// runs, its tools reaching into the game between two frames.
    Inline,
    /// On a simulation thread of their own, the frame showing the tick
    /// before the clock's: simulation jitter never holds up a frame.
    Thread,
}

thread_local! {
    static EXECUTOR: Cell<Option<SessionExecutor>> = const { Cell::new(None) };
}

/// Has the sessions this thread starts from now on run their ticks on
/// `executor`; `None` puts back the default: inline in a dev run and where
/// threads are not available, on a simulation thread otherwise.
pub fn set_session_executor(executor: Option<SessionExecutor>) {
    EXECUTOR.with(|set| set.set(executor));
}

/// Where a session starting now runs its ticks.
pub(crate) fn session_executor() -> SessionExecutor {
    EXECUTOR.with(Cell::get).unwrap_or({
        // A web build without shared memory has no thread to run one on.
        let threadless = cfg!(all(target_family = "wasm", not(target_feature = "atomics")));
        if threadless || dev_run() {
            SessionExecutor::Inline
        } else {
            SessionExecutor::Thread
        }
    })
}

/// Whether this thread runs under a dev session (`viso run`), whose tools —
/// the editor, the inspector, the profiler panels — reach into its games. A
/// release build never does.
pub(crate) fn dev_run() -> bool {
    viso_view::session_history().is_some()
}

/// A VM over `module` linked against `natives` with the package's
/// capabilities and running `native` when given.
pub(crate) fn link_bare(
    module: &Rc<Module>,
    natives: &Natives,
    native: Option<&'static NativeCode>,
) -> Result<Vm, String> {
    let grant: Vec<&str> = module.capabilities().iter().map(|c| &**c).collect();
    let mut vm = Vm::new(Rc::clone(module), Budget::default());
    vm.link(natives, &grant).map_err(|e| e.to_string())?;
    if let Some(native) = native {
        vm.install_native(native).map_err(|e| e.to_string())?;
    }
    Ok(vm)
}

/// What a key loaded as: its blob, none, or why it did not load.
type Loaded = Result<Option<Vec<u8>>, String>;

/// The store a simulation thread persists through: the values the main
/// thread loaded, and a channel back to it for the writes.
#[derive(Clone)]
struct Mailbox {
    loaded: Arc<Mutex<BTreeMap<String, Loaded>>>,
    writes: mpsc::Sender<(String, Vec<u8>)>,
}

impl PersistStore for Mailbox {
    fn load(&mut self, key: &str) -> Result<Option<Vec<u8>>, String> {
        let loaded = self.loaded.lock().unwrap_or_else(|p| p.into_inner());
        loaded.get(key).cloned().unwrap_or(Ok(None))
    }

    fn store(&mut self, key: &str, blob: Vec<u8>) {
        // A build the reload brings loads what was written since.
        self.loaded
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(key.to_owned(), Ok(Some(blob.clone())));
        let _ = self.writes.send((key.to_owned(), blob));
    }

    /// The writes are on their way to the app's store, which the main
    /// thread flushes.
    fn flush(&mut self) -> Result<(), String> {
        Ok(())
    }
}

impl Mailbox {
    /// Loads the `@persist` keys of `module`, and the player's settings,
    /// not loaded yet from `store`.
    fn preload(&self, module: &Module, store: &mut SharedStore) {
        let mut loaded = self.loaded.lock().unwrap_or_else(|p| p.into_inner());
        let keys = module.systems().iter().flat_map(|s| s.persist.iter());
        let keys = keys.map(|slot| &*slot.key).chain(viso_game::SETTINGS_KEYS);
        for key in keys {
            if !loaded.contains_key(key) {
                loaded.insert(key.to_owned(), store.load(key));
            }
        }
    }
}

/// The app's store, the mailbox the simulation persists through, and the
/// writes on their way back.
struct Persisted {
    store: SharedStore,
    mailbox: Mailbox,
    writes: mpsc::Receiver<(String, Vec<u8>)>,
}

/// A game running on a simulation thread.
pub(crate) struct Threaded {
    pub(crate) sim: SimThread,
    persisted: Option<Persisted>,
    natives: Arc<Natives>,
}

impl Threaded {
    /// Starts `module`'s game on a simulation thread.
    ///
    /// # Errors
    ///
    /// Why the module did not link or the start faulted.
    pub(crate) fn start(
        module: &Rc<Module>,
        natives: &Arc<Natives>,
        native: Option<&'static NativeCode>,
    ) -> Result<Threaded, String> {
        let persisted = viso_view::installed_persistence().map(|mut store| {
            let (tx, writes) = mpsc::channel();
            let mailbox = Mailbox {
                loaded: Arc::default(),
                writes: tx,
            };
            mailbox.preload(module, &mut store);
            Persisted {
                store,
                mailbox,
                writes,
            }
        });
        let make = make_vm(module, natives, native, persisted.as_ref());
        // A threaded web build's simulation runs on a Web Worker.
        #[cfg(all(target_family = "wasm", target_feature = "atomics"))]
        SimThread::set_spawner(|name, job| viso_platform::thread::spawn(name, job));
        let mut sim = SimThread::spawn(make, |vm| {
            let module = Rc::clone(vm.module());
            Scheduler::with_plugins(vm, viso_game::DEFAULT_SEED, crate::plugins::installed())
                .map_err(|e| match e {
                    GameError::Fault(fault) => describe_fault(&module, &fault),
                    other => other.to_string(),
                })
        })?;
        sim.present_with(crate::plugins::installed());
        Ok(Threaded {
            sim,
            persisted,
            natives: Arc::clone(natives),
        })
    }

    /// Swaps in `module`'s build on both threads, waiting for the
    /// simulation to take it: a reload of a release session, rare.
    ///
    /// # Errors
    ///
    /// Why either side refused it: the game runs on as it was.
    pub(crate) fn reload(&mut self, module: &Rc<Module>) -> Result<(), String> {
        if let Some(persisted) = &mut self.persisted {
            persisted.mailbox.preload(module, &mut persisted.store);
        }
        let make = make_vm(module, &self.natives, None, self.persisted.as_ref());
        self.sim.reload(make);
        self.sim.catch_up();
        match self.sim.take_reload_errors().into_iter().next() {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    /// Hands the `@persist` writes the simulation sent to the app's store.
    pub(crate) fn apply_writes(&mut self) {
        if let Some(persisted) = &mut self.persisted {
            while let Ok((key, blob)) = persisted.writes.try_recv() {
                persisted.store.store(&key, blob);
            }
        }
    }

    /// Stores every `@persist` state that changed and makes the app's store
    /// durable, waiting for the simulation thread: what a suspend must do.
    /// Returns what did not load or store.
    pub(crate) fn suspend(&mut self) -> Vec<PersistReport> {
        let mut reports = self.sim.with(|game| {
            game.suspend();
            game.take_persist_reports()
        });
        self.apply_writes();
        if let Some(persisted) = &mut self.persisted
            && let Err(message) = persisted.store.flush()
        {
            reports.push(PersistReport {
                key: "".into(),
                code: "E9111",
                message: format!("persisted state was not stored: {message}"),
            });
        }
        reports
    }
}

impl Drop for Threaded {
    /// Stops the simulation and waits for it, so the game's last `@persist`
    /// writes are sent, then hands them to the app's store and makes it
    /// durable, as an inline session's drop does.
    fn drop(&mut self) {
        self.sim.stop();
        self.apply_writes();
        if let Some(persisted) = &mut self.persisted {
            let _ = persisted.store.flush();
        }
    }
}

/// How each side of a threaded game makes its VM: `module` decoded from its
/// encoding, linked as the session links, persisting through the mailbox.
fn make_vm(
    module: &Module,
    natives: &Arc<Natives>,
    native: Option<&'static NativeCode>,
    persisted: Option<&Persisted>,
) -> MakeVm {
    let bytes: Arc<[u8]> = module.encode().into();
    let natives = Arc::clone(natives);
    let mailbox = persisted.map(|p| p.mailbox.clone());
    Arc::new(move || {
        let module = Rc::new(Module::decode(&bytes).map_err(|e| e.to_string())?);
        let mut vm = link_bare(&module, &natives, native)?;
        if let Some(mailbox) = &mailbox {
            vm.services_mut().insert(Persist::new(mailbox.clone()));
        }
        Ok(vm)
    })
}
