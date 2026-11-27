//! The simulation thread: a game whose ticks run on a thread of their own,
//! which owns the world, the Simulation VM and the plugins, while the thread
//! that owns the window shows them.
//!
//! The main thread keeps the [`Clock`]. Each frame it works out the ticks the
//! clock owes, freezes the device input once per tick and sends each tick its
//! input; the simulation thread runs them in order and
//! [publishes](Scheduler::publish) each one, then waits for the next with
//! nothing to do (it blocks; it never spins). The main thread shows every
//! tick published since the last frame and runs the `FrameUpdate` hooks on
//! its own presentation VM ([`Scheduler::presenter`]) between the last two
//! revisions; when the simulation is behind the clock it keeps the latest
//! pose and counts a late frame. It never waits for a tick.
//!
//! On a threaded web build (a shared-memory module) the simulation runs on
//! a Web Worker the host's spawner starts ([`SimThread::set_spawner`]); the
//! page's thread may not block, so there every wait spins on the channel,
//! and the start is not waited for: a worker starts only once the page
//! returns to its event loop, so the frames show nothing until the
//! simulation reports its start ([`SimThread::take_start_error`] says why
//! one failed).
//!
//! A tick runs on the same input it would inline ([`Scheduler::frame`]), so
//! the two reach the same world, states and hashes tick for tick; the input
//! reaches the simulation one tick later than inline, which shows each tick
//! in the frame that runs it.

use std::boxed::Box;
use std::collections::VecDeque;
use std::string::{String, ToString};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock, mpsc};
use std::thread;

use viso_behavior::Vm;
use viso_behavior::input::{InputAxis, Key, PadButton, PadStick, TouchButton};

use crate::{
    Clock, GameCounters, Published, Publishing, Restored, Scheduler, SystemFault, TickInput,
    TickProfile,
};

/// Makes a VM linked as the host links the game's: called once on each side
/// of the game, so each thread has its own.
pub type MakeVm = Arc<dyn Fn() -> Result<Vm, String> + Send + Sync>;

/// The interpolation a frame shows when the simulation is behind: just short
/// of the latest pose.
pub const LATE_ALPHA: f32 = 0.999;

/// A frame sends the ticks it owes only while fewer than this many are on
/// their way: a simulation that keeps falling behind gets no more, and the
/// clock's [`TickOverrun`](crate::TickOverrun) policy takes the time owed,
/// so the queue, the frame's lag and the input's latency stay bounded.
pub const MAX_IN_FLIGHT: u64 = 2;

/// The published ticks the simulation keeps to publish into.
const SPARE_PUBLISHED: usize = MAX_IN_FLIGHT as usize + 1;

/// What starts a thread where `std` cannot: a threaded web build's Web
/// Worker.
pub type Spawner = fn(String, Box<dyn FnOnce() + Send + 'static>) -> std::io::Result<()>;

static SPAWNER: OnceLock<Spawner> = OnceLock::new();

/// Whether the thread that shows the game may not block: a threaded web
/// build's page.
const NO_WAIT: bool = cfg!(target_arch = "wasm32");

/// The next message on `rx`, waited for: spun for where the thread may not
/// block.
fn wait<T>(rx: &mpsc::Receiver<T>) -> Result<T, mpsc::RecvError> {
    if !NO_WAIT {
        return rx.recv();
    }
    loop {
        match rx.try_recv() {
            Ok(m) => return Ok(m),
            Err(mpsc::TryRecvError::Empty) => core::hint::spin_loop(),
            Err(mpsc::TryRecvError::Disconnected) => return Err(mpsc::RecvError),
        }
    }
}

/// Where the simulation's start is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Start {
    /// Not reported yet.
    Starting,
    Running,
    /// Refused, or the thread stopped: no tick runs.
    Failed,
}

enum ToSim {
    Tick(TickInput),
    /// A tick shown, for the next publish to reuse.
    Recycle(Box<Published>),
    Run(Box<dyn FnOnce(&mut Scheduler) + Send>),
    Reload(MakeVm),
    Stop,
}

enum FromSim {
    /// Started, with the build the simulation runs: its module's and its
    /// plugins' systems', which the presentation side shows ticks of.
    Started(Result<u64, String>),
    Tick(Box<Published>),
    /// Reloaded, with the build the simulation now runs.
    Reloaded(Result<u64, String>),
    /// The tick about to be published, profiled.
    Profiled(TickProfile),
}

/// A game running on a simulation thread, shown on the thread that owns it.
pub struct SimThread {
    to_sim: mpsc::Sender<ToSim>,
    from_sim: mpsc::Receiver<FromSim>,
    /// The thread `std` started, to join; none for a spawner's.
    thread: Option<thread::JoinHandle<()>>,
    start: Start,
    start_error: Option<String>,
    /// Set to stop the simulation before the messages queued.
    stop: Arc<AtomicBool>,
    clock: Clock,
    presenter: Scheduler,
    /// The tick of the last tick shown.
    shown: u64,
    late_frames: u64,
    counters: GameCounters,
    /// What the simulation sent and the frames have not shown yet, in order.
    pending: VecDeque<FromSim>,
    /// The ticks sent, and the ticks the simulation published.
    sent: u64,
    published: u64,
    /// The reloads sent, waiting for the simulation's word.
    reloads: VecDeque<MakeVm>,
    reload_errors: Vec<String>,
    /// The ticks profiled and received, while profiling.
    profile: TickProfile,
}

impl SimThread {
    /// Starts every simulation thread from now on with `spawner`, where
    /// `std` starts none (a threaded web build); the first call wins.
    pub fn set_spawner(spawner: Spawner) {
        let _ = SPAWNER.set(spawner);
    }

    /// Starts a game on a thread of its own: there `make` makes its VM and
    /// `start` starts the game over it (a [`Scheduler`] constructor, plugins
    /// and settings added), and here `make` makes the presentation side's.
    /// The start's world and commands are shown once it returns; on a page
    /// that may not wait, from the first frame after the simulation reports
    /// its start.
    ///
    /// # Errors
    ///
    /// What `make` or `start` returned, or the presentation side's fault;
    /// on a page that may not wait, the start's are told later.
    pub fn spawn(
        make: MakeVm,
        start: impl FnOnce(Vm) -> Result<Scheduler, String> + Send + 'static,
    ) -> Result<SimThread, String> {
        let (to_sim, inbox) = mpsc::channel::<ToSim>();
        let (outbox, from_sim) = mpsc::channel::<FromSim>();
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = Arc::clone(&stop);
        let sim_make = Arc::clone(&make);
        let job = move || simulate(&sim_make, start, &inbox, &outbox, &stopped);
        let thread = match SPAWNER.get() {
            Some(spawner) => {
                spawner("viso-sim".into(), Box::new(job)).map_err(|e| e.to_string())?;
                None
            }
            None => Some(
                thread::Builder::new()
                    .name("viso-sim".into())
                    .spawn(job)
                    .map_err(|e| e.to_string())?,
            ),
        };
        // Assembled while the simulation assembles its own: a start waits
        // for the longer of the two, not for both.
        let presenter = make()
            .and_then(|vm| Scheduler::presenter(vm).map_err(|f| f.fault.to_string()))
            .inspect_err(|_| stop.store(true, Ordering::Release))?;
        let clock = presenter.clock().clone();
        let mut sim = SimThread {
            to_sim,
            from_sim,
            thread,
            start: Start::Starting,
            start_error: None,
            stop,
            clock,
            presenter,
            shown: 0,
            pending: VecDeque::new(),
            sent: 0,
            published: 0,
            late_frames: 0,
            counters: GameCounters::default(),
            reloads: VecDeque::new(),
            reload_errors: Vec::new(),
            profile: TickProfile::default(),
        };
        if !NO_WAIT {
            // The start, shown before the first frame.
            sim.take_start(true);
            if let Some(e) = sim.start_error.take() {
                return Err(e);
            }
        }
        Ok(sim)
    }

    /// Takes the simulation's start, waiting for it with `wait`: its build,
    /// then its first tick, shown. Whether it is running.
    fn take_start(&mut self, wait: bool) -> bool {
        while self.start == Start::Starting {
            let message = if wait {
                self::wait(&self.from_sim).ok()
            } else {
                match self.from_sim.try_recv() {
                    Ok(m) => Some(m),
                    Err(mpsc::TryRecvError::Empty) => return false,
                    Err(mpsc::TryRecvError::Disconnected) => None,
                }
            };
            match message {
                Some(FromSim::Started(Ok(build))) => self.presenter.adopt_build(build),
                Some(FromSim::Tick(published)) => {
                    self.presenter.show(&published);
                    let tick = published.tick();
                    (self.shown, self.sent, self.published) = (tick, tick, tick);
                    self.start = Start::Running;
                }
                Some(FromSim::Started(Err(e))) => {
                    self.start_error = Some(e);
                    self.start = Start::Failed;
                }
                _ => {
                    self.start_error = Some("the simulation thread stopped".into());
                    self.start = Start::Failed;
                }
            }
        }
        self.start == Start::Running
    }

    /// Why the simulation did not start, once: on a page that may not wait,
    /// whose [`spawn`](Self::spawn) returns before it does.
    pub fn take_start_error(&mut self) -> Option<String> {
        self.start_error.take()
    }

    /// Runs one frame of `wall_dt` seconds: sends every tick the clock owes
    /// its input while fewer than [`MAX_IN_FLIGHT`] are on their way,
    /// shows the ticks published up to the one before the clock's (the
    /// simulation computes the next meanwhile), then runs every
    /// `FrameUpdate` at the clock's interpolation. When the simulation has
    /// not published that far, the frame keeps the latest pose and counts
    /// late. It never waits. Returns the ticks sent.
    pub fn frame(&mut self, wall_dt: f64) -> u32 {
        if !self.take_start(false) {
            return 0;
        }
        self.receive(false);
        let room = if self.sent - self.published < MAX_IN_FLIGHT {
            u32::MAX
        } else {
            0
        };
        let ticks = self.send_ticks(wall_dt, room);
        self.receive(false);
        let target = self.clock.tick().saturating_sub(1);
        self.show_through(target);
        let alpha = if self.shown < target {
            self.late_frames += 1;
            LATE_ALPHA
        } else {
            self.clock.alpha()
        };
        self.presenter.present_at(wall_dt, self.clock.time(), alpha);
        ticks
    }

    /// [`frame`](Self::frame), waiting for the simulation to publish the
    /// ticks sent and showing them all: the frame an inline game shows, for
    /// tests and tools, never a frame's path.
    pub fn frame_caught_up(&mut self, wall_dt: f64) -> u32 {
        let ticks = self.send_ticks(wall_dt, u32::MAX);
        self.catch_up();
        self.presenter
            .present_at(wall_dt, self.clock.time(), self.clock.alpha());
        ticks
    }

    /// Waits until the simulation published every tick sent and answered
    /// every reload, and shows them: for tests and tools, never a frame's
    /// path.
    pub fn catch_up(&mut self) {
        self.receive(true);
        self.show_through(u64::MAX);
    }

    /// Waits until the simulation published every tick sent, showing
    /// nothing: the next [`frame`](Self::frame) then shows exactly one tick
    /// behind the clock. For tests and tools.
    pub fn settle(&mut self) {
        self.receive(true);
    }

    /// Sends each tick the clock owes after `wall_dt` its input, at most
    /// `room`.
    fn send_ticks(&mut self, wall_dt: f64, room: u32) -> u32 {
        let ticks = self.clock.advance_at_most(wall_dt, room);
        for _ in 0..ticks {
            let input = self.presenter.sample_input();
            if self.to_sim.send(ToSim::Tick(input)).is_err() {
                break;
            }
            self.sent += 1;
            self.clock.finish_tick();
        }
        ticks
    }

    /// Takes what the simulation sent; with `wait`, until it published every
    /// tick sent and answered every reload sent.
    fn receive(&mut self, wait: bool) {
        loop {
            let answered = self.reloads.len()
                == self
                    .pending
                    .iter()
                    .filter(|m| matches!(m, FromSim::Reloaded(_)))
                    .count();
            let message = if wait && (self.published < self.sent || !answered) {
                match self::wait(&self.from_sim) {
                    Ok(m) => m,
                    Err(_) => return,
                }
            } else {
                match self.from_sim.try_recv() {
                    Ok(m) => m,
                    Err(_) => return,
                }
            };
            match message {
                FromSim::Profiled(profile) => {
                    self.profile.append(profile);
                    continue;
                }
                FromSim::Tick(ref published) => {
                    self.published = self.published.max(published.tick());
                }
                _ => {}
            }
            self.pending.push_back(message);
        }
    }

    /// Shows the pending ticks up to `target`, in order, and takes each
    /// reload when its turn comes.
    fn show_through(&mut self, target: u64) {
        while let Some(message) = self.pending.front() {
            if let FromSim::Tick(published) = message
                && published.tick() > target
            {
                return;
            }
            match self.pending.pop_front() {
                Some(FromSim::Tick(published)) => {
                    if self.presenter.show(&published) {
                        self.shown = published.tick();
                        self.counters = published.counters();
                    }
                    // Back for the next publish, which lets go of its
                    // revisions there.
                    let _ = self.to_sim.send(ToSim::Recycle(published));
                }
                Some(FromSim::Reloaded(result)) => {
                    let Some(make) = self.reloads.pop_front() else {
                        continue;
                    };
                    if let Err(e) = result.and_then(|build| self.reload_presenter(&make, build)) {
                        self.reload_errors.push(e);
                    }
                }
                _ => {}
            }
        }
    }

    /// Swaps the presentation side's build for `make`'s, keeping its
    /// `@local` states, once the simulation took it.
    fn reload_presenter(&mut self, make: &MakeVm, build: u64) -> Result<(), String> {
        let restored: Result<Restored, String> =
            self.presenter.reload(make()?).map_err(|e| e.to_string());
        if restored.is_err() {
            // The presentation side's own smoke tick failed: start it afresh.
            self.presenter = Scheduler::presenter(make()?).map_err(|f| f.fault.to_string())?;
        }
        self.presenter.adopt_build(build);
        self.presenter.forget_shown();
        Ok(())
    }

    /// Swaps in the build `make` makes, on both threads: the simulation
    /// reloads it ([`Scheduler::reload`]) between two ticks, and the
    /// presentation side follows when it hears so. The ticks published
    /// before are shown under the old build.
    pub fn reload(&mut self, make: MakeVm) {
        if self.to_sim.send(ToSim::Reload(make.clone())).is_ok() {
            self.reloads.push_back(make);
        }
    }

    /// The reloads the simulation or the presentation side refused, since the
    /// last call.
    pub fn take_reload_errors(&mut self) -> Vec<String> {
        core::mem::take(&mut self.reload_errors)
    }

    /// Runs `f` on the simulation thread after the ticks sent so far,
    /// without waiting for it.
    pub fn run(&mut self, f: impl FnOnce(&mut Scheduler) + Send + 'static) {
        let _ = self.to_sim.send(ToSim::Run(Box::new(f)));
    }

    /// Runs `f` on the simulation thread after the ticks sent so far, and
    /// waits for what it returns: for tests and tools.
    ///
    /// # Panics
    ///
    /// If the simulation thread stopped.
    pub fn with<R: Send + 'static>(
        &mut self,
        f: impl FnOnce(&mut Scheduler) -> R + Send + 'static,
    ) -> R {
        let (tx, rx) = mpsc::channel();
        self.to_sim
            .send(ToSim::Run(Box::new(move |game| {
                let _ = tx.send(f(game));
            })))
            .expect("the simulation thread runs");
        wait(&rx).expect("the simulation thread runs")
    }

    /// Starts profiling the simulation's ticks, or stops and drops what it
    /// recorded, after the ticks sent so far; returns when profiling began,
    /// while on.
    pub fn set_profiling(&mut self, on: bool) -> Option<std::time::Instant> {
        let origin = self.with(move |game| {
            game.set_profiling(on);
            // The web has no `Instant`: its profiles are untimed.
            #[cfg(target_arch = "wasm32")]
            return None;
            #[cfg(not(target_arch = "wasm32"))]
            game.profile_origin()
        });
        // The ticks run before the switch sent their profiles ahead of its
        // answer: taken into the series they belong to before it goes, so
        // none reaches the next.
        self.receive(false);
        if !on {
            self.profile = TickProfile::default();
        }
        origin
    }

    /// The ticks the simulation profiled and the frames received since the
    /// last call; the ones it is running come later.
    pub fn take_profile(&mut self) -> TickProfile {
        self.receive(false);
        // The names stay, for the ticks to come.
        TickProfile {
            names: self.profile.names.clone(),
            first_name: 0,
            ticks: core::mem::take(&mut self.profile.ticks),
            dropped: core::mem::take(&mut self.profile.dropped),
        }
    }

    /// The clock: pause, slow motion and catch-up are the main thread's.
    pub fn clock(&self) -> &Clock {
        &self.clock
    }

    pub fn clock_mut(&mut self) -> &mut Clock {
        &mut self.clock
    }

    /// The presentation side: the world as last shown, the systems' states,
    /// the `@query` functions, the stage.
    pub fn presenter(&self) -> &Scheduler {
        &self.presenter
    }

    pub fn presenter_mut(&mut self) -> &mut Scheduler {
        &mut self.presenter
    }

    /// Gives the presentation side `plugins`, whose
    /// [`present`](crate::Plugin::present) writes its stage each frame: the
    /// ones the simulation runs with, made again here, since a plugin stays
    /// on the thread it was made on. They build nothing on this side.
    pub fn present_with(&mut self, plugins: impl IntoIterator<Item = Box<dyn crate::Plugin>>) {
        self.presenter.set_presenting(plugins.into_iter().collect());
    }

    /// The tick last shown.
    pub fn shown_tick(&self) -> u64 {
        self.shown
    }

    /// The simulation's counters as last published, with the frames that
    /// showed the latest pose because it was behind (`late_frames`).
    pub fn counters(&self) -> GameCounters {
        GameCounters {
            late_frames: self.late_frames,
            ..self.counters
        }
    }

    /// The faults shown since the last call: the simulation's hooks' and the
    /// presentation side's.
    pub fn take_faults(&mut self) -> Vec<SystemFault> {
        self.presenter.take_faults()
    }

    pub fn key(&mut self, key: Key, down: bool) {
        self.presenter.key(key, down);
    }

    pub fn pad(&mut self, button: PadButton, down: bool) {
        self.presenter.pad(button, down);
    }

    pub fn stick(&mut self, stick: PadStick, x: f64, y: f64) {
        self.presenter.stick(stick, x, y);
    }

    pub fn axis(&mut self, axis: InputAxis, value: f64) {
        self.presenter.axis(axis, value);
    }

    pub fn touch(&mut self, button: TouchButton, down: bool) {
        self.presenter.touch(button, down);
    }
}

impl SimThread {
    /// Stops the simulation after the tick it is running, ahead of the
    /// messages queued, and waits for its thread: the game is dropped there,
    /// its last `@persist` writes sent.
    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Release);
        let _ = self.to_sim.send(ToSim::Stop);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for SimThread {
    fn drop(&mut self) {
        self.stop();
    }
}

/// The simulation thread: starts the game, publishes the start, then runs
/// and publishes each tick sent until told to stop.
fn simulate(
    make: &MakeVm,
    start: impl FnOnce(Vm) -> Result<Scheduler, String>,
    inbox: &mpsc::Receiver<ToSim>,
    outbox: &mpsc::Sender<FromSim>,
    stop: &AtomicBool,
) {
    raise_priority();
    let started = make().and_then(|mut vm| {
        vm.services_mut().insert(Publishing);
        start(vm)
    });
    let mut game = match started {
        Ok(game) => game,
        Err(e) => {
            let _ = outbox.send(FromSim::Started(Err(e)));
            return;
        }
    };
    let _ = outbox.send(FromSim::Started(Ok(game.build())));
    let _ = outbox.send(FromSim::Tick(Box::new(game.publish())));
    // Each tick's work reported against the tick's budget, where the OS
    // takes it.
    let budget = |game: &Scheduler| core::time::Duration::from_secs_f64(game.clock().fixed_dt());
    let mut hint = crate::hint::PerformanceHint::open(budget(&game));
    // Ticks shown, to publish into: at most the ticks in flight and one.
    let mut spare: Vec<Box<Published>> = Vec::with_capacity(SPARE_PUBLISHED);
    while let Ok(message) = inbox.recv() {
        if stop.load(Ordering::Acquire) {
            return;
        }
        match message {
            ToSim::Tick(input) => {
                // Timed where `std` has a clock: not on the web.
                #[cfg(not(target_arch = "wasm32"))]
                let started = std::time::Instant::now();
                game.step_with(&[input]);
                // Ahead of the tick, so a frame that shows it has its profile.
                if game.profiling() {
                    let _ = outbox.send(FromSim::Profiled(game.take_profile_new()));
                }
                let mut published = spare.pop().unwrap_or_else(|| Box::new(Published::empty()));
                game.publish_into(&mut published);
                #[cfg(not(target_arch = "wasm32"))]
                let took = started.elapsed();
                #[cfg(target_arch = "wasm32")]
                let took = core::time::Duration::ZERO;
                if let Some(hint) = &mut hint {
                    hint.report(took);
                }
                if outbox.send(FromSim::Tick(published)).is_err() {
                    return;
                }
            }
            ToSim::Recycle(published) => {
                if spare.len() < SPARE_PUBLISHED {
                    spare.push(published);
                }
            }
            ToSim::Run(f) => f(&mut game),
            ToSim::Reload(make) => {
                let reloaded = make().and_then(|vm| {
                    game.reload(vm)
                        .map(|_| game.build())
                        .map_err(|e| e.to_string())
                });
                // The tick rate may have changed with the build.
                if let Some(hint) = &mut hint {
                    hint.retarget(budget(&game));
                }
                let _ = outbox.send(FromSim::Reloaded(reloaded));
            }
            ToSim::Stop => return,
        }
    }
}

/// Asks the OS to run the simulation thread ahead of background work, best
/// effort: the user-interactive QoS class on Apple platforms, the highest
/// normal priority on Windows, and on Linux and Android a nice value of -4
/// (Android's display priority, which an app may take). A refusal keeps the
/// default priority.
fn raise_priority() {
    #[cfg(target_vendor = "apple")]
    {
        const QOS_CLASS_USER_INTERACTIVE: u32 = 0x21;
        unsafe extern "C" {
            fn pthread_set_qos_class_self_np(class: u32, relative: i32) -> i32;
        }
        // SAFETY: sets the calling thread's own QoS class; it takes no
        // pointer and only fails for an invalid class.
        unsafe {
            pthread_set_qos_class_self_np(QOS_CLASS_USER_INTERACTIVE, 0);
        }
    }
    #[cfg(windows)]
    {
        const THREAD_PRIORITY_HIGHEST: i32 = 2;
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetCurrentThread() -> *mut core::ffi::c_void;
            fn SetThreadPriority(thread: *mut core::ffi::c_void, priority: i32) -> i32;
        }
        // SAFETY: `GetCurrentThread` returns the calling thread's
        // pseudo-handle, valid for this call, and `SetThreadPriority` only
        // reads it and the priority.
        unsafe {
            SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
        }
    }
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        const PRIO_PROCESS: i32 = 0;
        unsafe extern "C" {
            fn setpriority(which: i32, who: u32, priority: i32) -> i32;
        }
        // SAFETY: on Linux the nice value is the thread's own, and `who` 0
        // names the calling thread; it takes no pointer, and a refusal
        // (without the right to raise it) changes nothing.
        unsafe {
            setpriority(PRIO_PROCESS, 0, -4);
        }
    }
}
