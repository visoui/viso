//! The game a mounted view runs: a view whose module declares systems starts
//! a [`GameSession`] on its root — its own interpreter over the view's
//! module, linked against the standard natives with the package's
//! capabilities — which the window's frame loop advances as a
//! [`FrameClient`]: every frame runs the ticks the clock owes and then every
//! `FrameUpdate`, the keys no UI node takes reach the game, as do the
//! gamepads (merged into the one local player: a button is held while any
//! pad holds it, each stick reads the pad pushing it furthest), and the
//! session ends with the root.
//!
//! A reload swaps the session's build at a tick boundary
//! ([`GameSession::reload`]), the World, entities and compatible states
//! kept, or rebuilds the World in a shadow game for a World Rebuild; the
//! audio device swaps its audio systems with it. A game whose module has
//! audio systems, or cues the Kit's sounds, starts them on the default
//! output device where the app lets sessions open devices, or on the one
//! installed in its place ([`install_game_audio`]), also when a reload adds them;
//! the cues its frames leave on the stage go to the device once a frame.
//!
//! The views of the root read the game through queries: the
//! session runs each query a view observes once a frame, after the frame's
//! ticks and hooks, keeps its value, and raises the query's revision cells as
//! the frame settles only when the value changed. A view pauses the game
//! through the [`GameControl`] it is lent, taken at the next frame.

use std::any::Any;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use viso_behavior::aot::NativeCode;
use viso_behavior::input::{InputAxis, Key as GameKey, PadStick};
use viso_behavior::native::{ModelRef, Natives, Services};
use viso_behavior::persist::Persist;
use viso_behavior::{Module, Value, Vm};
use viso_dev_protocol::wire::{MAX_RECORD_TICKS, RecordSpan, SessionRefusal, SessionTier};
use viso_game::kit::music::Timed;
use viso_game::kit::{ClipBank, Cue, MixCue, MixerLoad, decode_sound};
use viso_game::{
    AudioLink, Clock, Committed, GameControl, GameError, GameSnapshot, InputTape, PreparedSwap,
    Rebuild, Scheduler, SystemFault, has_audio_systems,
};
use viso_schema::view::SessionRead;
use viso_ui::frame_client::SceneFill;
use viso_ui::input::{
    Force, GamepadEvent, GamepadId, GamepadState, Haptic, HapticSpot, Key, Rumble,
};
use viso_ui::resource::{AssetFormat, AssetKind, ResourceId};
use viso_ui::scene3d::model::{ModelAsset, ModelRig};
use viso_ui::{
    Asset, AssetBytes, AssetSource, FrameClient, NodeId, NodeStore, StateId, StateStore, StateValue,
};

use crate::threaded::{SessionExecutor, Threaded, link_bare, session_executor};
use viso_view::{
    MountCx, Proved, SessionHost, SessionRestore, SessionSwap, SharedSession, Staged, ViewSession,
    queue_session_fault as queue_fault,
};

/// The device a session's audio systems render on, provided by the host.
pub trait GameAudioDevice {
    /// Builds `module`'s audio systems and hands them to the device in
    /// place of the running ones, with no gap in the output; the game's
    /// link stays valid.
    ///
    /// # Errors
    ///
    /// When `module`'s audio systems do not build; the running ones keep
    /// playing.
    fn reload(&mut self, module: &Module, natives: &Natives) -> Result<(), String>;

    /// Stops the output, keeping the audio systems for
    /// [`resume`](Self::resume); whether it was playing. Default: nothing
    /// plays.
    fn pause(&mut self) -> bool {
        false
    }

    /// Plays again what [`pause`](Self::pause) stopped.
    ///
    /// # Errors
    ///
    /// When the output does not start again.
    fn resume(&mut self) -> Result<(), String> {
        Ok(())
    }

    /// Drops what the device handed back since, here rather than on its
    /// thread: called once a frame.
    fn collect(&mut self);

    /// Plays `cue`, a sound the game's Kit cued, from the device's next
    /// block on. Default: nothing plays.
    fn play(&mut self, cue: Cue) {
        let _ = cue;
    }

    /// Applies `cue`, a change to what sounds, after the cues handed on
    /// with it. Default: nothing plays.
    fn mix(&mut self, cue: MixCue) {
        let _ = cue;
    }

    /// Plays clips from `bank` from now on. Default: nothing plays.
    fn set_bank(&mut self, bank: Arc<ClipBank>) {
        let _ = bank;
    }

    /// How long the mixer's renders take against their budget. Default:
    /// `None`, unmeasured.
    fn mixer_load(&self) -> Option<MixerLoad> {
        None
    }

    /// The next section, bar, beat or cue the music reached, oldest first.
    /// Default: `None`, no music plays.
    fn music_event(&mut self) -> Option<Timed> {
        None
    }
}

/// Starts the audio of a game's `module` on the app's device — its audio
/// systems, linked against `natives` and running `native` when given, and
/// the Kit's sounds it cues: the device and the link the game reaches the
/// systems through, `None` when the module has neither or the target no
/// device.
pub type GameAudioStart =
    fn(&Module, &Natives, Option<&'static NativeCode>) -> Result<Option<StartedAudio>, String>;

/// A game's audio started on a device: the device, and the link the game
/// reaches its audio systems through, `None` for a device that only plays
/// the Kit's sounds.
pub type StartedAudio = (Box<dyn GameAudioDevice>, Option<AudioLink>);

thread_local! {
    static AUDIO: std::cell::Cell<Option<GameAudioStart>> = const { std::cell::Cell::new(None) };
    /// The game this thread mounted last, while it runs: a sheet draws with
    /// the assets its view ships.
    static MOUNTED: RefCell<std::rc::Weak<RefCell<GameSession>>> =
        const { RefCell::new(std::rc::Weak::new()) };
}

/// The asset of resource `id` the view of the game this thread mounted last
/// ships, while that game runs.
pub(crate) fn mounted_asset(id: ResourceId) -> Option<Asset> {
    let session = MOUNTED.with(|m| m.borrow().upgrade())?;
    session.try_borrow().ok()?.asset(id)
}

/// Installs `start` as how the games of this thread's views start their
/// audio; `None` puts back the default output device, which a game opens
/// where the app lets its sessions open devices.
pub fn install_game_audio(start: Option<GameAudioStart>) {
    AUDIO.with(|installed| installed.set(start));
}

/// Why a session's build was not swapped.
#[derive(Debug)]
pub enum GameReloadError {
    /// The candidate module does not link.
    Link(String),
    /// The game did not start on its simulation thread, or a reload did not
    /// take there: why, naming the system.
    Thread(String),
    /// A system faulted building the candidate's instances, its start or its
    /// smoke tick, or the physics tier does not hold; the last good runs on.
    Game(GameError),
}

impl std::fmt::Display for GameReloadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            GameReloadError::Link(e) => write!(f, "the systems do not link: {e}"),
            GameReloadError::Game(GameError::Fault(fault)) => write!(
                f,
                "{} faulted at tick {}: {}",
                fault.system, fault.tick, fault.fault
            ),
            GameReloadError::Game(GameError::Physics(tier)) => write!(f, "{tier:?}"),
            GameReloadError::Game(GameError::Engine(missing)) => write!(f, "{missing}"),
            GameReloadError::Thread(why) => f.write_str(why),
        }
    }
}

/// `fault`, raised by a system of `module`, as one line naming the system.
pub fn describe_fault(module: &Module, fault: &SystemFault) -> String {
    let name = module
        .systems()
        .get(fault.system)
        .map_or("a system", |system| &*module.layout(system.component).name);
    format!("`{name}` faulted at tick {}: {}", fault.tick, fault.fault)
}

/// Where a session's game runs: in the frame, or on a simulation thread.
// One a session, never moved after the start: the variants' sizes do not
// matter.
#[allow(clippy::large_enum_variant)]
enum Game {
    Inline(Scheduler),
    Thread(Threaded),
}

#[cfg(not(target_family = "wasm"))]
impl crate::capture::Profiled for Game {
    fn set_profiling(&mut self, on: bool) -> Option<std::time::Instant> {
        match self {
            Game::Inline(game) => {
                game.set_profiling(on);
                game.profile_origin()
            }
            Game::Thread(threaded) => threaded.sim.set_profiling(on),
        }
    }

    fn take_profile(&mut self) -> viso_game::TickProfile {
        match self {
            Game::Inline(game) => game.take_profile(),
            Game::Thread(threaded) => threaded.sim.take_profile(),
        }
    }

    fn on_thread(&self) -> bool {
        matches!(self, Game::Thread(_))
    }
}

/// A running game.
pub struct GameSession {
    game: Game,
    /// The module the running build was made from.
    module: Rc<Module>,
    /// The libraries the game's builds link against.
    natives: Arc<Natives>,
    /// The module compiled to Rust the running build runs: a release build's;
    /// a reloaded build is interpreted.
    native: Option<&'static NativeCode>,
    audio: Option<Box<dyn GameAudioDevice>>,
    /// Whether the device runs the module's audio systems, not only the
    /// Kit's sounds.
    audio_systems: bool,
    /// Whether [`suspend`](Self::suspend) paused the audio, so a resume
    /// plays it again.
    audio_held: bool,
    /// The system and code of the fault last reported, so a system faulting
    /// every tick is reported once until it faults otherwise or the build
    /// swaps.
    reported: Option<(usize, &'static str)>,
    /// The audio faults the link counted when last reported.
    audio_faults: u64,
    /// The queries the views of the root observe.
    observed: Vec<Observed>,
    /// The pause the views ask for.
    control: GameControl,
    /// Its ticks in the profile capture open.
    #[cfg(not(target_family = "wasm"))]
    captured: crate::capture::Captured,
    /// The encoded bytes of the assets its view ships, by resource: the
    /// glTF models its entities are drawn as.
    assets: Vec<(ResourceId, AssetBytes)>,
}

/// A value every game has, which a view reads by its name in the session's
/// schema.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Standard {
    /// `is_paused`.
    Paused,
    /// `tick`.
    Tick,
}

impl Standard {
    /// The value read by `name`.
    fn named(name: &str) -> Option<Standard> {
        match name {
            "is_paused" => Some(Standard::Paused),
            "tick" => Some(Standard::Tick),
            _ => None,
        }
    }
}

/// A query the views of a session observe, and what it last returned.
struct Observed {
    query: SessionRead,
    /// The standard value it reads, resolved once.
    standard: Option<Standard>,
    /// The system and the chunk a system's query runs, `None` for a standard
    /// query or one the running build does not declare.
    target: Option<(usize, u32)>,
    value: Value,
    /// Raised each time the value changes.
    revision: i32,
    /// Whether the value changed since the cells were last raised.
    moved: bool,
    /// Whether its last run faulted, so a query faulting every frame is
    /// reported once.
    faulted: bool,
    /// What its last run read: the shown tick and the system's instance as
    /// the scheduler keys it; the same, the query runs not again.
    read: Option<(u64, u64, u64)>,
    /// The revision cell of each view read of it.
    cells: Vec<StateId>,
}

impl std::fmt::Debug for GameSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GameSession")
            .field("tick", &self.clock().tick())
            .field("thread", &matches!(self.game, Game::Thread(_)))
            .field("audio", &self.audio.is_some())
            .finish_non_exhaustive()
    }
}

/// A VM over `module` linked against `natives` with the package's
/// capabilities and running `native` when given, persisting through the
/// installed store.
fn link(
    module: &Rc<Module>,
    natives: &Natives,
    native: Option<&'static NativeCode>,
) -> Result<Vm, String> {
    let mut vm = link_bare(module, natives, native)?;
    if let Some(shared) = viso_view::installed_persistence() {
        vm.services_mut().insert(Persist::new(shared));
    }
    Ok(vm)
}

impl GameSession {
    /// Starts the game `module`'s systems make, running `native`, the module
    /// compiled to Rust, when given: on a simulation thread, or inline in a
    /// dev run ([`set_session_executor`](crate::set_session_executor)).
    ///
    /// # Errors
    ///
    /// When the module does not link or `native` was lowered from another
    /// build, or a system faults creating its instance or in the start.
    pub fn start(
        module: Rc<Module>,
        native: Option<&'static NativeCode>,
    ) -> Result<GameSession, GameReloadError> {
        GameSession::start_in(module, viso_game::natives(), native)
    }

    /// [`start`](Self::start) linked against `natives`, the standard
    /// libraries and those of the native packages the module calls.
    ///
    /// # Errors
    ///
    /// As [`start`](Self::start).
    pub fn start_in(
        module: Rc<Module>,
        natives: Arc<Natives>,
        native: Option<&'static NativeCode>,
    ) -> Result<GameSession, GameReloadError> {
        let game = match session_executor() {
            SessionExecutor::Inline => {
                let vm = link(&module, &natives, native).map_err(GameReloadError::Link)?;
                let mut scheduler = Scheduler::with_plugins(
                    vm,
                    viso_game::DEFAULT_SEED,
                    crate::plugins::installed(),
                )
                .map_err(GameReloadError::Game)?;
                // A replayed tape's patches link as the game's own build did.
                let linking = Arc::clone(&natives);
                scheduler.set_linker(Rc::new(move |module: Rc<Module>| {
                    link(&module, &linking, None)
                }));
                Game::Inline(scheduler)
            }
            SessionExecutor::Thread => Game::Thread(
                Threaded::start(&module, &natives, native).map_err(GameReloadError::Thread)?,
            ),
        };
        let mut session = GameSession {
            game,
            module,
            natives,
            native,
            audio: None,
            audio_systems: false,
            audio_held: false,
            reported: None,
            audio_faults: 0,
            observed: Vec::new(),
            control: GameControl::new(),
            #[cfg(not(target_family = "wasm"))]
            captured: Default::default(),
            assets: Vec::new(),
        };
        if let (Some(seconds), Some(game)) = (viso_view::session_history(), session.inline_mut()) {
            game.keep_history(seconds);
        }
        session.start_audio();
        Ok(session)
    }

    /// The game as the frame shows it: the running game when it runs
    /// inline, the presentation side of one on a simulation thread — the
    /// world as last shown, the systems' states, the stage.
    pub fn scheduler(&self) -> &Scheduler {
        match &self.game {
            Game::Inline(game) => game,
            Game::Thread(threaded) => threaded.sim.presenter(),
        }
    }

    /// [`scheduler`](Self::scheduler).
    fn shown(&self) -> &Scheduler {
        match &self.game {
            Game::Inline(game) => game,
            Game::Thread(threaded) => threaded.sim.presenter(),
        }
    }

    /// [`scheduler`](Self::scheduler), to give it input or take its stage.
    fn shown_mut(&mut self) -> &mut Scheduler {
        match &mut self.game {
            Game::Inline(game) => game,
            Game::Thread(threaded) => threaded.sim.presenter_mut(),
        }
    }

    /// The running game when it runs inline, to drive or inspect it between
    /// two frames: what the dev tools reach into; `None` on a simulation
    /// thread ([`with`](Self::with)).
    pub fn inline_mut(&mut self) -> Option<&mut Scheduler> {
        self.forget_reads();
        match &mut self.game {
            Game::Inline(game) => Some(game),
            Game::Thread(_) => None,
        }
    }

    /// Runs `f` on the running game wherever it runs, and returns what it
    /// returns; on a simulation thread it waits for the ticks sent so far:
    /// for tests and tools, never a frame's path.
    pub fn with<R: Send + 'static>(
        &mut self,
        f: impl FnOnce(&mut Scheduler) -> R + Send + 'static,
    ) -> R {
        self.forget_reads();
        match &mut self.game {
            Game::Inline(game) => f(game),
            Game::Thread(threaded) => threaded.sim.with(f),
        }
    }

    /// The tick the views show: the running game's on an inline game, the
    /// one last shown on a simulation thread, which runs ahead of it.
    pub fn shown_tick(&self) -> u64 {
        match &self.game {
            Game::Inline(game) => game.clock().tick(),
            Game::Thread(threaded) => threaded.sim.shown_tick(),
        }
    }

    /// Makes every observed query run again on the next frame: a tool may
    /// have changed what it reads.
    fn forget_reads(&mut self) {
        for observed in &mut self.observed {
            observed.read = None;
        }
    }

    /// Whether the ticks run on a simulation thread.
    pub fn on_thread(&self) -> bool {
        matches!(self.game, Game::Thread(_))
    }

    /// Waits until the simulation thread ran and published every tick the
    /// clock sent, and shows them; nothing inline. For tests and tools.
    pub fn catch_up(&mut self) {
        if let Game::Thread(threaded) = &mut self.game {
            threaded.sim.catch_up();
        }
    }

    /// The clock: the frames' ticks, pause and slow motion.
    pub fn clock(&self) -> &Clock {
        match &self.game {
            Game::Inline(game) => game.clock(),
            Game::Thread(threaded) => threaded.sim.clock(),
        }
    }

    fn clock_mut(&mut self) -> &mut Clock {
        match &mut self.game {
            Game::Inline(game) => game.clock_mut(),
            Game::Thread(threaded) => threaded.sim.clock_mut(),
        }
    }

    /// Runs one frame of `wall_dt` seconds: the ticks the clock owes and
    /// every `FrameUpdate`.
    fn frame(&mut self, wall_dt: f64) {
        match &mut self.game {
            Game::Inline(game) => {
                game.frame(wall_dt);
            }
            Game::Thread(threaded) => {
                threaded.sim.frame(wall_dt);
                threaded.apply_writes();
                // A start not waited for (a threaded web page) is told here.
                if let Some(why) = threaded.sim.take_start_error() {
                    queue_fault(format!("the game did not start: {why}"));
                }
            }
        }
        #[cfg(not(target_family = "wasm"))]
        self.captured.frame(&mut self.game);
    }

    /// Gives the session the encoded bytes of the assets its view ships:
    /// an entity drawn as `asset("….glb")` is drawn from these. A resource
    /// given again takes the newer bytes.
    pub fn set_assets(&mut self, assets: impl IntoIterator<Item = (ResourceId, AssetBytes)>) {
        for (id, bytes) in assets {
            match self.assets.binary_search_by_key(&id, |(id, _)| *id) {
                Ok(at) => self.assets[at].1 = bytes,
                Err(at) => self.assets.insert(at, (id, bytes)),
            }
        }
        self.give_sounds();
        self.give_rigs();
    }

    /// Registers the rig of each model asset the view ships with the game,
    /// so a clip played on an entity drawn as one, a ragdoll and a node's
    /// place sample the model the view draws.
    fn give_rigs(&mut self) {
        let model = |bytes: &AssetBytes| {
            AssetFormat::sniff(bytes).map(AssetFormat::kind) == Some(AssetKind::Model)
        };
        let rigs: Vec<(ModelRef, Arc<ModelRig>)> = self
            .assets
            .iter()
            .filter(|(_, bytes)| model(bytes))
            .filter_map(|(id, bytes)| {
                let rig = ModelAsset::decode_rig(bytes).ok()?;
                Some((ModelRef(id.0), Arc::new(rig)))
            })
            .collect();
        if rigs.is_empty() {
            return;
        }
        let register = |game: &Scheduler, rigs: &[(ModelRef, Arc<ModelRig>)]| {
            for (asset, rig) in rigs {
                game.world().register_rig(*asset, Arc::clone(rig));
            }
        };
        match &mut self.game {
            Game::Inline(game) => register(game, &rigs),
            Game::Thread(threaded) => {
                register(threaded.sim.presenter(), &rigs);
                threaded.sim.run(move |game| register(game, &rigs));
            }
        }
    }

    /// Decodes the sound assets the view ships (WAV, MP3, FLAC and Ogg
    /// Vorbis) into the clips the game plays, handing them to the device
    /// and their lengths to the stage.
    fn give_sounds(&mut self) {
        let mut clips = Vec::new();
        for (id, bytes) in &self.assets {
            let clip = match AssetFormat::sniff(bytes).map(AssetFormat::kind) {
                Some(AssetKind::Audio) => decode_sound(bytes).map_err(|e| e.to_string()),
                _ => continue,
            };
            match clip {
                Ok(clip) => clips.push((id.0, clip)),
                Err(why) => queue_fault(format!(
                    "a sound asset ({:016x}) does not play: {why}",
                    id.0
                )),
            }
        }
        if clips.is_empty() {
            return;
        }
        let seconds = clips.iter().map(|(id, c)| (*id, c.seconds())).collect();
        self.shown_mut().stage_mut().set_clip_seconds(seconds);
        if let Some(audio) = &mut self.audio {
            audio.set_bank(Arc::new(ClipBank::new(clips)));
        }
    }

    /// The asset of resource `id`, a model or an image by its bytes, when
    /// the view ships them.
    pub(crate) fn asset(&self, id: ResourceId) -> Option<Asset> {
        let at = self.assets.binary_search_by_key(&id, |(id, _)| *id).ok()?;
        let bytes = &self.assets[at].1;
        Some(Asset {
            id,
            kind: AssetFormat::sniff(bytes).map_or(AssetKind::Model, AssetFormat::kind),
            source: AssetSource::Bytes(bytes.clone()),
        })
    }

    /// The module the running build was made from.
    pub fn module(&self) -> &Rc<Module> {
        &self.module
    }

    /// The value of state `state` of system `system`, as the running build
    /// holds it: what `viso game peek <session> System.state` reads.
    pub fn state(&self, system: &str, state: &str) -> Option<Value> {
        let module = self.scheduler().vm().module();
        let (index, layout) = module.systems().iter().enumerate().find_map(|(i, s)| {
            let layout = module.layout(s.component);
            (&*layout.name == system).then_some((i, layout))
        })?;
        let slot = layout.state(state)?;
        self.scheduler().instance(index).states().get(slot).cloned()
    }

    /// The control a view pauses the game through.
    pub fn control(&self) -> GameControl {
        self.control.clone()
    }

    /// Observes `query` for a view read whose revision cell is `cell`: the
    /// session runs it from now on once a frame, and raises `cell` each time
    /// its value changes. The query runs at once the first time.
    pub fn observe(&mut self, query: &SessionRead, cell: StateId) {
        let at = match self.observed.iter().position(|o| o.query == *query) {
            Some(at) => at,
            None => {
                let target = self.target(query);
                let standard = match query {
                    SessionRead::Value(name) => Standard::named(name),
                    SessionRead::System { .. } => None,
                };
                if target.is_none() && standard.is_none() {
                    queue_fault(format!("the game has no query {}", query_name(query)));
                }
                self.observed.push(Observed {
                    query: query.clone(),
                    standard,
                    target,
                    value: Value::Nil,
                    revision: 0,
                    moved: false,
                    faulted: false,
                    read: None,
                    cells: Vec::new(),
                });
                let at = self.observed.len() - 1;
                self.run_query(at);
                self.observed[at].moved = false;
                at
            }
        };
        let cells = &mut self.observed[at].cells;
        if !cells.contains(&cell) {
            cells.push(cell);
        }
    }

    /// What `query` last returned, `None` when no view observes it.
    pub fn query_value(&self, query: &SessionRead) -> Option<&Value> {
        self.observed
            .iter()
            .find(|o| o.query == *query)
            .map(|o| &o.value)
    }

    /// The system and chunk of `query` in the running build.
    fn target(&self, query: &SessionRead) -> Option<(usize, u32)> {
        let SessionRead::System { system, function } = query else {
            return None;
        };
        let module = self.scheduler().vm().module();
        module.systems().iter().enumerate().find_map(|(at, s)| {
            let layout = module.layout(s.component);
            (*layout.name == **system)
                .then(|| layout.member(function))
                .flatten()
                .map(|chunk| (at, chunk))
        })
    }

    /// Runs observed query `at`, keeping its value and noting a change; a
    /// fault keeps the last value.
    fn run_query(&mut self, at: usize) {
        let observed = &self.observed[at];
        let (paused, tick) = (self.clock().paused(), self.shown_tick());
        let value = match (observed.standard, observed.target) {
            (Some(Standard::Paused), _) => Ok(Value::bool(paused)),
            (Some(Standard::Tick), _) => Ok(Value::Int(tick as i64)),
            (None, Some((system, chunk))) => {
                // Nothing it reads moved since: neither did its value.
                let (epoch, changes) = self.shown().query_key(system);
                let read = Some((tick, epoch, changes));
                if observed.read == read {
                    return;
                }
                let value = self.shown_mut().query(system, chunk);
                self.observed[at].read = read;
                value
            }
            (None, None) => return,
        };
        let observed = &mut self.observed[at];
        match value {
            Ok(value) => {
                observed.faulted = false;
                if value != observed.value {
                    observed.value = value;
                    observed.revision = observed.revision.wrapping_add(1);
                    observed.moved = true;
                }
            }
            Err(fault) => {
                if !std::mem::replace(&mut observed.faulted, true) {
                    queue_fault(format!(
                        "the query {} faulted: {fault}",
                        query_name(&observed.query)
                    ));
                }
            }
        }
    }

    /// Runs every observed query, after a frame.
    fn refresh(&mut self) {
        for at in 0..self.observed.len() {
            self.run_query(at);
        }
    }

    /// Raises the cells of each query whose value changed, dropping the cells
    /// of reads gone.
    fn raise(&mut self, states: &mut StateStore) {
        for observed in &mut self.observed {
            if !std::mem::take(&mut observed.moved) {
                continue;
            }
            let revision = StateValue::Int(observed.revision);
            observed.cells.retain(|&cell| states.set(cell, revision));
        }
        self.observed.retain(|o| !o.cells.is_empty());
    }

    /// Points each observed query at the running build's code, as a swap
    /// that changed it needs: a query the build no longer declares keeps its
    /// last value and is reported once.
    fn retarget(&mut self) {
        for at in 0..self.observed.len() {
            let target = self.target(&self.observed[at].query);
            let observed = &mut self.observed[at];
            if target.is_none() && observed.target.is_some() {
                queue_fault(format!(
                    "the game no longer has the query {}",
                    query_name(&observed.query)
                ));
            }
            observed.target = target;
            observed.read = None;
        }
    }

    /// Restarts the World — fresh instances, the start run again on the
    /// game's seed, the clock at tick 0 — and records the input from there,
    /// so the tape replays the run: what `viso game record` asks.
    ///
    /// # Errors
    ///
    /// The fault of a system that could not be created or of the start: the
    /// game runs on as it was, unrecorded.
    pub fn record(&mut self) -> Result<(), SessionRefusal> {
        let module = Rc::clone(&self.module);
        let game = self.inline_mut().ok_or_else(|| {
            SessionRefusal::Fault(
                "the game runs on a simulation thread, which records no tape".into(),
            )
        })?;
        game.rebuild_world(Rebuild::Fresh)
            .map_err(|fault| SessionRefusal::Fault(describe_fault(&module, &fault)))?;
        game.record();
        self.reported = None;
        Ok(())
    }

    /// The running game when it runs inline.
    fn inline(&self) -> Option<&Scheduler> {
        match &self.game {
            Game::Inline(game) => Some(game),
            Game::Thread(_) => None,
        }
    }

    /// Stops recording and returns the tape through the last tick run;
    /// `None` when not recording.
    pub fn stop_recording(&mut self) -> Option<InputTape> {
        self.inline_mut()?.stop_recording()
    }

    /// Starts the module's audio on the installed device, if it has audio
    /// systems or cues sounds and the app installed one; why it did not
    /// start is queued for [`take_session_faults`](viso_view::take_session_faults).
    fn start_audio(&mut self) {
        let Some(start) = AUDIO.with(std::cell::Cell::get).or_else(|| {
            viso_view::session_devices_allowed().then_some(crate::audio::start as GameAudioStart)
        }) else {
            return;
        };
        match start(&self.module, &self.natives, self.native) {
            Ok(Some((device, link))) => self.attach_audio(link, device),
            Ok(None) => {}
            Err(why) => queue_fault(format!("the game's audio did not start: {why}")),
        }
    }

    /// Plays the game's sounds on `device`, and lets the systems talk to
    /// the audio systems it renders through `link`, when given.
    pub fn attach_audio(&mut self, link: Option<AudioLink>, device: Box<dyn GameAudioDevice>) {
        self.audio_systems = link.is_some();
        // The frame delivers the audio events, and the Presentation
        // commands that send to the audio systems run on its side.
        if let Some(link) = link {
            self.shown_mut().attach_audio(link);
        }
        self.audio = Some(device);
        self.give_sounds();
    }

    /// Hands the sounds the game cued since the last frame to the device,
    /// in the order cued; without one they are dropped.
    fn play_cues(&mut self) {
        let shown = match &mut self.game {
            Game::Inline(game) => game,
            Game::Thread(threaded) => threaded.sim.presenter_mut(),
        };
        let mut stage = shown.stage_mut();
        match &mut self.audio {
            Some(audio) => {
                stage.drain_cues().for_each(|cue| audio.play(cue));
                stage.drain_mixes().for_each(|cue| audio.mix(cue));
            }
            None => {
                stage.drain_cues().for_each(drop);
                stage.drain_mixes().for_each(drop);
            }
        }
    }

    /// Makes the game's `@persist` states durable and pauses the audio
    /// output, the app going to the background or the window closing; what
    /// did not store is queued for [`take_persist_reports`](viso_view::take_persist_reports).
    pub fn suspend(&mut self) {
        let reports = match &mut self.game {
            Game::Inline(game) => {
                game.suspend();
                game.take_persist_reports()
            }
            Game::Thread(threaded) => threaded.suspend(),
        };
        viso_view::queue_persist_reports(reports);
        if let Some(audio) = &mut self.audio
            && !self.audio_held
        {
            self.audio_held = audio.pause();
        }
    }

    /// Plays the audio output again if [`suspend`](Self::suspend) paused
    /// it; why it did not start is queued for [`take_session_faults`](viso_view::take_session_faults).
    pub fn resume(&mut self) {
        if !std::mem::take(&mut self.audio_held) {
            return;
        }
        if let Some(audio) = &mut self.audio
            && let Err(why) = audio.resume()
        {
            queue_fault(format!("the game's audio did not resume: {why}"));
        }
    }

    /// Whether an audio device is attached.
    pub fn has_audio(&self) -> bool {
        self.audio.is_some()
    }

    /// How long the device's mixer takes against its budget: `None` with
    /// no device or one that does not measure it.
    pub fn mixer_load(&self) -> Option<MixerLoad> {
        self.audio.as_ref().and_then(|audio| audio.mixer_load())
    }

    /// The next section, bar, beat or cue the game's music reached since
    /// last asked, oldest first.
    pub fn music_event(&mut self) -> Option<Timed> {
        self.audio.as_mut().and_then(|audio| audio.music_event())
    }

    /// Whether the game reaches audio systems on the device: a link is
    /// attached to the side that runs its frames.
    pub fn audio_linked(&mut self) -> bool {
        self.shown_mut().audio().is_some()
    }

    /// The faults the systems raised since the frame loop last reported
    /// them to [`take_session_faults`](viso_view::take_session_faults).
    pub fn take_faults(&mut self) -> Vec<SystemFault> {
        match &mut self.game {
            Game::Inline(game) => game.take_faults(),
            Game::Thread(threaded) => threaded.sim.take_faults(),
        }
    }

    /// Queues the faults raised since the last frame for
    /// [`take_session_faults`](viso_view::take_session_faults), a fault repeating the last one reported left
    /// out.
    fn report_faults(&mut self) {
        if let Some(audio) = &mut self.audio {
            audio.collect();
        }
        let seen = self.audio_faults;
        let audio = self.shown_mut().audio().and_then(|link| {
            let status = link.status();
            (status.faults() != seen).then(|| (status.faults(), status.take_fault()))
        });
        if let Some((faults, fault)) = audio {
            self.audio_faults = faults;
            if let Some(fault) = fault {
                let module = self.scheduler().vm().module();
                let name = module
                    .systems()
                    .get(fault.system)
                    .map_or("an audio system", |s| &*module.layout(s.component).name);
                queue_fault(format!(
                    "`{name}` faulted on the audio thread: {}",
                    fault.fault
                ));
            }
        }
        let faults = self.take_faults();
        for fault in &faults {
            let key = (fault.system, fault.code);
            if self.reported != Some(key) {
                self.reported = Some(key);
                queue_fault(describe_fault(self.scheduler().vm().module(), fault));
            }
        }
    }

    /// Links `module` against `natives` into a VM for
    /// [`reload`](Self::reload), touching nothing live: what a reload stages
    /// when its patch arrives.
    ///
    /// # Errors
    ///
    /// When the module does not link.
    pub fn stage(module: &Rc<Module>, natives: &Natives) -> Result<Vm, String> {
        link(module, natives, None)
    }

    /// The libraries the game's builds link against.
    pub fn natives(&self) -> &Arc<Natives> {
        &self.natives
    }

    /// Swaps in `vm`, staged from `module`, at the tick boundary the session
    /// is at: a Logic or Presentation reload keeps the World, entities,
    /// clock and compatible states; `rebuild` runs a World Rebuild in a
    /// shadow game, carrying characters as `keep` says. On any failure the
    /// running game is unchanged. The audio systems swap with the build.
    ///
    /// # Errors
    ///
    /// The candidate's fault, or its physics tier.
    pub fn reload(
        &mut self,
        module: Rc<Module>,
        vm: Vm,
        rebuild: Option<Rebuild>,
    ) -> Result<SessionSwap, GameReloadError> {
        if let Game::Thread(threaded) = &mut self.game {
            // Each side links its own VM from the module.
            drop(vm);
            if rebuild.is_some() {
                return Err(GameReloadError::Thread(
                    "a game on a simulation thread reloads its logic, not its World".into(),
                ));
            }
            threaded.reload(&module).map_err(GameReloadError::Thread)?;
            self.took(module);
            return Ok(SessionSwap {
                tick: self.clock().tick(),
                ..SessionSwap::default()
            });
        }
        let prepared = self.prepare(vm, rebuild)?;
        Ok(self.commit(module, prepared, 0))
    }

    /// The first half of [`reload`](Self::reload): proves the swap, the
    /// session not advancing until [`commit`](Self::commit) or
    /// [`abort`](Self::abort) settles it, so a revision swapping several
    /// sessions swaps every one or none.
    ///
    /// # Errors
    ///
    /// As [`reload`](Self::reload): the running game is unchanged.
    pub fn prepare(
        &mut self,
        vm: Vm,
        rebuild: Option<Rebuild>,
    ) -> Result<PreparedSwap, GameReloadError> {
        let Some(game) = self.inline_mut() else {
            return Err(GameReloadError::Thread(
                "a game on a simulation thread swaps whole, not in two halves".into(),
            ));
        };
        match rebuild {
            Some(keep) => game.prepare_rebuild(vm, keep),
            None => game.prepare_reload(vm),
        }
        .map_err(GameReloadError::Game)
    }

    /// Commits the swap [`prepare`](Self::prepare) proved from `module` as
    /// dev revision `revision` (0 off a dev session), the audio systems
    /// swapping with it; a recording tape records it.
    ///
    /// # Panics
    ///
    /// On a simulation thread, where no swap is prepared.
    pub fn commit(
        &mut self,
        module: Rc<Module>,
        prepared: PreparedSwap,
        revision: u64,
    ) -> SessionSwap {
        let game = self
            .inline_mut()
            .expect("only an inline game prepares a swap");
        let swap = match game.commit_swap(prepared, revision) {
            Committed::Rebuilt { characters } => SessionSwap {
                tick: game.clock().tick(),
                kept: characters,
                ..SessionSwap::default()
            },
            Committed::Reloaded(restored) => SessionSwap {
                tick: game.clock().tick(),
                carried: restored.states + restored.locals,
                reset: restored.mismatched + restored.missing,
                kept: 0,
            },
        };
        self.took(module);
        swap
    }

    /// Follows a swap to `module`'s build: the queries, the reported faults
    /// and the audio systems.
    fn took(&mut self, module: Rc<Module>) {
        self.module = module;
        self.native = None;
        self.reported = None;
        self.retarget();
        match &mut self.audio {
            // A device that plays only sounds runs no systems: one that runs
            // the new build's starts in its place.
            Some(_) if !self.audio_systems && has_audio_systems(&self.module) => {
                self.audio = None;
                self.start_audio();
            }
            // The new systems run; audio that does not build keeps the old
            // sound rather than failing the swap.
            Some(audio) => {
                if let Err(why) = audio.reload(&self.module, &self.natives) {
                    queue_fault(format!("the new audio systems did not build: {why}"));
                }
            }
            // A reload that adds audio systems starts them.
            None => self.start_audio(),
        }
    }

    /// Puts back the build [`prepare`](Self::prepare) displaced.
    pub fn abort(&mut self, prepared: PreparedSwap) {
        if let Some(game) = self.inline_mut() {
            game.abort_swap(prepared);
        }
    }
}

/// The frame client a mount registers: the shared session, so the dev
/// runtime reaches it typed through its owner, the last frame's wall delta
/// its viewports' rigs ease by, the gamepads it reads, and whether its
/// viewports' editors took pointer samples a frame has not applied.
struct GameClient(Rc<RefCell<GameSession>>, f32, GamePads, crate::editor::Wake);

/// The gamepads a game reads, merged into its one local player: a button is
/// held while any pad holds it, each stick reads the pad pushing it
/// furthest, and each trigger, wheel, pedal or flight-stick axis the pad
/// furthest from rest.
#[derive(Default)]
struct GamePads {
    pads: Vec<(GamepadId, GamepadState)>,
    /// What the scheduler was last told.
    held: u32,
    sticks: [[f32; 2]; 2],
    /// The triggers, then the axes by `GamepadAxis`.
    axes: [f32; 10],
}

impl GamePads {
    /// The scheduler's axis for each of `axes`.
    const AXES: [InputAxis; 10] = [
        InputAxis::LeftTrigger,
        InputAxis::RightTrigger,
        InputAxis::Steering,
        InputAxis::Gas,
        InputAxis::Brake,
        InputAxis::Clutch,
        InputAxis::Roll,
        InputAxis::Pitch,
        InputAxis::Yaw,
        InputAxis::Throttle,
    ];

    fn apply(&mut self, event: &GamepadEvent, scheduler: &mut Scheduler) {
        match event {
            GamepadEvent::Changed(id, state) => {
                match self.pads.iter_mut().find(|(pad, _)| pad == id) {
                    Some((_, held)) => *held = *state,
                    None => self.pads.push((*id, *state)),
                }
            }
            GamepadEvent::Disconnected(id) => self.pads.retain(|(pad, _)| pad != id),
            GamepadEvent::Connected(_) => return,
        }
        let held = self.pads.iter().fold(0, |held, (_, s)| held | s.buttons);
        if held != self.held {
            self.held = held;
            scheduler.pads(held);
        }
        let furthest = |stick: fn(&GamepadState) -> [f32; 2]| {
            self.pads
                .iter()
                .map(|(_, s)| stick(s))
                .max_by(|a, b| (a[0].hypot(a[1])).total_cmp(&b[0].hypot(b[1])))
                .unwrap_or_default()
        };
        let sticks = [furthest(|s| s.left_stick), furthest(|s| s.right_stick)];
        for (i, which) in [PadStick::Left, PadStick::Right].into_iter().enumerate() {
            if sticks[i] != self.sticks[i] {
                let [x, y] = sticks[i];
                scheduler.stick(which, f64::from(x), f64::from(y));
            }
        }
        self.sticks = sticks;
        let mut axes = [0.0f32; 10];
        for (_, s) in &self.pads {
            let read = [s.left_trigger, s.right_trigger];
            for (a, v) in axes.iter_mut().zip(read.into_iter().chain(s.axes)) {
                if v.abs() > a.abs() {
                    *a = v;
                }
            }
        }
        for (i, &v) in axes.iter().enumerate() {
            if v != self.axes[i] {
                scheduler.axis(Self::AXES[i], f64::from(v));
            }
        }
        self.axes = axes;
    }

    /// Forgets what the pads hold, as the scheduler releases it; a pad's
    /// next change reports its whole state again.
    fn release(&mut self) {
        for (_, state) in &mut self.pads {
            *state = GamepadState::default();
        }
        self.held = 0;
        self.sticks = [[0.0; 2]; 2];
        self.axes = [0.0; 10];
    }
}

impl FrameClient for GameClient {
    fn frame(&mut self, dt: f64) {
        let mut session = self.0.borrow_mut();
        if let Some(paused) = session.control.take() {
            session.clock_mut().set_paused(paused);
        }
        session.frame(dt);
        session.play_cues();
        session.report_faults();
        session.refresh();
        self.1 = dt as f32;
    }

    fn fill_scenes(&mut self, owner: NodeId, scenes: &mut SceneFill<'_>) {
        let session = self.0.borrow();
        let dt = self.1;
        let wake = &self.3;
        wake.set(false);
        scenes.under(owner, |target| {
            crate::scene::fill_viewport(target, session.scheduler(), dt, wake, &|id| {
                session.asset(id)
            })
        });
    }

    fn settle(&mut self, states: &mut StateStore) {
        self.0.borrow_mut().raise(states);
    }

    /// Hands `key` to the game, which takes it when its input map uses it;
    /// one it does not is left for the app's shortcuts.
    fn key(&mut self, key: Key, pressed: bool) -> bool {
        let Some(key) = game_key(key) else {
            return false;
        };
        let mut session = self.0.borrow_mut();
        let shown = session.shown_mut();
        shown.key(key, pressed);
        shown.binds_key(key)
    }

    fn takes_key(&self, key: Key) -> bool {
        game_key(key).is_some_and(|key| self.0.borrow().shown().binds_key(key))
    }

    fn release_input(&mut self) {
        self.0.borrow_mut().shown_mut().release_input();
        self.2.release();
    }

    fn gamepad(&mut self, event: &GamepadEvent) {
        self.2.apply(event, self.0.borrow_mut().shown_mut());
    }

    fn take_rumble(&mut self) -> Option<Rumble> {
        let cue = self.0.borrow_mut().shown_mut().stage_mut().take_rumble()?;
        Some(Rumble {
            strong: cue.strong,
            weak: cue.weak,
            duration: std::time::Duration::from_secs_f32(cue.seconds.min(60.0)),
        })
    }

    fn take_force(&mut self) -> Option<Force> {
        use viso_game::kit::ForceCue;
        let cue = self.0.borrow_mut().shown_mut().stage_mut().take_force()?;
        Some(match cue {
            ForceCue::Push { level, seconds } => Force::Constant {
                level,
                duration: std::time::Duration::from_secs_f32(seconds.min(60.0)),
            },
            ForceCue::Spring { centre, stiffness } => Force::Spring { centre, stiffness },
            ForceCue::Damper { strength } => Force::Damper { strength },
            ForceCue::Stop => Force::Stop,
        })
    }

    fn take_haptics(&mut self, into: &mut Vec<Haptic>) {
        use viso_game::kit::HapticSpot as Spot;
        let mut session = self.0.borrow_mut();
        into.extend(
            session
                .shown_mut()
                .stage_mut()
                .take_haptics()
                .map(|cue| Haptic {
                    spot: match cue.spot {
                        Spot::Handles => HapticSpot::Handles,
                        Spot::LeftHandle => HapticSpot::LeftHandle,
                        Spot::RightHandle => HapticSpot::RightHandle,
                        Spot::LeftTrigger => HapticSpot::LeftTrigger,
                        Spot::RightTrigger => HapticSpot::RightTrigger,
                    },
                    intensity: cue.intensity,
                    sharpness: cue.sharpness,
                    duration: std::time::Duration::from_secs_f32(cue.seconds.min(60.0)),
                }),
        );
    }

    fn wants_frame(&self) -> bool {
        !self.0.borrow().clock().paused() || self.3.get()
    }

    fn suspend(&mut self) {
        self.0.borrow_mut().suspend();
    }

    fn resume(&mut self) {
        self.0.borrow_mut().resume();
    }

    fn resources(&self, out: &mut Vec<viso_ui::ClientResource>) {
        let Ok(session) = self.0.try_borrow() else {
            return;
        };
        let game = session.scheduler();
        let c = game.counters();
        let budget = *game.vm().module().budget();
        let row =
            |name, count: usize, bytes: Option<u64>, budget: Option<u64>| viso_ui::ClientResource {
                group: "game",
                name,
                count: count as u64,
                bytes,
                budget,
            };
        let cells = c.cells;
        let resident_budget = budget.resident_cells.map(u64::from);
        out.push(row("cells_resident", cells.resident, None, resident_budget));
        out.push(row("cells_active", cells.active, None, None));
        out.push(row(
            "cells_dormant",
            cells.dormant,
            Some(cells.dormant_bytes as u64),
            budget.dormant_bytes,
        ));
        out.push(row(
            "stream_stalls",
            usize::try_from(cells.stream_stalls).unwrap_or(usize::MAX),
            Some(cells.stream_bytes),
            None,
        ));
        out.push(row("entities", c.entities, None, None));
        out.push(row("tables", c.tables, None, None));
        out.push(row("nav_walking", c.nav_walking as usize, None, None));
        out.push(row("nav_tiles", c.nav_tiles, None, None));
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

/// The game key of a keyboard key, by its position on a US layout.
fn game_key(key: Key) -> Option<GameKey> {
    use GameKey as G;
    Some(match key {
        Key::A => G::A,
        Key::B => G::B,
        Key::C => G::C,
        Key::D => G::D,
        Key::E => G::E,
        Key::F => G::F,
        Key::G => G::G,
        Key::H => G::H,
        Key::I => G::I,
        Key::J => G::J,
        Key::K => G::K,
        Key::L => G::L,
        Key::M => G::M,
        Key::N => G::N,
        Key::O => G::O,
        Key::P => G::P,
        Key::Q => G::Q,
        Key::R => G::R,
        Key::S => G::S,
        Key::T => G::T,
        Key::U => G::U,
        Key::V => G::V,
        Key::W => G::W,
        Key::X => G::X,
        Key::Y => G::Y,
        Key::Z => G::Z,
        Key::Digit0 => G::Digit0,
        Key::Digit1 => G::Digit1,
        Key::Digit2 => G::Digit2,
        Key::Digit3 => G::Digit3,
        Key::Digit4 => G::Digit4,
        Key::Digit5 => G::Digit5,
        Key::Digit6 => G::Digit6,
        Key::Digit7 => G::Digit7,
        Key::Digit8 => G::Digit8,
        Key::Digit9 => G::Digit9,
        Key::Space => G::Space,
        Key::Enter => G::Enter,
        Key::Escape => G::Escape,
        Key::Tab => G::Tab,
        Key::Backspace => G::Backspace,
        Key::Up => G::ArrowUp,
        Key::Down => G::ArrowDown,
        Key::Left => G::ArrowLeft,
        Key::Right => G::ArrowRight,
        Key::ShiftLeft => G::ShiftLeft,
        Key::ShiftRight => G::ShiftRight,
        Key::ControlLeft => G::ControlLeft,
        Key::ControlRight => G::ControlRight,
        Key::AltLeft => G::AltLeft,
        Key::AltRight => G::AltRight,
        _ => return None,
    })
}

/// How `query` is spelled in a view.
fn query_name(query: &SessionRead) -> String {
    match query {
        SessionRead::Value(name) => format!("`game.{name}()`"),
        SessionRead::System { system, function } => format!("`{system}.{function}`"),
    }
}

/// The session `owner` runs, if it runs one.
pub fn game_session(store: &NodeStore, owner: NodeId) -> Option<Rc<RefCell<GameSession>>> {
    let mut client = store.frame_client(owner)?.try_borrow_mut().ok()?;
    let client = client.as_any_mut().downcast_mut::<GameClient>()?;
    Some(Rc::clone(&client.0))
}

/// The host of the `game` session: the game a view root whose module
/// declares systems runs.
pub static HOST: SessionHost = SessionHost {
    binding: "game",
    mount: mount_host,
    running: running_host,
    stage: stage_host,
    // Only a headless build draws a sheet: another links no raster for it.
    sheet: if viso_gpu::HEADLESS {
        Some(crate::sheet::draw)
    } else {
        None
    },
};

/// A reloaded build linked for a game.
struct GameBuild {
    module: Rc<Module>,
    vm: Vm,
}

/// A game's swap, proved.
struct GameProof {
    module: Rc<Module>,
    prepared: PreparedSwap,
}

fn stage_host(module: &Rc<Module>, natives: &Natives) -> Result<Staged, String> {
    let vm = link(module, natives, None)?;
    Ok(Box::new(GameBuild {
        module: Rc::clone(module),
        vm,
    }))
}

fn mount_host(cx: &mut MountCx<'_>) -> Result<Option<SharedSession>, String> {
    if let Err(error) = mount_game(cx.store, cx.module, cx.natives, cx.native, cx.owner) {
        let why = match &error {
            GameReloadError::Game(GameError::Fault(fault)) => describe_fault(cx.module, fault),
            error => error.to_string(),
        };
        return Err(format!("the game did not start: {why}"));
    }
    if let Some(session) = game_session(cx.store, cx.owner) {
        session.borrow_mut().set_assets(cx.assets.iter().cloned());
        MOUNTED.with(|m| *m.borrow_mut() = Rc::downgrade(&session));
    }
    Ok(running_host(cx.store, cx.owner))
}

fn running_host(store: &NodeStore, owner: NodeId) -> Option<SharedSession> {
    let session: SharedSession = game_session(store, owner)?;
    Some(session)
}

impl ViewSession for GameSession {
    fn observe(&mut self, read: &SessionRead, cell: StateId) {
        GameSession::observe(self, read, cell);
    }

    fn forget(&mut self, cell: StateId) {
        for observed in &mut self.observed {
            observed.cells.retain(|&c| c != cell);
        }
        self.observed.retain(|o| !o.cells.is_empty());
    }

    fn value(&self, read: &SessionRead) -> Option<&Value> {
        self.query_value(read)
    }

    fn lend(&self, services: &mut Services) {
        services.insert(self.control());
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn stage(&self, module: &Rc<Module>) -> Result<Staged, String> {
        stage_host(module, &self.natives)
    }

    fn refuses_patch(&self) -> Option<(&'static str, &'static str)> {
        self.inline().is_some_and(Scheduler::replaying).then_some((
            viso_dev_protocol::wire::NACK_REPLAYING,
            "the game replays a tape, so it takes no live patch",
        ))
    }

    fn prepare(&mut self, staged: Staged, tier: SessionTier) -> Result<Proved, String> {
        let build = staged
            .downcast::<GameBuild>()
            .map_err(|_| "the build was staged by another session host".to_owned())?;
        match GameSession::prepare(self, build.vm, tier.rebuild()) {
            Ok(prepared) => Ok(Box::new(GameProof {
                module: build.module,
                prepared,
            })),
            Err(GameReloadError::Game(GameError::Fault(fault))) => {
                Err(describe_fault(&build.module, &fault))
            }
            Err(error) => Err(error.to_string()),
        }
    }

    fn commit(&mut self, proved: Proved, revision: u64) -> SessionSwap {
        let proof = proved
            .downcast::<GameProof>()
            .expect("a game commits the swap it proved");
        GameSession::commit(self, proof.module, proof.prepared, revision)
    }

    fn abort(&mut self, proved: Proved) {
        if let Ok(proof) = proved.downcast::<GameProof>() {
            GameSession::abort(self, proof.prepared);
        }
    }

    fn keep_history(&mut self, seconds: u32) {
        if let Some(game) = self.inline_mut()
            && !game.keeps_history()
        {
            game.keep_history(seconds);
        }
    }

    fn snapshot(&self) -> Option<Vec<u8>> {
        Some(self.inline()?.snapshot().encode())
    }

    fn restore(&mut self, snapshot: &[u8]) -> Option<SessionRestore> {
        let snapshot = GameSnapshot::decode(snapshot).ok()?;
        let restored = self.inline_mut()?.restore(&snapshot);
        Some(SessionRestore {
            tick: snapshot.tick(),
            states: restored.states,
            reset: restored.mismatched + restored.missing,
            degraded: restored.degraded,
        })
    }

    fn peek(&self, system: &str, state: &str) -> Result<(Value, u64), SessionRefusal> {
        let value = self
            .state(system, state)
            .ok_or(SessionRefusal::UnknownState)?;
        Ok((value, self.clock().tick()))
    }

    fn start_recording(&mut self, span: RecordSpan) -> Result<u64, SessionRefusal> {
        if self.inline().is_some_and(Scheduler::replaying) {
            return Err(SessionRefusal::Replaying);
        }
        if self.inline().is_some_and(Scheduler::recording) {
            return Err(SessionRefusal::Recording);
        }
        let ticks = match span {
            RecordSpan::Ticks(ticks) => ticks,
            RecordSpan::Millis(ms) => ms
                .saturating_mul(u64::from(self.module.tick_rate()))
                .div_ceil(1000),
        };
        self.record()?;
        Ok(ticks.clamp(1, MAX_RECORD_TICKS))
    }

    fn finish_recording(&mut self, until: u64) -> Option<Result<Vec<u8>, SessionRefusal>> {
        if self.clock().tick() < until {
            return None;
        }
        Some(
            self.stop_recording()
                .map(|tape| tape.encode())
                .ok_or(SessionRefusal::Ended),
        )
    }

    fn replay_start(&self, millis: Option<u64>) -> Result<u64, SessionRefusal> {
        let (oldest, _) = self
            .inline()
            .and_then(Scheduler::history)
            .ok_or(SessionRefusal::NoHistory)?;
        let now = self.clock().tick();
        let back = millis.map_or(u64::MAX, |ms| {
            ms.saturating_mul(u64::from(self.module.tick_rate()))
                .div_ceil(1000)
        });
        Ok(now.saturating_sub(back).max(oldest).min(now))
    }

    fn replay_from(&mut self, tick: u64) -> Result<(u64, u64), SessionRefusal> {
        let replayed = self
            .inline_mut()
            .ok_or(SessionRefusal::NoHistory)?
            .replay_from(tick)
            .map_err(|_| SessionRefusal::NoHistory)?;
        Ok((replayed.from, replayed.ticks))
    }
}

/// Starts the game `module`'s systems make on `owner`, linked against
/// `natives` and running `native` when given, unless `owner` runs one already, or stops the one it runs when
/// `module` declares no system. A start that faults leaves `owner` without a
/// game and returns why.
pub fn mount_game(
    store: &mut NodeStore,
    module: &Rc<Module>,
    natives: &Arc<Natives>,
    native: Option<&'static NativeCode>,
    owner: NodeId,
) -> Result<(), GameReloadError> {
    if module.systems().is_empty() {
        if store.frame_client(owner).is_some() {
            store.remove_frame_client(owner);
        }
        return Ok(());
    }
    if store.frame_client(owner).is_some() {
        return Ok(());
    }
    let session = GameSession::start_in(Rc::clone(module), Arc::clone(natives), native)?;
    let session = Rc::new(RefCell::new(session));
    store.add_frame_client(
        owner,
        Rc::new(RefCell::new(GameClient(
            session,
            0.0,
            GamePads::default(),
            crate::editor::Wake::default(),
        ))),
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use viso_behavior::input::PadButton;
    use viso_ui::input::GamepadButton;

    #[test]
    fn a_gamepad_button_has_the_bit_of_the_pad_button_it_names() {
        assert_eq!(GamepadButton::ALL.len(), PadButton::VARIANTS.len());
        for (i, button) in GamepadButton::ALL.into_iter().enumerate() {
            let pad = PadButton::from_index(i as i64).expect("a pad button");
            assert_eq!(format!("{button:?}"), PadButton::VARIANTS[i]);
            assert_eq!(button.bit(), pad.bit());
        }
    }
}
