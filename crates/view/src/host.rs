//! The component instance a view's handlers run against.

use std::cell::RefCell;
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::Duration;

use viso_behavior::aot::{NativeCode, NativeCodeMismatch};
use viso_behavior::event::{EventAsks, EventControl};
use viso_behavior::native::{NativeLibrary, Natives, SchemaConflict, Services};
use viso_behavior::persist::{PERSIST_CAPABILITY, Persist, PersistReport, Persistence};
use viso_behavior::shell::WindowAsks;
use viso_behavior::{
    Budget, ChunkKind, ComponentEffect, Event, Fault, FaultKind, Instance, LoadError, Module,
    Start, Text, Value, Vm,
};
use viso_ende::DecodeError;
use viso_schema::view::SessionRead;
use viso_ui::adaptive::{AdaptiveEnv, AnchorId, EnvField};
use viso_ui::context::UpdateCx;
use viso_ui::resource::ResourceId;
use viso_ui::shader::BrushProgram;
use viso_ui::shared_state::SharedStates;
use viso_ui::{
    AssetBytes, EventCx, NodeId, NodeStore, StateId, StateStore, StateValue, StructureHookId,
    TaskFuture, TaskId,
};

use crate::control::ControlKind;
use crate::env::env_value;
use crate::input::{HostRoutes, MountedInput};
use crate::kinds::Kind;
use crate::regions::{LocalTemplate, Mounted, RegionNode};
use crate::scope::{Locals, Scope};
use crate::session::{SharedSession, WeakSession};
use crate::tasks::Tasks;

/// Where a view's state cells are read and written, and its tasks spawned: the
/// [`StateStore`] outside a dispatch, the [`EventCx`] during one (whose writes
/// are deferred to the flush), the [`UpdateCx`] of a task's continuation.
pub trait StateCells {
    /// The current value of cell `id`, `None` for a stale id.
    fn get(&self, id: StateId) -> Option<StateValue>;
    /// Writes cell `id`, returning whether the id was live.
    fn set(&mut self, id: StateId, value: StateValue) -> bool;
    /// Has what reads cell `id` read it again, its value unchanged: the
    /// state it mirrors changed below what the cell shows (an `i64` past
    /// `i32`, an `f64` finer than `f32`). Returns whether the id was live;
    /// cells that keep no readers ignore it.
    fn touch(&mut self, id: StateId) -> bool {
        let _ = id;
        false
    }
    /// The adaptive environment the view's `env` reads see.
    fn env(&self) -> &AdaptiveEnv;
    /// A number that rises with every change to what [`get`](Self::get)
    /// returns, `None` where the cells keep none: a host that saw it copies no
    /// cell again while it stands.
    fn epoch(&self) -> Option<u64> {
        None
    }
    /// Runs `future` as a UI task owned by `owner`; `None` where no task can
    /// run, or when `owner` was freed.
    fn spawn(&mut self, owner: NodeId, future: TaskFuture) -> Option<TaskId> {
        let _ = (owner, future);
        None
    }
    /// Drops the UI task `id`.
    fn cancel_task(&mut self, id: TaskId) {
        let _ = id;
    }
    /// The values of the window's `@shared` states; `None` where the cells
    /// keep none, and no state is shared.
    fn shared(&self) -> Option<&SharedStates> {
        None
    }
    /// The values of the window's `@shared` states, to link and publish.
    fn shared_mut(&mut self) -> Option<&mut SharedStates> {
        None
    }
    /// Asks the window the cells belong to to show `title`; cells of no
    /// window let it go.
    fn ask_window_title(&mut self, title: String) {
        let _ = title;
    }
    /// The input event a dispatch through these cells runs for: the
    /// handlers of one event commit as one transaction. `None` outside an
    /// input event, where each dispatch is its own.
    fn event(&self) -> Option<u64> {
        None
    }
}

impl StateCells for StateStore {
    fn epoch(&self) -> Option<u64> {
        Some(StateStore::epoch(self))
    }

    fn get(&self, id: StateId) -> Option<StateValue> {
        StateStore::get(self, id)
    }

    fn set(&mut self, id: StateId, value: StateValue) -> bool {
        StateStore::set(self, id, value)
    }

    fn touch(&mut self, id: StateId) -> bool {
        StateStore::touch(self, id)
    }

    fn env(&self) -> &AdaptiveEnv {
        StateStore::env(self)
    }

    fn shared(&self) -> Option<&SharedStates> {
        Some(StateStore::shared(self))
    }

    fn shared_mut(&mut self) -> Option<&mut SharedStates> {
        Some(StateStore::shared_mut(self))
    }

    fn ask_window_title(&mut self, title: String) {
        StateStore::ask_window_title(self, title);
    }
}

impl StateCells for EventCx<'_> {
    fn epoch(&self) -> Option<u64> {
        Some(self.state_epoch())
    }

    fn get(&self, id: StateId) -> Option<StateValue> {
        EventCx::get(self, id)
    }

    fn set(&mut self, id: StateId, value: StateValue) -> bool {
        EventCx::set(self, id, value)
    }

    fn touch(&mut self, id: StateId) -> bool {
        self.__touch(id)
    }

    fn env(&self) -> &AdaptiveEnv {
        EventCx::env(self)
    }

    fn spawn(&mut self, owner: NodeId, future: TaskFuture) -> Option<TaskId> {
        Some(self.__spawn_for(owner, future))
    }

    fn cancel_task(&mut self, id: TaskId) {
        EventCx::cancel_task(self, id);
    }

    fn shared(&self) -> Option<&SharedStates> {
        Some(EventCx::__shared_states(self))
    }

    fn shared_mut(&mut self) -> Option<&mut SharedStates> {
        Some(EventCx::__shared_states_mut(self))
    }

    fn ask_window_title(&mut self, title: String) {
        EventCx::set_window_title(self, title);
    }

    fn event(&self) -> Option<u64> {
        self.__event()
    }
}

impl StateCells for UpdateCx<'_> {
    fn epoch(&self) -> Option<u64> {
        Some(self.state_epoch())
    }

    fn get(&self, id: StateId) -> Option<StateValue> {
        UpdateCx::get(self, id)
    }

    fn set(&mut self, id: StateId, value: StateValue) -> bool {
        UpdateCx::set(self, id, value)
    }

    fn touch(&mut self, id: StateId) -> bool {
        self.__touch(id)
    }

    fn env(&self) -> &AdaptiveEnv {
        UpdateCx::env(self)
    }

    fn spawn(&mut self, owner: NodeId, future: TaskFuture) -> Option<TaskId> {
        self.__spawn_for(owner, future)
    }

    fn cancel_task(&mut self, id: TaskId) {
        UpdateCx::cancel_task(self, id);
    }

    fn shared(&self) -> Option<&SharedStates> {
        Some(UpdateCx::__shared_states(self))
    }

    fn shared_mut(&mut self) -> Option<&mut SharedStates> {
        Some(UpdateCx::__shared_states_mut(self))
    }

    fn ask_window_title(&mut self, title: String) {
        UpdateCx::set_window_title(self, title);
    }
}

/// Why a [`ViewHost`] could not be created.
#[derive(Debug)]
pub enum HostError {
    /// The module bytes did not decode or verify.
    Load(LoadError),
    /// The module has no component of this name.
    NoComponent(String),
    /// A native import did not link against the host's libraries.
    Link(SchemaConflict),
    /// A shader of the view is not a packed brush.
    Shader(DecodeError),
    /// The compiled code was lowered from another build of the module.
    Native(NativeCodeMismatch),
}

impl fmt::Display for HostError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            HostError::Load(error) => write!(f, "the behavior module does not load: {error}"),
            HostError::NoComponent(name) => {
                write!(f, "the behavior module has no component `{name}`")
            }
            HostError::Link(conflict) => write!(f, "the behavior module does not link: {conflict}"),
            HostError::Shader(error) => write!(f, "a shader of the view does not load: {error}"),
            HostError::Native(mismatch) => {
                write!(f, "the view's compiled code is stale: {mismatch}")
            }
        }
    }
}

impl std::error::Error for HostError {}

/// How a state slot reaches its UI cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Link {
    /// The cell holds the state's value.
    Mirror(StateId),
    /// The cell holds a revision of a state only the instance holds.
    Track(StateId),
    /// The cell holds the revision of the `env` field the slot reads; see
    /// [`EnvLink`].
    Env(StateId),
    /// The cell holds the revision of the session read the slot holds; see
    /// [`SessionLink`].
    Session(StateId),
}

/// A state slot holding a read of the session the view's root runs, filled
/// from the value the session keeps whenever the read's revision cell has
/// moved since the last fill.
#[derive(Debug, Clone)]
struct SessionLink {
    slot: u32,
    query: SessionRead,
    cell: StateId,
    /// The revision the slot was last filled at.
    seen: Option<StateValue>,
}

/// A state slot holding an `env` field, filled from the environment before a
/// call whenever the field's revision cell has moved since the last fill.
#[derive(Debug, Clone, Copy)]
struct EnvLink {
    slot: u32,
    field: EnvField,
    /// Where an anchored field resolves.
    anchor: Option<AnchorId>,
    cell: StateId,
    /// The revision the slot was last filled at.
    seen: Option<StateValue>,
}

/// One mounted component's behavior: its instance on the VM, the UI state cell
/// each of its states is mirrored into, and its view's handler table.
///
/// The UI state store is the authoritative copy of every mirrored state. Before
/// a handler runs, the host copies each mirrored cell into the instance; after
/// it commits, the host writes back exactly the slots the handler wrote. A state
/// the store cannot hold (a string, a list) lives only in the instance and is
/// *tracked* instead: its UI cell holds a revision the host raises after each
/// committed write, so the bindings and regions that read it still see the
/// change.
///
/// The states of an instance a control-flow region mounts have no cell of the
/// view: each mount of the region content keeps its own values, which the host
/// loads into the instance before every call in that content's [`Scope`] and
/// stores back after a committed write.
///
/// A slot holding an `env` field is filled from the environment, its VM value
/// rebuilt only when the field's revision cell moves; one holding a session
/// read from the value the session keeps, when the read's cell moves.
///
/// A handler fault rolls its transaction back, is kept as
/// [`last_fault`](Self::last_fault), and never unwinds into the event router.
pub struct ViewHost {
    pub(crate) vm: Vm,
    /// The libraries the VM is linked against.
    natives: Arc<Natives>,
    /// The module compiled to Rust the VM runs, when it runs one.
    native: Option<&'static NativeCode>,
    pub(crate) instance: Instance,
    /// The instance's creation fault, if any; every dispatch then reports it
    /// instead of running against a partial instance.
    broken: Option<Fault>,
    /// The handler chunks, by handler index.
    handlers: Box<[u32]>,
    /// The UI cell linked to each state slot.
    pub(crate) mirror: Vec<Option<Link>>,
    /// Reused call arguments: the payload, then the region bindings.
    args: Vec<Value>,
    /// Reused list of slots a dispatch wrote.
    pub(crate) written: Vec<usize>,
    /// The cells' epoch and the instance's revision when the mirrored slots
    /// last matched their cells: while both stand, a sync copies none.
    synced: Option<(u64, u64)>,
    pub(crate) fault: Option<Fault>,
    /// The input event the last dispatches ran for, and whether one of its
    /// handlers faulted: its handlers commit as one transaction.
    event: Option<(u64, bool)>,
    pub(crate) events: Vec<Event>,
    /// Where the component's events go in place of `events`, once set.
    event_sink: Option<Box<dyn FnMut(Event)>>,
    /// The cells the view's mounted regions allocated: each region mount's
    /// pulse cell, and the region content mounts keeping instance states.
    regions: RegionCells,
    /// The structure hook re-delivering the values the view's static nodes
    /// show, replaced when they mount again.
    values: Option<StructureHookId>,
    /// The static nodes showing a value of the view, and what each shows.
    pub(crate) shown: Vec<crate::values::Shown>,
    /// The value each control with a value its own input edits last
    /// reported, until its value seeds it again: what the control holds as
    /// the value arrives.
    typed: Vec<(NodeId, Value)>,
    /// The tooltip parts each `Tooltip` node hands its samples to.
    tips: Vec<(NodeId, viso_ui::tooltip::TooltipParts)>,
    /// The ring each `RadialMenu` node hands its samples to.
    radials: Vec<(NodeId, viso_ui::radial_menu::RadialParts)>,
    /// The menus of the view's `Menu`, `ContextMenu` and `MenuBar` nodes.
    pub(crate) menus: crate::values::menus::Menus,
    /// The slots holding `env` fields.
    env: Vec<EnvLink>,
    /// The environment anchor of each static component root that reads an
    /// anchored field.
    anchors: Vec<(NodeId, AnchorId)>,
    /// The slots holding session reads.
    reads: Vec<SessionLink>,
    /// The links a reload replaced, whose cells the new build's reads of the
    /// same queries take over.
    replaced_reads: Vec<SessionLink>,
    /// The session the view's root runs, once the view observes it.
    session: Option<WeakSession>,
    /// The nodes the view's effects are mounted on.
    effect_owners: Vec<NodeId>,
    /// The reload generation.
    pub(crate) epoch: u64,
    /// The shared host itself, which the view's tasks hand their results
    /// back to; dangling for a host never [shared](Self::shared).
    pub(crate) this: Weak<RefCell<ViewHost>>,
    /// The view's root node, which owns the tasks started outside region
    /// content.
    pub(crate) root: Option<NodeId>,
    pub(crate) tasks: Tasks,
    /// The loads and cache of each `ResourceScope::shared` resource, by
    /// pool.
    pub(crate) pools: Vec<Rc<RefCell<crate::resources::Store>>>,
    /// The resources mounted, which a `reload()` finds by their state.
    pub(crate) resources: Vec<std::rc::Weak<crate::resources::Resource>>,
    persist: Persisting,
    /// Whether a store of the changed `@persist` states is waiting out
    /// [`PERSIST_DELAY`].
    persist_due: bool,
    persist_reports: Vec<PersistReport>,
    /// The encoded bytes of each asset the view can show, by resource,
    /// ascending.
    assets: Vec<(ResourceId, AssetBytes)>,
    /// The view's shader table: the program of each shader its shader views
    /// paint with, by index.
    shaders: Vec<Arc<BrushProgram>>,
    /// The nodes its actions and handlers reach as a `NodeRef`, and what they
    /// ask of them.
    pub(crate) nodes: crate::nodes::NodeRefs,
    /// The routes each node whose parts the framework builds reports
    /// through, and the scope they run in: its parts fire them.
    sinks: Vec<Sink>,
    /// The tours the view holds and their steps.
    pub(crate) tours: crate::tours::Tours,
    /// The nodes that hear the links and files the app is asked to open,
    /// each with those routes and the scope they run in.
    opens: Vec<Sink>,
    /// Whether the view registered its hook for what the app opens with
    /// the tree.
    hears_opens: bool,
    /// The root inputs Rust gave the view, each read through its cell.
    inputs: Vec<InputLink>,
    /// Its `@shared` states, each linked to the key it shares.
    pub(crate) shared: Vec<crate::shared_state::SharedSlotLink>,
    /// The implementations of the Rust widgets its nodes name.
    widgets: Vec<&'static crate::widget::WidgetImpl>,
    /// The kinds of control its nodes are.
    kinds: &'static [&'static Kind],
}

/// A root input: its name and value, the cell its readers depend on and, for
/// a navigator, the stack behind it. Its slot is `None` while the component
/// declares no input of its name, as a reload renaming it leaves it, kept for
/// the reload declaring it again.
struct InputLink {
    slot: Option<u32>,
    name: Text,
    value: Value,
    cell: StateId,
    navigator: Option<Rc<dyn HostRoutes>>,
    /// The navigator's revision the instance last derived from.
    seen: Option<StateValue>,
}

/// The routes a node whose parts the framework builds reports through.
struct Sink {
    node: NodeId,
    routes: Box<[crate::attach::Route]>,
    scope: Scope,
}

/// How long a view waits after a write to a `@persist` state before it
/// stores the states that changed: the writes in between, a drag's or a
/// typist's, coalesce into one encode and one write, as a game stores at most
/// once a second. A suspend, and the view going, store what is left at once.
const PERSIST_DELAY: Duration = Duration::from_secs(1);

/// Where a view's `@persist` states load from and are stored, decided at the
/// first [`ViewHost::load_persisted`].
#[derive(Debug, Default)]
enum Persisting {
    /// Not mounted yet.
    #[default]
    Unmounted,
    /// The host had no [`Persist`] service when it mounted.
    Absent,
    /// The view is not granted `storage.persist`; holds the states already
    /// reported.
    Denied(Vec<Text>),
    /// The store, taken from the host's [`Persist`] service.
    Active(Persistence),
}

/// The UI cells a view's regions allocate while it runs, released with the
/// view.
#[derive(Debug, Default)]
struct RegionCells {
    /// Whether regions are mounted under the view's nodes.
    mounted: bool,
    /// The structure hook of each region mount, removed with the view.
    hooks: Vec<StructureHookId>,
    /// The content each hook keeps mounted, read by [`ViewHost::region_nodes`].
    mounts: Vec<Weak<RefCell<Mounted>>>,
    pulses: Vec<StateId>,
    locals: Vec<Weak<Locals>>,
    /// The length at which [`locals`](Self::locals) next drops its dead
    /// entries.
    prune: usize,
    /// How many preserved branches the view keeps switched away at once;
    /// `None` keeps the most recent instance of each.
    preserve_budget: Option<usize>,
    /// The order preserved branches were switched away in: the stamp the
    /// next one takes.
    parked: u64,
}

impl ViewHost {
    /// A host for component `component` of `module`, linked against the
    /// standard natives with the capabilities the module's package is granted.
    ///
    /// A fault while running the state initializers does not fail creation: the
    /// host keeps it and reports it from every dispatch.
    pub fn new(module: Rc<Module>, component: &str) -> Result<ViewHost, HostError> {
        let grant: Vec<&str> = module.capabilities().iter().map(|c| &**c).collect();
        ViewHost::with_capabilities(Rc::clone(&module), component, &grant)
    }

    /// A host for component `component` of `module` granted exactly
    /// `capabilities`, whatever the package asks for: a preview of generated
    /// code runs with [`PREVIEW_CAPABILITIES`](viso_behavior::native::PREVIEW_CAPABILITIES)
    /// plus what its user grants. A handler calling a native outside the grant
    /// faults with `E6103` and rolls back; the host keeps running.
    pub fn with_capabilities(
        module: Rc<Module>,
        component: &str,
        capabilities: &[&str],
    ) -> Result<ViewHost, HostError> {
        ViewHost::linked(module, component, Natives::standard(), capabilities, None)
    }

    /// A host for component `component` of `module` running `native`, the
    /// module compiled to Rust, in place of the interpreter — from its state
    /// initializers on — granted what the module's package is granted.
    ///
    /// # Errors
    ///
    /// [`HostError::Native`] when `native` was lowered from another build of
    /// the module.
    pub fn with_native(
        module: Rc<Module>,
        component: &str,
        native: &'static NativeCode,
    ) -> Result<ViewHost, HostError> {
        let grant: Vec<&str> = module.capabilities().iter().map(|c| &**c).collect();
        ViewHost::linked(
            Rc::clone(&module),
            component,
            Natives::standard(),
            &grant,
            Some(native),
        )
    }

    /// A host for component `component` of `module` linked against
    /// `natives` — the standard libraries and those of the native packages
    /// the module calls ([`Natives::shared`]) — granted exactly
    /// `capabilities`, running `native` in place of the interpreter when
    /// given.
    ///
    /// # Errors
    ///
    /// [`HostError::Link`] when a native the module imports is not among
    /// `natives` or was compiled against another schema, and as
    /// [`with_native`](Self::with_native).
    pub fn linked(
        module: Rc<Module>,
        component: &str,
        natives: Arc<Natives>,
        capabilities: &[&str],
        native: Option<&'static NativeCode>,
    ) -> Result<ViewHost, HostError> {
        ViewHost::linked_with(module, component, natives, capabilities, native, Vec::new())
    }

    /// [`linked`](Self::linked), the component instantiated with `inputs`,
    /// each an input slot and its value.
    pub fn linked_with(
        module: Rc<Module>,
        component: &str,
        natives: Arc<Natives>,
        capabilities: &[&str],
        native: Option<&'static NativeCode>,
        inputs: Vec<(usize, Value)>,
    ) -> Result<ViewHost, HostError> {
        let vm = ViewHost::linked_vm(&module, &natives, capabilities, native)?;
        ViewHost::assemble(
            module,
            component,
            natives,
            vm,
            native,
            inputs,
            crate::kinds::ALL,
        )
    }

    /// An interpreter of `module` linked against `natives` granted
    /// `capabilities`, running `native` in place of the interpreter when
    /// given.
    fn linked_vm(
        module: &Rc<Module>,
        natives: &Natives,
        capabilities: &[&str],
        native: Option<&'static NativeCode>,
    ) -> Result<Vm, HostError> {
        let mut vm = Vm::new(Rc::clone(module), Budget::default());
        vm.link(natives, capabilities).map_err(HostError::Link)?;
        if let Some(native) = native {
            vm.install_native(native).map_err(HostError::Native)?;
        }
        Ok(vm)
    }

    /// A host for component `component` of `module`, the view this host runs
    /// as a hot reload rebuilt it: linked against this host's libraries with
    /// its grant, which an edit cannot widen, given the root inputs Rust gave
    /// this one, each matched by name, and its Rust widgets. An input the
    /// component no longer declares is kept for a reload declaring it again.
    ///
    /// # Errors
    ///
    /// As [`linked`](Self::linked).
    pub fn successor(&self, module: Rc<Module>, component: &str) -> Result<ViewHost, HostError> {
        let grant: Vec<&str> = self.capabilities().iter().map(|c| &**c).collect();
        let layout = module.component(component).map(|at| module.layout(at));
        let given: Vec<(Option<usize>, &InputLink)> = self
            .inputs
            .iter()
            .map(|link| (layout.and_then(|l| l.input(&link.name)), link))
            .collect();
        let values = given
            .iter()
            .filter_map(|&(slot, link)| Some((slot?, link.value.clone())))
            .collect();
        let mut next = ViewHost::linked_with(
            Rc::clone(&module),
            component,
            Arc::clone(&self.natives),
            &grant,
            None,
            values,
        )?;
        next.widgets.clone_from(&self.widgets);
        next.inputs = given
            .into_iter()
            .map(|(slot, link)| InputLink {
                slot: slot.map(|slot| slot as u32),
                name: link.name.clone(),
                value: link.value.clone(),
                cell: link.cell,
                navigator: link.navigator.clone(),
                seen: None,
            })
            .collect();
        Ok(next)
    }

    /// [`linked_with`](Self::linked_with) on `vm`, an interpreter of
    /// `module` linked against `natives`, for nodes of just `kinds`.
    fn assemble(
        module: Rc<Module>,
        component: &str,
        natives: Arc<Natives>,
        mut vm: Vm,
        native: Option<&'static NativeCode>,
        inputs: Vec<(usize, Value)>,
        kinds: &'static [&'static Kind],
    ) -> Result<ViewHost, HostError> {
        let index = module
            .component(component)
            .ok_or_else(|| HostError::NoComponent(component.to_owned()))?;
        let layout = module.layout(index);
        let handlers = layout.handlers.clone();
        let states = layout.states.len();
        if let Some(clipboard) = crate::clipboard::service() {
            vm.services_mut().insert(clipboard);
        }
        if let Some(appearance) = crate::appearance::service() {
            vm.services_mut().insert(appearance);
        }
        if let Some(shell) = crate::shell::service() {
            vm.services_mut().insert(shell);
        }
        vm.services_mut().insert(crate::dialog::service());
        vm.services_mut().insert(WindowAsks::default());
        if let Some(timers) = crate::timers::service() {
            vm.services_mut().insert(timers);
        }
        let (instance, broken) = match vm.instantiate(index, inputs) {
            Ok(instance) => (instance, None),
            Err(fault) => (Instance::detached(), Some(fault)),
        };
        Ok(ViewHost {
            vm,
            natives,
            native,
            instance,
            broken,
            handlers,
            mirror: vec![None; states],
            args: Vec::new(),
            written: Vec::new(),
            synced: None,
            fault: None,
            event: None,
            events: Vec::new(),
            event_sink: None,
            regions: RegionCells::default(),
            values: None,
            shown: Vec::new(),
            typed: Vec::new(),
            tips: Vec::new(),
            radials: Vec::new(),
            menus: Default::default(),
            env: Vec::new(),
            anchors: Vec::new(),
            reads: Vec::new(),
            replaced_reads: Vec::new(),
            session: None,
            effect_owners: Vec::new(),
            epoch: 0,
            this: Weak::new(),
            root: None,
            tasks: Tasks::default(),
            pools: Vec::new(),
            resources: Vec::new(),
            persist: Persisting::Unmounted,
            persist_due: false,
            persist_reports: Vec::new(),
            assets: Vec::new(),
            shaders: Vec::new(),
            widgets: Vec::new(),
            nodes: crate::nodes::NodeRefs::default(),
            sinks: Vec::new(),
            tours: crate::tours::Tours::default(),
            opens: Vec::new(),
            hears_opens: false,
            inputs: Vec::new(),
            shared: Vec::new(),
            kinds,
        })
    }

    /// Gives the view the encoded bytes of the assets it can show, which a
    /// node offers to its store the first time it shows one. A resource given
    /// again takes the newer bytes.
    pub fn set_assets(&mut self, assets: impl IntoIterator<Item = (ResourceId, AssetBytes)>) {
        for (id, bytes) in assets {
            match self.assets.binary_search_by_key(&id, |(id, _)| *id) {
                Ok(at) => self.assets[at].1 = bytes,
                Err(at) => self.assets.insert(at, (id, bytes)),
            }
        }
    }

    /// The encoded bytes of every asset the view ships, by resource.
    pub fn assets(&self) -> &[(ResourceId, AssetBytes)] {
        &self.assets
    }

    /// The encoded bytes of asset `id`, when the view can show it.
    pub fn asset_bytes(&self, id: ResourceId) -> Option<&AssetBytes> {
        let at = self.assets.binary_search_by_key(&id, |(id, _)| *id).ok()?;
        Some(&self.assets[at].1)
    }

    /// Gives the view its shader table, in the order its controls index it.
    pub fn set_shaders(&mut self, shaders: impl IntoIterator<Item = Arc<BrushProgram>>) {
        self.shaders.clear();
        self.shaders.extend(shaders);
    }

    /// The program of shader `index` of the view's table.
    pub fn shader(&self, index: u32) -> Option<&Arc<BrushProgram>> {
        self.shaders.get(index as usize)
    }

    /// The host, shared by the view's handlers, regions and tasks.
    pub fn shared(self) -> Rc<RefCell<ViewHost>> {
        Rc::new_cyclic(|this| {
            let mut host = self;
            host.this = Weak::clone(this);
            RefCell::new(host)
        })
    }

    /// A host for component `component` of the module encoded in `bytes`,
    /// running `native` when given (see [`with_native`](Self::with_native)).
    pub fn from_bytes(
        bytes: &[u8],
        component: &str,
        native: Option<&'static NativeCode>,
    ) -> Result<ViewHost, HostError> {
        let module = Rc::new(Module::decode(bytes).map_err(HostError::Load)?);
        match native {
            Some(native) => ViewHost::with_native(module, component, native),
            None => ViewHost::new(module, component),
        }
    }

    /// The module the host runs.
    pub fn module(&self) -> &Rc<Module> {
        self.vm.module()
    }

    /// The module compiled to Rust the host runs, when it runs one; the session
    /// the view starts runs it too.
    pub fn native(&self) -> Option<&'static NativeCode> {
        self.native
    }

    /// Whether the host runs every chunk of its module that has a body as
    /// compiled code, interpreting none.
    pub fn runs_native(&self) -> bool {
        let module = self.vm.module();
        (0..module.chunks().len() as u32)
            .all(|c| !module.chunk(c).body.exists() || self.vm.is_native(c))
    }

    /// The libraries the host's natives are linked against.
    pub fn natives(&self) -> &Arc<Natives> {
        &self.natives
    }

    /// The capabilities the host's natives are linked with.
    pub fn capabilities(&self) -> &[Box<str>] {
        self.vm.grant()
    }

    /// The host services its natives use, such as the clipboard.
    pub fn services_mut(&mut self) -> &mut Services {
        self.vm.services_mut()
    }

    /// The component's state slot named `name`.
    pub fn state_slot(&self, name: &str) -> Option<usize> {
        let index = self.instance.component()?;
        self.module().layout(index).state(name)
    }

    /// The instance's current value of state slot `slot`.
    pub fn state(&self, slot: usize) -> Option<&Value> {
        self.instance.states().get(slot)
    }

    /// The cell linked to state slot `slot`: the one holding its value or
    /// tracking its revision.
    pub fn linked_cell(&self, slot: usize) -> Option<StateId> {
        match self.mirror.get(slot)?.as_ref()? {
            Link::Mirror(id) | Link::Track(id) => Some(*id),
            Link::Env(_) | Link::Session(_) => None,
        }
    }

    /// The authoritative value of state slot `slot`: its mirrored cell's in
    /// `cells`, or the instance's for a slot no cell mirrors.
    pub fn current(&self, slot: usize, cells: &dyn StateCells) -> Option<Value> {
        match self.mirror.get(slot)? {
            Some(Link::Mirror(id)) => {
                let cell = cells.get(*id)?;
                // The instance's while the cell shows it: it holds what a
                // cell narrower than the state rounds or saturates.
                match self.instance.states().get(slot) {
                    Some(held) if cell_value(held, cell) == Some(cell) => Some(held.clone()),
                    _ => vm_value(cell),
                }
            }
            Some(Link::Env(_)) => {
                let link = self.env.iter().find(|link| link.slot as usize == slot)?;
                Some(env_value(link.field, cells.env(), link.anchor))
            }
            Some(Link::Session(_)) => {
                let link = self.reads.iter().find(|link| link.slot as usize == slot)?;
                let session = self.session.as_ref()?.upgrade()?;
                let session = session.try_borrow().ok()?;
                session.value(&link.query).cloned()
            }
            _ => self.instance.states().get(slot).cloned(),
        }
    }

    /// Sets the instance's state slot `slot`, as a hot reload carries a value
    /// into a new instance. Returns `false` for a slot out of range.
    pub fn set_state(&mut self, slot: usize, value: Value) -> bool {
        if slot >= self.instance.states().len() {
            return false;
        }
        self.put_state(slot, value);
        self.instance.clear_dirty();
        true
    }

    /// Sets the instance's state slot `slot` outside a transaction.
    fn put_state(&mut self, slot: usize, value: Value) {
        self.instance.set_state(slot, value);
        self.synced = None;
    }

    /// Runs chunk `chunk`, a record field default or a `fn`, with `args`
    /// against the instance, and returns its value. Nothing it does is kept:
    /// it writes no state and its events are dropped.
    pub fn run(&mut self, chunk: u32, args: &[Value]) -> Result<Value, Fault> {
        if let Some(fault) = &self.broken {
            return Err(fault.clone());
        }
        let callable = self
            .module()
            .chunks()
            .get(chunk as usize)
            .is_some_and(|c| matches!(c.kind, ChunkKind::FieldDefault | ChunkKind::Fn));
        if !callable {
            return Err(Fault {
                kind: FaultKind::Internal,
                at: None,
                message: format!("chunk {chunk} is not a function"),
            });
        }
        let result = self.vm.call(&mut self.instance, chunk, args);
        self.instance.clear_dirty();
        result.map(|outcome| outcome.value)
    }

    /// The value of the package's theme `name`, which
    /// [`set_theme`](crate::set_theme) switches the views to; `None` when the
    /// package declares no such theme.
    pub fn theme(&mut self, name: &str) -> Option<Result<Value, Fault>> {
        let chunk = self.module().theme(name)?;
        if let Some(fault) = &self.broken {
            return Some(Err(fault.clone()));
        }
        let result = self.vm.call(&mut self.instance, chunk, &[]);
        self.instance.clear_dirty();
        Some(result.map(|outcome| outcome.value))
    }

    /// The name of state slot `slot`, as its view declares it.
    pub fn state_name(&self, slot: usize) -> Option<&str> {
        let index = self.instance.component()?;
        self.module()
            .layout(index)
            .states
            .get(slot)
            .map(|name| &**name)
    }

    /// The state slot UI cell `id` mirrors or tracks, and its name: what a
    /// report about the cell names it by.
    pub fn cell_state(&self, id: StateId) -> Option<(usize, &str)> {
        let slot = self.mirror.iter().position(
            |link| matches!(link, Some(Link::Mirror(cell) | Link::Track(cell)) if *cell == id),
        )?;
        let index = self.instance.component()?;
        let name = self.module().layout(index).states.get(slot)?;
        Some((slot, name))
    }

    /// The name of the chunk entry `entry` of the view's handler table runs
    /// and, when it is written in the view's own file and carries its
    /// bytecode, the byte span its instructions cover there: where an
    /// effect body names its source.
    pub fn entry_source(&self, entry: u32) -> Option<(&str, Option<(u32, u32)>)> {
        let module = self.module();
        let layout = module.layout(self.instance.component()?);
        let chunk = module
            .chunks()
            .get(*layout.handlers.get(entry as usize)? as usize)?;
        let span = (chunk.module == 0)
            .then(|| chunk.body.code())
            .flatten()
            .and_then(|code| {
                let spans = code.spans.iter().filter(|span| span.end > span.start);
                spans.fold(None, |cover: Option<(u32, u32)>, span| {
                    Some(cover.map_or((span.start, span.end), |(start, end)| {
                        (start.min(span.start), end.max(span.end))
                    }))
                })
            });
        Some((&chunk.name, span))
    }

    /// Mirrors state slot `slot` into UI cell `id`. Returns `false`, mirroring
    /// nothing, for a slot out of range.
    pub fn mirror(&mut self, slot: usize, id: StateId) -> bool {
        self.link(slot, Link::Mirror(id))
    }

    /// Tracks state slot `slot`, a value no UI cell holds, through the integer
    /// revision cell `id`: the host raises it after every committed write of the
    /// slot. Returns `false`, tracking nothing, for a slot out of range.
    pub fn track(&mut self, slot: usize, id: StateId) -> bool {
        self.link(slot, Link::Track(id))
    }

    /// Reads root input `slot` through `input`'s cell. Returns `false`,
    /// linking nothing, for a slot out of range.
    pub(crate) fn link_input(&mut self, slot: usize, input: &MountedInput) -> bool {
        let Some(component) = self.instance.component() else {
            return false;
        };
        let Some(name) = self.module().layout(component).inputs.get(slot).cloned() else {
            return false;
        };
        self.inputs.push(InputLink {
            slot: Some(slot as u32),
            name,
            value: input.value.clone(),
            cell: input.cell,
            navigator: input.navigator.clone(),
            seen: None,
        });
        true
    }

    /// Gives root input `slot` the value `value`, as the page a split view's
    /// island stands in pushes it: what was derived from it is forgotten and
    /// the readers of its cell evaluate again. Returns whether it changed; a
    /// slot no Rust input links is left alone.
    pub fn push_input(&mut self, slot: usize, value: Value, cells: &mut dyn StateCells) -> bool {
        let Some(link) = self
            .inputs
            .iter_mut()
            .find(|i| i.slot == Some(slot as u32) && i.navigator.is_none())
        else {
            return false;
        };
        if link.value == value {
            return false;
        }
        link.value = value.clone();
        let cell = link.cell;
        self.instance.set_input(slot, value);
        if let Some(StateValue::Int(revision)) = cells.get(cell) {
            cells.set(cell, StateValue::Int(revision.wrapping_add(1)));
        }
        true
    }

    /// The navigator input `value` is a handle to.
    pub(crate) fn navigator(&self, value: &Value) -> Option<Rc<dyn HostRoutes>> {
        self.inputs
            .iter()
            .filter_map(|i| i.navigator.as_ref())
            .find(|n| n.is(value))
            .cloned()
    }

    /// Fills state slot `slot` with `env` field `field`, resolved for an
    /// anchored field at `anchor`, the root of the component instance that
    /// reads it. Returns `false`, linking nothing, for a slot out of range or
    /// an anchored field without an anchor.
    pub fn link_env(
        &mut self,
        slot: usize,
        field: EnvField,
        anchor: Option<NodeId>,
        states: &mut StateStore,
    ) -> bool {
        if slot >= self.mirror.len() {
            return false;
        }
        let (cell, anchor) = if field.anchored() {
            let Some(node) = anchor else {
                return false;
            };
            let anchor = match self.anchors.iter().find(|(n, _)| *n == node) {
                Some(&(_, anchor)) => anchor,
                None => {
                    let anchor = states.anchor_env(node, None);
                    self.anchors.push((node, anchor));
                    anchor
                }
            };
            (states.anchor_cell(anchor, field), Some(anchor))
        } else {
            (states.env_cell(field), None)
        };
        let Some(cell) = cell else {
            return false;
        };
        self.env.retain(|link| link.slot as usize != slot);
        self.env.push(EnvLink {
            slot: slot as u32,
            field,
            anchor,
            cell,
            seen: None,
        });
        self.link(slot, Link::Env(cell))
    }

    /// Releases each environment anchor no `env` slot resolves at any more,
    /// as relinking a reloaded view leaves the anchors of its old nodes.
    pub fn prune_env(&mut self, states: &mut StateStore) {
        let env = &self.env;
        self.anchors.retain(|&(_, anchor)| {
            let used = env.iter().any(|link| link.anchor == Some(anchor));
            if !used {
                states.release_anchor(anchor);
            }
            used
        });
    }

    /// The revision cell of each linked `env` and session slot, by ascending
    /// slot.
    pub(crate) fn env_cells(&self) -> Vec<(u32, StateId)> {
        let mut cells: Vec<(u32, StateId)> = self
            .env
            .iter()
            .map(|link| (link.slot, link.cell))
            .chain(self.reads.iter().map(|link| (link.slot, link.cell)))
            .collect();
        cells.sort_unstable_by_key(|&(slot, _)| slot);
        cells
    }

    /// Fills state slot `slot` with the session read `query`, refilled each
    /// time the session reports a new value. Returns `false`, linking
    /// nothing, for a slot out of range.
    pub fn link_session(
        &mut self,
        slot: usize,
        query: SessionRead,
        states: &mut StateStore,
    ) -> bool {
        if slot >= self.mirror.len() {
            return false;
        }
        if let Some(at) = self.reads.iter().position(|l| l.slot as usize == slot) {
            let link = self.reads.remove(at);
            self.replaced_reads.push(link);
        }
        let cell = match self.replaced_reads.iter().position(|l| l.query == query) {
            Some(at) => self.replaced_reads.swap_remove(at).cell,
            None => states.alloc(StateValue::Int(0)),
        };
        if let Some(session) = self.session.as_ref().and_then(Weak::upgrade)
            && let Ok(mut session) = session.try_borrow_mut()
        {
            session.observe(&query, cell);
        }
        self.reads.push(SessionLink {
            slot: slot as u32,
            query,
            cell,
            seen: None,
        });
        self.link(slot, Link::Session(cell))
    }

    /// Frees the cell of each session read a reload dropped.
    pub fn prune_session(&mut self, states: &mut StateStore) {
        let session = self.session();
        let mut running = session.as_ref().and_then(|s| s.try_borrow_mut().ok());
        for link in self.replaced_reads.drain(..) {
            if let Some(running) = &mut running {
                running.forget(link.cell);
            }
            states.free(link.cell);
        }
    }

    /// Unlinks every session slot and frees its cell, as unmounting the view
    /// does.
    pub fn release_session(&mut self, states: &mut StateStore) {
        self.prune_session(states);
        let session = self.session();
        let mut running = session.as_ref().and_then(|s| s.try_borrow_mut().ok());
        for link in self.reads.drain(..) {
            if let Some(Some(Link::Session(_))) = self.mirror.get(link.slot as usize) {
                self.mirror[link.slot as usize] = None;
            }
            if let Some(running) = &mut running {
                running.forget(link.cell);
            }
            states.free(link.cell);
        }
    }

    /// Lets the view read `session`, the session its root runs: every
    /// session slot observes its read, and the view's actions reach what the
    /// session lends.
    pub fn attach_session(&mut self, session: &SharedSession) {
        let Ok(mut running) = session.try_borrow_mut() else {
            return;
        };
        for link in &self.reads {
            running.observe(&link.query, link.cell);
        }
        running.lend(self.vm.services_mut());
        self.session = Some(Rc::downgrade(session));
    }

    /// The session the view's root runs, once the view observes it.
    pub fn session(&self) -> Option<SharedSession> {
        self.session.as_ref()?.upgrade()
    }

    /// Whether the view reads the session its root runs.
    pub fn reads_session(&self) -> bool {
        !self.reads.is_empty()
    }

    /// Unlinks every `env` slot and releases the view's environment anchors,
    /// as unmounting the view does.
    pub fn release_env(&mut self, states: &mut StateStore) {
        for link in self.env.drain(..) {
            if let Some(Some(Link::Env(_))) = self.mirror.get(link.slot as usize) {
                self.mirror[link.slot as usize] = None;
            }
        }
        for (_, anchor) in self.anchors.drain(..) {
            states.release_anchor(anchor);
        }
    }

    fn link(&mut self, slot: usize, link: Link) -> bool {
        match self.mirror.get_mut(slot) {
            Some(cell) => {
                *cell = Some(link);
                self.synced = None;
                true
            }
            None => false,
        }
    }

    /// Copies each mirrored cell, each `env` field whose revision moved, and
    /// each state `scope` keeps, into the instance. The mirrored cells are
    /// copied only when a cell or the instance changed since they last matched.
    pub(crate) fn sync(&mut self, scope: &Scope, cells: &dyn StateCells) {
        let now = cells.epoch().map(|epoch| (epoch, self.instance.revision()));
        if now.is_none() || now != self.synced {
            for (slot, link) in self.mirror.iter().enumerate() {
                let Some(Link::Mirror(id)) = *link else {
                    continue;
                };
                let Some(cell) = cells.get(id) else {
                    continue;
                };
                // A cell that shows what the instance holds is not copied
                // back over it: the instance holds it as exactly or more, as
                // an `i64` or `f64` state does what its 32-bit cell holds.
                let held = &self.instance.states()[slot];
                if cell_value(held, cell) == Some(cell) {
                    continue;
                }
                if let Some(value) = vm_value(cell) {
                    self.instance.set_state(slot, value);
                }
            }
            self.synced = now;
        }
        for link in &mut self.inputs {
            if link.navigator.is_none() {
                continue;
            }
            let revision = cells.get(link.cell);
            if revision.is_some() && revision == link.seen {
                continue;
            }
            link.seen = revision;
            if let Some(slot) = link.slot.map(|slot| slot as usize)
                && slot < self.instance.inputs().len()
            {
                self.instance.touch_input(slot);
            }
        }
        for link in &mut self.env {
            let revision = cells.get(link.cell);
            if revision.is_some() && revision == link.seen {
                continue;
            }
            link.seen = revision;
            if (link.slot as usize) < self.instance.states().len() {
                let value = env_value(link.field, cells.env(), link.anchor);
                self.instance.set_state(link.slot as usize, value);
            }
        }
        if !self.reads.is_empty() {
            let session = self.session.as_ref().and_then(Weak::upgrade);
            let session = session.as_ref().and_then(|s| s.try_borrow().ok());
            for link in &mut self.reads {
                let revision = cells.get(link.cell);
                if revision.is_some() && revision == link.seen {
                    continue;
                }
                let Some(value) = session.as_ref().and_then(|s| s.value(&link.query)) else {
                    continue;
                };
                link.seen = revision;
                if (link.slot as usize) < self.instance.states().len() {
                    self.instance.set_state(link.slot as usize, value.clone());
                }
            }
        }
        if !self.shared.is_empty() {
            self.refresh_shared(cells);
        }
        for locals in &scope.locals {
            locals.refresh(cells);
            let values = locals.values.borrow();
            for (&slot, value) in locals.slots.iter().zip(values.iter()) {
                if (slot as usize) < self.instance.states().len() {
                    self.instance.set_state(slot as usize, value.clone());
                }
            }
        }
    }

    /// The chunk of handler-table entry `entry`, which must be of `kind`, or
    /// the fault a call of it reports.
    fn chunk(&self, entry: u32, kind: ChunkKind) -> Result<u32, Fault> {
        if let Some(fault) = &self.broken {
            return Err(fault.clone());
        }
        self.handlers
            .get(entry as usize)
            .copied()
            .filter(|&chunk| {
                self.module()
                    .chunks()
                    .get(chunk as usize)
                    .is_some_and(|c| c.kind == kind)
            })
            .ok_or_else(|| Fault {
                kind: FaultKind::Internal,
                at: None,
                message: format!("the view has no {kind:?} entry {entry}"),
            })
    }

    /// Whether region entry `entry` reads state slot `slot`.
    pub(crate) fn reads_slot(&self, entry: u32, slot: u32) -> bool {
        self.chunk(entry, ChunkKind::RegionEntry)
            .is_ok_and(|chunk| self.vm.reads(chunk).states.contains(&slot))
    }

    /// Whether pure entry `entry` calls a closure value, so its reads are not
    /// known.
    pub(crate) fn reads_opaque(&self, entry: u32) -> bool {
        self.chunk(entry, ChunkKind::RegionEntry)
            .is_ok_and(|chunk| self.vm.reads(chunk).opaque)
    }

    /// Appends to `out` the cells whose change can change the value of pure
    /// entry `entry` in `scope`: the cell of each state it reads, following its
    /// calls, or every cell of the view and of `scope` when it calls a closure
    /// value, whose reads are not known. Returns whether it took that dynamic
    /// fallback, which the caller counts.
    pub(crate) fn entry_cells(&self, entry: u32, scope: &Scope, out: &mut Vec<StateId>) -> bool {
        let Ok(chunk) = self.chunk(entry, ChunkKind::RegionEntry) else {
            return false;
        };
        let reads = self.vm.reads(chunk);
        let linked = |slot: usize| match self.mirror.get(slot) {
            Some(Some(Link::Mirror(id) | Link::Track(id) | Link::Env(id) | Link::Session(id))) => {
                Some(*id)
            }
            _ => None,
        };
        if reads.opaque {
            out.extend((0..self.mirror.len()).filter_map(linked));
            out.extend(self.inputs.iter().map(|i| i.cell));
            out.extend(scope.locals.iter().flat_map(|locals| locals.cells.iter()));
            return true;
        }
        for slot in reads.states {
            out.extend(scope.cell(slot).or_else(|| linked(slot as usize)));
        }
        for slot in reads.inputs {
            out.extend(
                self.inputs
                    .iter()
                    .filter(|i| i.slot == Some(slot))
                    .map(|i| i.cell),
            );
        }
        false
    }

    /// Evaluates the pure entry `entry` of the handler table (a region's
    /// selector, iterable or key) with the bindings of `scope`, then `extra`,
    /// against the current states, and returns its value. Nothing it does is
    /// kept: it writes no state and its events are dropped.
    ///
    /// An entry written outside some of the regions `scope` is in, as an
    /// accordion's `open` its repeated sections read, takes the bindings of
    /// the regions round it only: the first of `scope`'s.
    pub fn evaluate(
        &mut self,
        entry: u32,
        scope: &Scope,
        extra: Option<&Value>,
        cells: &dyn StateCells,
    ) -> Result<Value, Fault> {
        let chunk = self.chunk(entry, ChunkKind::RegionEntry)?;
        self.sync(scope, cells);
        let takes = self
            .module()
            .chunks()
            .get(chunk as usize)
            .map_or(scope.values.len(), |c| {
                usize::from(c.params).saturating_sub(usize::from(extra.is_some()))
            });
        self.args.clear();
        self.args
            .extend_from_slice(&scope.values[..takes.min(scope.values.len())]);
        self.args.extend(extra.cloned());
        let result = self.vm.call(&mut self.instance, chunk, &self.args);
        self.args.clear();
        self.instance.clear_dirty();
        result.map(|outcome| outcome.value)
    }

    /// The initial values of the instance states `locals` a mount of region
    /// content keeps, each initializer run with the bindings of `scope` after
    /// the ones before it. A state without an initializer, and every state
    /// after a faulting one, starts `Nil`; the fault is kept as
    /// [`last_fault`](Self::last_fault).
    pub(crate) fn initialize(
        &mut self,
        locals: &[LocalTemplate],
        scope: &Scope,
        cells: &dyn StateCells,
    ) -> Box<[Value]> {
        self.sync(scope, cells);
        let mut values = vec![Value::Nil; locals.len()];
        for (value, local) in values.iter_mut().zip(locals) {
            let Some(entry) = local.init else {
                continue;
            };
            let result = self.chunk(entry, ChunkKind::StateInit).and_then(|chunk| {
                self.vm
                    .call(&mut self.instance, chunk, &scope.values)
                    .map(|outcome| outcome.value)
            });
            match result {
                Ok(initial) => {
                    if (local.slot as usize) < self.instance.states().len() {
                        self.put_state(local.slot as usize, initial.clone());
                    }
                    *value = initial;
                }
                Err(fault) => {
                    self.fault = Some(fault);
                    break;
                }
            }
        }
        self.instance.clear_dirty();
        values.into_boxed_slice()
    }

    /// Keeps `locals`, a mount of region content, so the view's release frees
    /// its cells if the mount is still alive then.
    pub(crate) fn adopt(&mut self, locals: &Rc<Locals>) {
        let regions = &mut self.regions;
        if regions.locals.len() >= regions.prune {
            regions.locals.retain(|weak| weak.strong_count() > 0);
            regions.prune = (regions.locals.len() * 2).max(16);
        }
        regions.locals.push(Rc::downgrade(locals));
    }

    /// Records that regions mount under the view's nodes, patched by `hook`.
    pub(crate) fn mark_regions(&mut self, hook: StructureHookId, mounted: &Rc<RefCell<Mounted>>) {
        self.regions.mounted = true;
        self.regions.hooks.push(hook);
        self.regions.mounts.push(Rc::downgrade(mounted));
    }

    /// Bounds how many preserved branches the view keeps switched away: once
    /// a switch leaves more, the least recently left are freed, and each
    /// mounts afresh when shown again. `None`, the default, keeps the most
    /// recent instance of every preserved branch. A hot reload keeps the
    /// bound.
    pub fn set_preserve_budget(&mut self, budget: Option<usize>) {
        self.regions.preserve_budget = budget;
    }

    /// The bound [`set_preserve_budget`](Self::set_preserve_budget) set.
    pub fn preserve_budget(&self) -> Option<usize> {
        self.regions.preserve_budget
    }

    /// How many preserved branches the view keeps switched away now, nested
    /// ones included.
    pub fn kept_branches(&self) -> usize {
        self.regions
            .mounts
            .iter()
            .filter_map(Weak::upgrade)
            .map(|mounted| mounted.borrow().kept_count())
            .sum()
    }

    /// The stamp of the preserved branch being switched away now.
    pub(crate) fn park_stamp(&mut self) -> u64 {
        self.regions.parked += 1;
        self.regions.parked
    }

    /// Whether regions are mounted under the view's nodes, which only a
    /// rebuild of its tree unmounts.
    pub fn has_regions(&self) -> bool {
        self.regions.mounted
    }

    /// Detaches the router views its navigators show, so freeing the nodes
    /// showing them keeps them for the nodes replacing those: each root it
    /// detached, with the node it stood in.
    pub fn lift_routers(&self, store: &mut NodeStore) -> Vec<(NodeId, NodeId)> {
        let mut lifted = Vec::new();
        for routes in self
            .inputs
            .iter()
            .filter_map(|link| link.navigator.as_ref())
        {
            let Some(root) = routes.placed(store) else {
                continue;
            };
            if let Some(parent) = store.parent(root)
                && store.arena_detach(root)
            {
                lifted.push((root, parent));
            }
        }
        lifted
    }

    /// Drops the structure hooks re-delivering the static nodes' values and
    /// applying the requests its calls make of its named nodes, as unmounting
    /// the view without clearing its tree does.
    pub fn release_values(&mut self, store: &mut NodeStore) {
        if let Some(hook) = self.values.take() {
            store.remove_structure_hook(hook);
        }
        self.shown.clear();
        self.typed.clear();
        self.tips.clear();
        self.radials.clear();
        self.menus.clear();
        self.release_nodes(store);
    }

    /// Notes that control `node` reports holding `value`, an edit of its own.
    pub(crate) fn note_typed(&mut self, node: NodeId, value: Value) {
        match self.typed.iter_mut().find(|(n, _)| *n == node) {
            Some((_, held)) => *held = value,
            None => self.typed.push((node, value)),
        }
    }

    /// The value control `node` last reported holding, until a seed
    /// replaced it.
    pub(crate) fn typed(&self, node: NodeId) -> Option<&Value> {
        self.typed
            .iter()
            .find(|(n, _)| *n == node)
            .map(|(_, held)| held)
    }

    /// Forgets what control `node` reported, as its value seeds it, and
    /// what controls gone from `store` did.
    pub(crate) fn seeded_typed(&mut self, node: NodeId, store: &NodeStore) {
        self.typed
            .retain(|&(n, _)| n != node && store.arena().is_live(n));
    }

    /// Swaps in `hook` as the one re-delivering the static nodes' values and
    /// returns the one it replaces.
    pub(crate) fn replace_values_hook(
        &mut self,
        hook: Option<StructureHookId>,
    ) -> Option<StructureHookId> {
        std::mem::replace(&mut self.values, hook)
    }

    /// Keeps a region mount's pulse cell, freed with the view.
    pub(crate) fn adopt_pulse(&mut self, pulse: StateId) {
        self.regions.pulses.push(pulse);
    }

    /// Every node the view's regions mount and show, with the arm item it was
    /// built from and the keys of the `for` items around it, so a reload can
    /// pair each with the node that replaces it.
    pub fn region_nodes(&self, store: &NodeStore) -> Vec<RegionNode> {
        let mut out = Vec::new();
        for mounted in self.regions.mounts.iter().filter_map(Weak::upgrade) {
            mounted.borrow().census(store, &mut out);
        }
        out
    }

    /// Removes the view's region hooks and frees the cells its regions
    /// allocated, as unmounting or rebuilding the view's tree does.
    pub fn release_regions(&mut self, store: &mut NodeStore, states: &mut StateStore) {
        for hook in self.regions.hooks.drain(..) {
            store.remove_structure_hook(hook);
        }
        self.regions.mounts.clear();
        for locals in self.regions.locals.drain(..) {
            if let Some(locals) = locals.upgrade() {
                locals.release(states);
            }
        }
        for pulse in self.regions.pulses.drain(..) {
            states.free(pulse);
        }
        self.regions.prune = 0;
        self.regions.mounted = false;
    }

    /// The number of handlers the view declares.
    pub fn handler_count(&self) -> usize {
        self.handlers.len()
    }

    /// Has node `node`'s parts report through `routes` in `scope`, in place
    /// of what they reported through.
    pub(crate) fn set_sink(
        &mut self,
        node: NodeId,
        routes: Vec<crate::attach::Route>,
        scope: &Scope,
    ) {
        self.sinks.retain(|sink| sink.node != node);
        if !routes.is_empty() {
            self.sinks.push(Sink {
                node,
                routes: routes.into(),
                scope: scope.clone(),
            });
        }
    }

    /// Links `packages`, each the Rust widget implementations of a native
    /// package, such as `gauge::WIDGETS`: its nodes naming one of them build
    /// it.
    pub fn link_widgets(&mut self, packages: &[&'static [crate::widget::WidgetImpl]]) {
        self.widgets.extend(packages.iter().flat_map(|p| p.iter()));
    }

    /// What delivering to a node of `kind` runs; nothing beyond what every
    /// node's delivery does for a kind it does not link.
    pub(crate) fn kind(&self, kind: ControlKind) -> &'static Kind {
        let linked = self.kinds.iter().find(|k| k.kind == kind);
        debug_assert!(linked.is_some(), "a {kind:?} is not among the view's kinds");
        linked.copied().unwrap_or(&crate::kinds::Plain)
    }

    /// The linked implementation of the Rust widget `name`.
    pub(crate) fn widget(&self, name: &str) -> Option<&'static crate::widget::WidgetImpl> {
        self.widgets.iter().copied().find(|w| w.name == name)
    }

    /// Drops the routes of the nodes `live` no longer holds.
    pub(crate) fn prune_sinks(&mut self, live: impl Fn(NodeId) -> bool) {
        self.sinks.retain(|sink| live(sink.node));
        self.opens.retain(|sink| live(sink.node));
        self.tips.retain(|&(node, _)| live(node));
        self.radials
            .retain(|(node, parts)| live(*node) && live(parts.ring()));
        self.menus.prune(&live);
    }

    /// Hands `RadialMenu` node `node`'s samples to `parts` from now on.
    pub(crate) fn set_radial(&mut self, node: NodeId, parts: viso_ui::radial_menu::RadialParts) {
        self.radials.retain(|(n, _)| *n != node);
        self.radials.push((node, parts));
    }

    /// The ring `RadialMenu` node `node` hands its samples to.
    pub(crate) fn radial(&self, node: NodeId) -> Option<viso_ui::radial_menu::RadialParts> {
        self.radials
            .iter()
            .find(|(n, _)| *n == node)
            .map(|(_, parts)| parts.clone())
    }

    /// Hands `Tooltip` node `node`'s samples to `parts` from now on.
    pub(crate) fn set_tip(&mut self, node: NodeId, parts: viso_ui::tooltip::TooltipParts) {
        self.tips.retain(|&(n, _)| n != node);
        self.tips.push((node, parts));
    }

    /// The tooltip parts `Tooltip` node `node` hands its samples to.
    pub(crate) fn tip(&self, node: NodeId) -> Option<viso_ui::tooltip::TooltipParts> {
        self.tips
            .iter()
            .find(|&&(n, _)| n == node)
            .map(|(_, parts)| parts.clone())
    }

    /// Records `routes`, the `open_url` and `open_files` routes of node
    /// `node`, in place of what it heard before, run in `scope`; whether
    /// the view has yet to register its hook with the tree, which it then
    /// does.
    pub(crate) fn set_opens(
        &mut self,
        node: NodeId,
        routes: Vec<crate::attach::Route>,
        scope: &Scope,
    ) -> bool {
        self.opens.retain(|sink| sink.node != node);
        if routes.is_empty() {
            return false;
        }
        self.opens.push(Sink {
            node,
            routes: routes.into(),
            scope: scope.clone(),
        });
        !std::mem::replace(&mut self.hears_opens, true)
    }

    /// Whether a node of the view hears what the app opens.
    pub(crate) fn hears_opens(&self) -> bool {
        !self.opens.is_empty()
    }

    /// Runs every `event` route of the nodes that hear what the app opens,
    /// with `payload`, in the order the nodes attached.
    pub(crate) fn fire_opens(
        &mut self,
        event: viso_schema::view::route::EventRoute,
        payload: Value,
        cells: &mut dyn StateCells,
    ) {
        let heard: Vec<(Box<[crate::attach::Route]>, Scope)> = self
            .opens
            .iter()
            .filter(|sink| sink.routes.iter().any(|route| route.event == event))
            .map(|sink| (sink.routes.clone(), sink.scope.clone()))
            .collect();
        for (routes, scope) in heard {
            for route in routes.iter().filter(|route| route.event == event) {
                self.dispatch(route.handler, payload.clone(), &scope, cells);
            }
        }
    }

    /// Fires the routes menu picks asked for while the host was busy.
    pub(crate) fn fire_queued(&mut self, cells: &mut dyn StateCells) {
        for (node, event, payload) in self.menus.take_queued() {
            self.fire(node, event, payload, cells);
        }
    }

    /// Runs each of node `node`'s routes of `event` with `payload`, as its
    /// parts report it.
    pub(crate) fn fire(
        &mut self,
        node: NodeId,
        event: viso_schema::view::route::EventRoute,
        payload: Value,
        cells: &mut dyn StateCells,
    ) {
        let Some(at) = self.sinks.iter().position(|sink| sink.node == node) else {
            return;
        };
        let (routes, scope) = (self.sinks[at].routes.clone(), self.sinks[at].scope.clone());
        for route in routes.iter().filter(|route| route.event == event) {
            self.dispatch(route.handler, payload.clone(), &scope, cells);
        }
    }

    /// Runs handler `handler` with `payload` in `scope`, as one transaction
    /// over the component's states; the handlers one input event runs share
    /// it.
    ///
    /// Returns whether it committed. A fault is kept as
    /// [`last_fault`](Self::last_fault); the transaction's writes and events are
    /// then discarded, those of the event's handlers that ran before it
    /// written back as they were, and the event's later handlers do not run.
    pub fn dispatch(
        &mut self,
        handler: u32,
        payload: Value,
        scope: &Scope,
        cells: &mut dyn StateCells,
    ) -> bool {
        let event = cells.event();
        match (event, self.event) {
            (Some(now), Some((last, faulted))) if now == last => {
                if faulted {
                    return false;
                }
            }
            _ => {
                self.vm.forget_kept();
                self.event = event.map(|now| (now, false));
            }
        }
        let chunk = match self.chunk(handler, ChunkKind::Handler) {
            Ok(chunk) => chunk,
            Err(fault) => {
                self.fault = Some(fault);
                self.undo_event(scope, cells);
                return false;
            }
        };
        self.sync(scope, &*cells);
        if self.vm.services_mut().get_mut::<EventControl>().is_none() {
            self.vm.services_mut().insert(EventControl::new());
        }
        self.args.clear();
        self.args.push(payload);
        self.args.extend_from_slice(&scope.values);
        self.vm.keep_undo(event.is_some());
        let result = self.vm.call(&mut self.instance, chunk, &self.args);
        self.vm.keep_undo(false);
        self.args.clear();
        match result {
            Ok(outcome) => {
                self.emitted(outcome.events);
                self.write_back(scope, cells);
                self.queue_nodes(outcome.nodes, scope, cells);
                self.launch(outcome.starts, scope, cells);
                true
            }
            Err(fault) => {
                self.fault = Some(fault);
                self.undo_event(scope, cells);
                false
            }
        }
    }

    /// A handler of the input event being dispatched faulted: writes back
    /// what the event's earlier handlers replaced, and has its later ones
    /// not run.
    fn undo_event(&mut self, scope: &Scope, cells: &mut dyn StateCells) {
        let Some((_, faulted)) = &mut self.event else {
            return;
        };
        *faulted = true;
        if self.vm.restore_kept(&mut self.instance) {
            self.write_back(scope, cells);
        }
    }

    /// What the handlers dispatched since the last call asked of their event:
    /// `e.stop_propagation()` and the rest, taken.
    pub fn take_event_asks(&mut self) -> EventAsks {
        self.vm
            .services_mut()
            .get_mut::<EventControl>()
            .map(|control| control.take())
            .unwrap_or_default()
    }

    /// Writes each state slot the committed call wrote to the cell that holds
    /// it: a mirrored cell takes the value, a tracked one a new revision, and a
    /// slot `scope` keeps its mount's value.
    pub(crate) fn write_back(&mut self, scope: &Scope, cells: &mut dyn StateCells) {
        // What the call asked of the window lands with its writes.
        if let Some(title) = self
            .vm
            .services_mut()
            .get_mut::<WindowAsks>()
            .and_then(|asks| asks.title.take())
        {
            cells.ask_window_title(title);
        }
        self.written.clear();
        self.written.extend(self.instance.dirty());
        self.instance.clear_dirty();
        // The cells matched the instance before the call: they match it again
        // once every written slot lands in its cell as the instance holds it.
        let matched = self
            .synced
            .is_some_and(|(epoch, _)| cells.epoch() == Some(epoch));
        let mut exact = true;
        for &slot in &self.written {
            exact &= self.push_slot(slot, scope, cells);
        }
        // A navigation the call made lands with its writes.
        for link in &self.inputs {
            let Some(navigator) = &link.navigator else {
                continue;
            };
            if navigator.take_changed()
                && let Some(StateValue::Int(revision)) = cells.get(link.cell)
            {
                cells.set(link.cell, StateValue::Int(revision.wrapping_add(1)));
                exact = false;
            }
        }
        if !self.shared.is_empty() && !self.written.is_empty() {
            self.publish_shared(cells);
        }
        self.synced = match cells.epoch() {
            Some(epoch) if matched && exact => Some((epoch, self.instance.revision())),
            _ => None,
        };
        if !self.written.is_empty() {
            self.store_written(cells);
        }
    }

    /// Has the `@persist` states stored [`PERSIST_DELAY`] from now when the
    /// last dispatch wrote one, or changed a cell one is linked to: a write
    /// to another state compares and encodes none, and the writes until then
    /// are stored together. Where `cells` runs no tasks they are stored now.
    fn store_written(&mut self, cells: &mut dyn StateCells) {
        let (Persisting::Active(persistence), Some(index)) =
            (&self.persist, self.instance.component())
        else {
            return;
        };
        if self.persist_due {
            return;
        }
        let module = Rc::clone(self.vm.module());
        let changed = module.layout(index).persist.iter().any(|slot| {
            let at = slot.slot as usize;
            self.written.contains(&at)
                || (self.mirror.get(at).is_some_and(Option::is_some)
                    && self
                        .instance
                        .states()
                        .get(at)
                        .is_some_and(|value| persistence.differs(slot, value)))
        });
        if !changed {
            return;
        }
        let host = Weak::clone(&self.this);
        let future: TaskFuture = Box::pin(async move {
            crate::timers::sleep(PERSIST_DELAY).await;
            Some(Box::new(move |cx: &mut UpdateCx<'_>| {
                let Some(host) = host.upgrade() else {
                    return;
                };
                let Ok(mut host) = host.try_borrow_mut() else {
                    return;
                };
                host.persist_due = false;
                host.sync(&Scope::EMPTY, &*cx);
                host.store_persisted();
            }) as viso_ui::Continuation)
        });
        let spawned = self.root.and_then(|root| cells.spawn(root, future));
        if spawned.is_some() {
            self.persist_due = true;
        } else {
            self.store_persisted();
        }
    }

    /// Writes state slot `slot` to the cell that holds it. Returns whether a
    /// mirrored cell now shows the slot as the instance holds it, to the
    /// cell's precision.
    pub(crate) fn push_slot(&self, slot: usize, scope: &Scope, cells: &mut dyn StateCells) -> bool {
        match self.mirror[slot] {
            Some(Link::Mirror(id)) => {
                let Some(witness) = cells.get(id) else {
                    return true;
                };
                let held = &self.instance.states()[slot];
                let Some(value) = cell_value(held, witness) else {
                    return false;
                };
                // A change the cell cannot show still reaches its readers,
                // which read the instance's value.
                if value == witness {
                    cells.touch(id);
                } else {
                    cells.set(id, value);
                }
                true
            }
            Some(Link::Track(id)) => {
                if let Some(StateValue::Int(revision)) = cells.get(id) {
                    cells.set(id, StateValue::Int(revision.wrapping_add(1)));
                }
                true
            }
            Some(Link::Env(_) | Link::Session(_)) => true,
            None => {
                let value = &self.instance.states()[slot];
                for locals in scope.locals.iter().rev() {
                    if locals.store(slot as u32, value.clone(), cells) {
                        break;
                    }
                }
                true
            }
        }
    }

    /// Loads the component's `@persist` states once its states are linked to
    /// their cells and before anything mounted runs, from the store of the
    /// [`Persist`] service the host holds when it first mounts: a stored value
    /// of another type converts into the state's, and one that does not load
    /// leaves the initializer's value and an `E9111` report. Without the
    /// service nothing persists; without the `storage.persist` grant nothing
    /// loads or is stored, and each state reports `E6103`. After a reload a
    /// state loaded before keeps its value, and one the edit newly persists
    /// loads.
    pub fn load_persisted(&mut self, cells: &mut dyn StateCells) {
        if matches!(self.persist, Persisting::Unmounted) {
            self.persist = match self.vm.services_mut().remove::<Persist>() {
                None => Persisting::Absent,
                Some(_) if !self.vm.granted(PERSIST_CAPABILITY) => Persisting::Denied(Vec::new()),
                Some(persist) => Persisting::Active(Persistence::new(persist, 1)),
            };
        }
        let Some(index) = self.instance.component() else {
            return;
        };
        let module = Rc::clone(self.vm.module());
        let slots = &module.layout(index).persist;
        let persistence = match &mut self.persist {
            Persisting::Active(persistence) => persistence,
            Persisting::Denied(reported) => {
                for slot in slots.iter() {
                    if reported.contains(&slot.key) {
                        continue;
                    }
                    reported.push(slot.key.clone());
                    self.persist_reports.push(PersistReport {
                        key: slot.key.clone(),
                        code: "E6103",
                        message: format!(
                            "the view is not granted `{PERSIST_CAPABILITY}`, so `{}` starts \
                             from its initializer and is not stored",
                            slot.key
                        ),
                    });
                }
                return;
            }
            Persisting::Unmounted | Persisting::Absent => return,
        };
        let mut loaded = Vec::new();
        for slot in slots.iter() {
            if persistence.knows(&slot.key) {
                continue;
            }
            let at = slot.slot as usize;
            match persistence.load(slot, &module, &mut self.vm, &mut self.instance) {
                Ok(Some(value)) => {
                    self.instance.set_state(at, value);
                    self.synced = None;
                    loaded.push(at);
                }
                // Nothing stored: the first write stores what it holds.
                Ok(None) => continue,
                Err(message) => self.persist_reports.push(PersistReport {
                    key: slot.key.clone(),
                    code: "E9111",
                    message: format!(
                        "`{}` did not load, so it starts from its initializer: {message}",
                        slot.key
                    ),
                }),
            }
            persistence.loaded(slot, self.instance.states()[at].clone());
        }
        for slot in loaded {
            self.push_slot(slot, &Scope::EMPTY, cells);
        }
    }

    /// Stores each `@persist` state whose value changed since it was last
    /// loaded or stored; the store takes it without blocking on IO.
    fn store_persisted(&mut self) {
        let (Persisting::Active(persistence), Some(index)) =
            (&mut self.persist, self.instance.component())
        else {
            return;
        };
        let module = Rc::clone(self.vm.module());
        for slot in module.layout(index).persist.iter() {
            if let Some(value) = self.instance.states().get(slot.slot as usize) {
                persistence.store_changed(slot, value);
            }
        }
    }

    /// Stores every `@persist` state that changed, its mirrored cells read
    /// first, and blocks until the store has made them durable, as an app
    /// going to the background must.
    pub fn suspend(&mut self, cells: &dyn StateCells) {
        if !matches!(self.persist, Persisting::Active(_)) {
            return;
        }
        self.sync(&Scope::EMPTY, cells);
        self.store_persisted();
        self.persist_due = false;
        if let Persisting::Active(persistence) = &mut self.persist
            && let Err(message) = persistence.flush()
        {
            self.persist_reports.push(PersistReport {
                key: "".into(),
                code: "E9111",
                message: format!("the persisted states were not stored: {message}"),
            });
        }
    }

    /// Whether [`ViewHost::load_persisted`] has run, deciding where the
    /// states persist.
    pub fn persist_decided(&self) -> bool {
        !matches!(self.persist, Persisting::Unmounted)
    }

    /// Whether the component marks a state `@persist`.
    pub fn persists(&self) -> bool {
        self.instance
            .component()
            .is_some_and(|index| !self.vm.module().layout(index).persist.is_empty())
    }

    /// Whether the states persist through a [`Persist`] service.
    pub fn persisting(&self) -> bool {
        matches!(self.persist, Persisting::Active(_))
    }

    /// The persisted states that did not load and the writes that failed,
    /// since the last call.
    pub fn take_persist_reports(&mut self) -> Vec<PersistReport> {
        std::mem::take(&mut self.persist_reports)
    }

    /// The effects that mount with the view, in source order.
    pub fn effects(&self) -> &[ComponentEffect] {
        match self.instance.component() {
            Some(index) => &self.module().layout(index).effects,
            None => &[],
        }
    }

    /// The reload generation: a [`reload`](Self::reload) raises it, so an
    /// effect mounted before it neither runs nor cleans up against the new
    /// module.
    pub(crate) fn epoch(&self) -> u64 {
        self.epoch
    }

    /// Records `root` as the view's root node, which owns the tasks started
    /// outside region content.
    pub(crate) fn set_root(&mut self, root: NodeId) {
        self.root = Some(root);
    }

    /// The node the view's structure hooks belong to, so they go with it:
    /// its root, or for a view mounted without one a node of their own.
    pub(crate) fn hook_owner(&mut self, store: &mut viso_ui::NodeStore) -> NodeId {
        match self.root {
            Some(root) if store.arena().is_live(root) => root,
            _ => {
                let owner = store.alloc_owner();
                self.root = Some(owner);
                owner
            }
        }
    }

    /// Records that effects are mounted on `node`, which releasing them
    /// cancels.
    pub(crate) fn own_effects(&mut self, node: NodeId) {
        if !self.effect_owners.contains(&node) {
            self.effect_owners.push(node);
        }
    }

    /// Takes the nodes effects are mounted on.
    pub(crate) fn take_effect_owners(&mut self) -> Vec<NodeId> {
        std::mem::take(&mut self.effect_owners)
    }

    /// Runs the effect body at handler-table entry `entry` in `scope` as one
    /// transaction and returns its value, the cleanup closure or `Nil`. A
    /// fault is kept as [`last_fault`](Self::last_fault) and discards the
    /// transaction.
    pub(crate) fn run_effect(
        &mut self,
        entry: u32,
        scope: &Scope,
        cells: &mut dyn StateCells,
    ) -> Option<Value> {
        let chunk = match self.chunk(entry, ChunkKind::Effect) {
            Ok(chunk) => chunk,
            Err(fault) => {
                self.fault = Some(fault);
                return None;
            }
        };
        self.sync(scope, &*cells);
        match self.vm.call(&mut self.instance, chunk, &scope.values) {
            Ok(outcome) => {
                self.emitted(outcome.events);
                self.write_back(scope, cells);
                self.queue_nodes(outcome.nodes, scope, cells);
                self.launch(outcome.starts, scope, cells);
                Some(outcome.value)
            }
            Err(fault) => {
                self.fault = Some(fault);
                None
            }
        }
    }

    /// Runs a resource's loader, the effect body at handler-table entry
    /// `entry`, in `scope`, and returns the start it queued instead of
    /// launching it. A fault is kept as [`last_fault`](Self::last_fault).
    pub(crate) fn run_load(
        &mut self,
        entry: u32,
        scope: &Scope,
        cells: &mut dyn StateCells,
    ) -> Option<Start> {
        let chunk = match self.chunk(entry, ChunkKind::Effect) {
            Ok(chunk) => chunk,
            Err(fault) => {
                self.fault = Some(fault);
                return None;
            }
        };
        self.sync(scope, &*cells);
        match self.vm.call(&mut self.instance, chunk, &scope.values) {
            Ok(outcome) => {
                self.emitted(outcome.events);
                self.write_back(scope, cells);
                outcome.starts.into_iter().next()
            }
            Err(fault) => {
                self.instance.clear_dirty();
                self.fault = Some(fault);
                None
            }
        }
    }

    /// Work that finishes once `duration` has passed, on the host's timers.
    pub(crate) fn sleep(&mut self, duration: Duration) -> Pin<Box<dyn Future<Output = ()>>> {
        viso_behavior::native::sleep(self.vm.services_mut(), duration)
    }

    /// Runs an effect's cleanup closure with the states `scope` keeps. It
    /// writes no state; a fault is kept as [`last_fault`](Self::last_fault).
    pub(crate) fn run_cleanup(&mut self, cleanup: &Value, scope: &Scope) {
        for locals in &scope.locals {
            let values = locals.values.borrow();
            for (&slot, value) in locals.slots.iter().zip(values.iter()) {
                if (slot as usize) < self.instance.states().len() {
                    self.instance.set_state(slot as usize, value.clone());
                }
            }
        }
        let result = self.vm.call_value(&mut self.instance, cleanup, &[]);
        self.instance.clear_dirty();
        match result {
            Ok(outcome) => self.emitted(outcome.events),
            Err(fault) => self.fault = Some(fault),
        }
    }

    /// Keeps `fault`, raised outside a dispatch (by a region's entry, or a value
    /// a region cannot mount), as [`last_fault`](Self::last_fault).
    pub fn record_fault(&mut self, fault: Fault) {
        self.fault = Some(fault);
    }

    /// The fault its instance broke with as it was created, which every
    /// dispatch and value of the view then reports.
    pub fn creation_fault(&self) -> Option<&Fault> {
        self.broken.as_ref()
    }

    /// The most recent dispatch fault, if any.
    pub fn last_fault(&self) -> Option<&Fault> {
        self.fault.as_ref()
    }

    /// Takes the most recent dispatch fault.
    pub fn take_fault(&mut self) -> Option<Fault> {
        self.fault.take()
    }

    /// Drains the component events the handlers emitted, in emit order.
    pub fn drain_events(&mut self) -> std::vec::Drain<'_, Event> {
        self.events.drain(..)
    }

    /// Hands each component event the view emits from now on to `sink`, in
    /// emit order, as it commits, in place of keeping it for
    /// [`drain_events`](Self::drain_events); the undrained ones go first.
    pub fn set_event_sink(&mut self, mut sink: impl FnMut(Event) + 'static) {
        for event in self.events.drain(..) {
            sink(event);
        }
        self.event_sink = Some(Box::new(sink));
    }

    /// Keeps the events a committed call emitted, or hands them to the sink.
    pub(crate) fn emitted(&mut self, events: Vec<Event>) {
        match &mut self.event_sink {
            Some(sink) => events.into_iter().for_each(sink),
            None => self.events.extend(events),
        }
    }

    /// Replaces the instance with `next`, a host of the recompiled module into
    /// which the caller has [set](Self::set_state) each state it carries, as a
    /// hot reload does. Its mirrors start cleared: the caller mirrors the new
    /// layout's slots, and links its `env` slots, again. The undrained events,
    /// the environment anchors, and the cells and hooks the view's mounts
    /// registered, stay this host's, for the caller to reuse, release or
    /// replace; [`prune_env`](Self::prune_env) releases the anchors relinking
    /// left unused. The installed services move to `next`, and so do the
    /// assets, `next`'s own taking over the same resources; the shader table
    /// is `next`'s, which its controls index.
    pub fn reload(&mut self, mut next: ViewHost) {
        // A rebuild cancels the delayed store with the root it frees.
        if self.persist_due {
            self.store_persisted();
            self.persist_due = false;
        }
        *next.vm.services_mut() = std::mem::take(self.vm.services_mut());
        next.events = std::mem::take(&mut self.events);
        next.event_sink = self.event_sink.take();
        next.regions = std::mem::take(&mut self.regions);
        next.values = self.values.take();
        next.shown = std::mem::take(&mut self.shown);
        next.typed = std::mem::take(&mut self.typed);
        next.tips = std::mem::take(&mut self.tips);
        next.radials = std::mem::take(&mut self.radials);
        next.menus = std::mem::take(&mut self.menus);
        next.anchors = std::mem::take(&mut self.anchors);
        next.replaced_reads = std::mem::take(&mut self.replaced_reads);
        next.replaced_reads.append(&mut self.reads);
        next.session = self.session.clone();
        next.nodes = std::mem::take(&mut self.nodes);
        next.epoch = self.epoch + 1;
        next.this = Weak::clone(&self.this);
        next.root = self.root;
        next.persist = std::mem::take(&mut self.persist);
        next.shared = std::mem::take(&mut self.shared);
        next.persist_reports = std::mem::take(&mut self.persist_reports);
        let given = std::mem::take(&mut next.assets);
        next.assets = std::mem::take(&mut self.assets);
        next.set_assets(given);
        *self = next;
    }
}

impl Drop for ViewHost {
    /// A view going stores the `@persist` writes still waiting out
    /// [`PERSIST_DELAY`]; its task went with its root.
    fn drop(&mut self) {
        if self.persist_due {
            self.store_persisted();
        }
    }
}

impl fmt::Debug for ViewHost {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ViewHost")
            .field("states", &self.instance.states())
            .field("handlers", &self.handlers)
            .field("mirror", &self.mirror)
            .field("fault", &self.fault)
            .finish_non_exhaustive()
    }
}

/// A mirrored UI value as the VM represents it: `Bool` is an integer, `F32` a
/// float. A color has no VM form.
pub fn vm_value(value: StateValue) -> Option<Value> {
    match value {
        StateValue::Int(n) => Some(Value::Int(i64::from(n))),
        StateValue::Float(x) => Some(Value::Float(f64::from(x))),
        StateValue::Bool(b) => Some(Value::bool(b)),
        StateValue::Color(..) => None,
    }
}

/// A VM value as the UI cell whose current value `witness` fixes its kind,
/// to the cell's precision: an integer past `i32` saturates, a float rounds
/// to `f32`; the instance keeps the value itself. `None` when the value is
/// not of the cell's kind.
pub fn cell_value(value: &Value, witness: StateValue) -> Option<StateValue> {
    match witness {
        StateValue::Int(_) => {
            let n = value.as_int()?;
            Some(StateValue::Int(
                n.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32,
            ))
        }
        StateValue::Float(_) => Some(StateValue::Float(value.as_float()? as f32)),
        StateValue::Bool(_) => Some(StateValue::Bool(value.as_int()? != 0)),
        StateValue::Color(..) => None,
    }
}

/// What an embedded view links: just what it uses.
#[doc(hidden)]
pub struct __Links<'a> {
    /// The standard libraries it calls.
    pub standard: &'a [&'static NativeLibrary],
    /// The libraries of the native packages it calls.
    pub libraries: &'a [&'static [&'static NativeLibrary]],
    /// The implementations of the Rust widgets its nodes name, by package.
    pub widgets: &'a [&'static [crate::widget::WidgetImpl]],
    /// The hosts of the session its systems run under, by package.
    pub sessions: &'a [&'static [&'static crate::session::SessionHost]],
    /// The kinds of control its nodes are.
    pub kinds: &'static [&'static Kind],
}

/// The host for an embedded, build-time-verified module, sharing one decoded
/// module per thread across every mount of the same view, running `native`,
/// the module compiled to Rust beside it, when the build carries it, and
/// linking `links`: the natives it calls, the Rust widgets its nodes build
/// and the kinds of control they are, the code of no other linking. A
/// development build links every standard library and every kind, for a
/// reload to use any. The module borrows `bytes` ([`Module::decode_static`]):
/// its names and string constants stay in the binary.
///
/// # Panics
///
/// If the module does not load or has no such component. The macro that
/// embeds it decodes, verifies and links it at build time, so this does not
/// happen for bytes it produced.
#[doc(hidden)]
pub fn __embedded(
    bytes: &'static [u8],
    component: &str,
    native: Option<&'static NativeCode>,
    links: __Links<'_>,
    inputs: Vec<(&'static str, MountedInput)>,
) -> Rc<RefCell<ViewHost>> {
    /// What every mount of one embedded module shares: the module, and once
    /// one mounted, its natives and an interpreter linked against them that
    /// each later mount starts from a twin of.
    struct Embedded {
        key: usize,
        module: Rc<Module>,
        linked: Option<(Arc<Natives>, Vm)>,
    }
    thread_local! {
        static MODULES: RefCell<Vec<Embedded>> = const { RefCell::new(Vec::new()) };
    }
    let key = bytes.as_ptr().addr();
    let (module, linked) = MODULES.with(|modules| {
        let mut modules = modules.borrow_mut();
        if let Some(embedded) = modules.iter().find(|e| e.key == key) {
            let linked = embedded
                .linked
                .as_ref()
                .map(|(natives, vm)| (Arc::clone(natives), vm.twin()));
            return (Rc::clone(&embedded.module), linked);
        }
        let module =
            Rc::new(Module::decode_static(bytes).unwrap_or_else(|error| {
                panic!("an embedded behavior module does not load: {error}")
            }));
        modules.push(Embedded {
            key,
            module: Rc::clone(&module),
            linked: None,
        });
        (module, None)
    });
    let grant: Vec<&str> = module.capabilities().iter().map(|c| &**c).collect();
    let layout = module
        .component(component)
        .map(|index| module.layout(index));
    let slots: Vec<Option<usize>> = inputs
        .iter()
        .map(|(name, _)| layout.and_then(|l| l.input(name)))
        .collect();
    let values = slots
        .iter()
        .zip(&inputs)
        .filter_map(|(slot, (_, input))| Some(((*slot)?, input.value.clone())))
        .collect();
    let linked = match linked {
        Some(linked) => Ok(linked),
        None => embedded_natives(links.standard, links.libraries)
            .map_err(HostError::Link)
            .and_then(|natives| {
                let vm = ViewHost::linked_vm(&module, &natives, &grant, native)?;
                let twin = vm.twin();
                MODULES.with(|modules| {
                    if let Some(embedded) = modules.borrow_mut().iter_mut().find(|e| e.key == key) {
                        embedded.linked = Some((Arc::clone(&natives), twin));
                    }
                });
                Ok((natives, vm))
            }),
    };
    let host = linked.and_then(|(natives, vm)| {
        // A development build reloads into any kind.
        let kinds = if cfg!(feature = "hot-reload") {
            crate::kinds::ALL
        } else {
            links.kinds
        };
        ViewHost::assemble(
            Rc::clone(&module),
            component,
            natives,
            vm,
            native,
            values,
            kinds,
        )
    });
    match host {
        Ok(mut host) => {
            host.link_widgets(links.widgets);
            for &host in links.sessions.iter().flat_map(|hosts| hosts.iter()) {
                crate::session::register_session_host(host);
            }
            for (slot, (_, input)) in slots.iter().zip(&inputs) {
                if let Some(slot) = *slot {
                    host.link_input(slot, input);
                }
            }
            host.shared()
        }
        Err(error) => panic!("an embedded view does not mount: {error}"),
    }
}

/// The registry of an embedded view calling `standard` and `packages`: just
/// those, but every standard library in a development build.
fn embedded_natives(
    standard: &[&'static NativeLibrary],
    packages: &[&'static [&'static NativeLibrary]],
) -> Result<Arc<Natives>, SchemaConflict> {
    if cfg!(feature = "hot-reload") {
        return package_natives(packages);
    }
    let mut libraries = standard.to_vec();
    for package in packages {
        libraries.extend_from_slice(package);
    }
    Natives::exactly(&libraries)
}

/// The standard libraries and `packages`, each the libraries of a native
/// package, such as `viso_net::NATIVES`.
pub(crate) fn package_natives(
    packages: &[&'static [&'static NativeLibrary]],
) -> Result<Arc<Natives>, SchemaConflict> {
    match packages {
        [] => Ok(Natives::standard()),
        [one] => Natives::shared(one),
        _ => Natives::shared(&packages.concat()),
    }
}
