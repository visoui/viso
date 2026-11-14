//! A view whose module declares systems runs a game on its root: the frame
//! loop advances it by the frame's wall delta, the keys no UI node takes
//! reach it, focus moving into the UI releases them, and freeing the root
//! ends it.

use viso::ui::input::Key;
use viso::ui::{
    BindingTable, BuildCx, EffectStore, NodeStore, SemanticProjector, StateStore, TextEdits,
    VirtualLists,
};
use viso_behavior::Value;
use viso_game_view::game_session;

const TICK: f64 = 1.0 / 60.0;

/// Runs the games this test starts in the frame: the frame loop and the
/// input reach them on the tick they are sent (`threaded_session.rs` covers
/// a simulation thread).
fn inline() {
    viso_game_view::set_session_executor(Some(viso_game_view::SessionExecutor::Inline));
}

#[test]
fn a_mounted_game_runs_on_the_frame_loop_until_its_root_goes() {
    inline();
    let mut store = NodeStore::new();
    let mut states = StateStore::new();
    let mut bindings = BindingTable::new();
    let mut lists = VirtualLists::new();
    let mut text_edits = TextEdits::new();
    let mut projectors = SemanticProjector::new();
    let root = {
        let mut cx = BuildCx::with_reactive(
            &mut store,
            &mut states,
            &mut bindings,
            &mut lists,
            &mut text_edits,
            &mut projectors,
        );
        viso::view!("fixtures/game.vs")(&mut cx).id()
    };
    assert!(viso_view::take_session_faults().is_empty());
    let session = game_session(&store, root).expect("the root runs the game");
    assert!(store.frame_clients_want_frame());
    let steps = || session.borrow().state("Runner", "steps");
    assert_eq!(steps(), Some(Value::Int(0)), "started, no tick yet");

    // Three frames of one tick each.
    for _ in 0..3 {
        store.run_frame_clients(TICK);
    }
    assert_eq!(steps(), Some(Value::Int(3)));
    let world = session.borrow().scheduler().world().entities().len();
    assert_eq!(world, 1, "the start spawned the player");
    // The inspector lists the game's cells: one world, no grid, no region
    // past the global one.
    let rows = store.frame_client_resources();
    let row = |name: &str| {
        rows.iter()
            .find(|r| r.name == name)
            .map(|r| (r.group, r.count))
    };
    assert_eq!(row("cells_resident"), Some(("game", 0)));
    assert_eq!(row("tables").map(|(g, _)| g), Some("game"));

    // Space is the jump; it reaches the game while nothing is focused. An
    // auto-repeat of a key goes to the game only when it binds the key: P
    // repeats reach the shortcuts and scrolling.
    assert!(store.frame_clients_take(Key::Space));
    assert!(!store.frame_clients_take(Key::P));
    assert!(store.frame_clients_key(Key::Space, true));
    store.run_frame_clients(TICK);
    store.frame_clients_key(Key::Space, false);
    store.run_frame_clients(TICK);
    assert_eq!(
        session.borrow().state("Runner", "jumps"),
        Some(Value::Int(1))
    );

    // A key held as the window loses focus is released, not stuck.
    store.frame_clients_key(Key::Space, true);
    store.release_client_input();
    store.run_frame_clients(TICK);
    store.run_frame_clients(TICK);
    assert_eq!(
        session.borrow().state("Runner", "jumps"),
        Some(Value::Int(2)),
        "one press, then released"
    );

    let mut effects = EffectStore::new();
    store.free_tree(root, &mut effects, &mut Vec::new());
    store.run_frame_clients(TICK);
    assert_eq!(store.frame_client_count(), 0, "the game ends with its root");
    assert_eq!(
        std::rc::Rc::strong_count(&session),
        1,
        "only the test holds it"
    );
}

#[test]
fn a_view_macro_hud_reads_its_game() {
    inline();
    let mut store = NodeStore::new();
    let mut states = StateStore::new();
    let mut bindings = BindingTable::new();
    let mut lists = VirtualLists::new();
    let mut text_edits = TextEdits::new();
    let mut projectors = SemanticProjector::new();
    let root = {
        let mut cx = BuildCx::with_reactive(
            &mut store,
            &mut states,
            &mut bindings,
            &mut lists,
            &mut text_edits,
            &mut projectors,
        );
        viso::view!("fixtures/hud.vs")(&mut cx).id()
    };
    let label = |store: &NodeStore| {
        let node = store.arena().children(root).next().expect("the label");
        store.text_request(node).map(|r| r.text.clone())
    };
    assert_eq!(label(&store).as_deref(), Some("Score: 0"));
    let mut computeds = viso::ui::ComputedStore::new();
    let mut effects = EffectStore::new();
    for _ in 0..3 {
        store.run_frame_clients(TICK);
        viso::ui::settle_states(
            &mut store,
            &mut states,
            &mut bindings,
            &mut computeds,
            &mut projectors,
            &mut effects,
            &mut lists,
            &mut Vec::new(),
        )
        .expect("settles");
    }
    assert_eq!(label(&store).as_deref(), Some("Score: 3"));
}

/// `fixture` mounted on `store`, settled after each of `frames` frames.
struct Mounted {
    store: NodeStore,
    states: StateStore,
    bindings: BindingTable,
    lists: VirtualLists,
    projectors: SemanticProjector,
    root: viso::ui::NodeId,
}

impl Mounted {
    fn ticks() -> Mounted {
        let mut store = NodeStore::new();
        let mut states = StateStore::new();
        let mut bindings = BindingTable::new();
        let mut lists = VirtualLists::new();
        let mut text_edits = TextEdits::new();
        let mut projectors = SemanticProjector::new();
        let root = {
            let mut cx = BuildCx::with_reactive(
                &mut store,
                &mut states,
                &mut bindings,
                &mut lists,
                &mut text_edits,
                &mut projectors,
            );
            viso::view!("fixtures/ticks.vs")(&mut cx).id()
        };
        Mounted {
            store,
            states,
            bindings,
            lists,
            projectors,
            root,
        }
    }

    fn frame(&mut self, dt: f64) {
        self.store.run_frame_clients(dt);
        viso::ui::settle_states(
            &mut self.store,
            &mut self.states,
            &mut self.bindings,
            &mut viso::ui::ComputedStore::new(),
            &mut self.projectors,
            &mut EffectStore::new(),
            &mut self.lists,
            &mut Vec::new(),
        )
        .expect("settles");
    }

    fn label(&self) -> Option<String> {
        let node = self.store.arena().children(self.root).next()?;
        self.store.text_request(node).map(|r| r.text.to_string())
    }
}

#[test]
fn a_query_runs_again_only_when_what_it_reads_moved() {
    inline();
    let mut m = Mounted::ticks();
    let session = game_session(&m.store, m.root).expect("a game");
    let calls = || session.borrow().scheduler().query_calls();
    m.frame(TICK);
    assert_eq!(m.label().as_deref(), Some("1 1"));
    let ran = calls();
    // Frames that run no tick: the query's value stands.
    for _ in 0..4 {
        m.frame(0.0);
    }
    assert_eq!(calls(), ran, "no tick ran, nor did the query");
    m.frame(TICK);
    assert_eq!(m.label().as_deref(), Some("2 2"));
    assert_eq!(calls(), ran + 1, "one tick, one run");
    // A tool reaching into the game between ticks may move what it reads:
    // it runs again.
    let _ = session.borrow_mut().inline_mut();
    m.frame(0.0);
    assert_eq!(calls(), ran + 2);
}

#[test]
fn a_read_the_view_no_longer_makes_is_run_no_more() {
    use viso_view::ViewSession;
    inline();
    let mut m = Mounted::ticks();
    let session = game_session(&m.store, m.root).expect("a game");
    let read = viso_schema::view::SessionRead::Value("paused".into());
    let cell = m.states.alloc(viso_schema::state::StateValue::Int(0));
    session.borrow_mut().observe(&read, cell);
    assert!(session.borrow().query_value(&read).is_some());
    ViewSession::forget(&mut *session.borrow_mut(), cell);
    assert_eq!(
        session.borrow().query_value(&read),
        None,
        "its one cell gone, the read goes"
    );
    m.frame(TICK);
    assert_eq!(m.label().as_deref(), Some("1 1"), "the view's reads stay");
}

mod facade_loop {
    use super::inline;
    use std::cell::Cell;
    use std::time::Duration;

    use viso::prelude::*;
    use viso::ui::NodeId;
    use viso_behavior::Value;
    use viso_game_view::game_session;
    use viso_platform::{KeyCode, Modifiers, RawEvent, RawKey, WindowId};

    thread_local! {
        static ROOT: Cell<Option<NodeId>> = const { Cell::new(None) };
    }

    struct Game;

    impl Application for Game {
        fn new(_cx: &mut AppCx) -> Self {
            Game
        }

        fn build(&mut self, cx: &mut BuildCx<'_>) {
            let root = viso::view!("fixtures/game.vs")(cx).id();
            ROOT.with(|r| r.set(Some(root)));
        }
    }

    fn key(pressed: bool) -> RawEvent {
        key_of(KeyCode::Space, pressed)
    }

    fn press(code: KeyCode, pressed: bool) -> RawEvent {
        key_of(code, pressed)
    }

    fn key_of(code: KeyCode, pressed: bool) -> RawEvent {
        RawEvent::Key(RawKey {
            window: WindowId(1),
            code,
            logical: code.us_char(),
            pressed,
            repeat: false,
            modifiers: Modifiers::default(),
        })
    }

    #[test]
    fn a_key_the_game_does_not_bind_reaches_the_shortcuts() {
        inline();
        let step = Duration::from_secs_f64(1.0 / 60.0);
        let app = viso::__test_support::drive_scripted_frames::<Game>(
            vec![
                key(true),
                key(false),
                RawEvent::RedrawRequested {
                    window: WindowId(1),
                },
                RawEvent::RedrawRequested {
                    window: WindowId(1),
                },
                press(KeyCode::P, true),
                press(KeyCode::P, false),
            ],
            step,
            12,
        );
        let root = ROOT.with(Cell::get).expect("built");
        let session = game_session(app.store(), root).expect("the view runs its game");
        let session = session.borrow();
        assert_eq!(
            session.state("Runner", "jumps"),
            Some(Value::Int(1)),
            "the game takes the jump's key"
        );
        assert!(
            session.scheduler().clock().paused(),
            "the shortcut took P and paused the game"
        );
    }

    #[test]
    fn the_frame_loop_ticks_the_game_and_hands_it_the_unfocused_keys() {
        inline();
        let step = Duration::from_secs_f64(1.0 / 60.0);
        let app = viso::__test_support::drive_scripted_frames::<Game>(
            vec![key(true), key(false)],
            step,
            12,
        );
        let root = ROOT.with(Cell::get).expect("built");
        let session = game_session(app.store(), root).expect("the view runs its game");
        let session = session.borrow();
        let Some(Value::Int(steps)) = session.state("Runner", "steps") else {
            panic!("a step count");
        };
        assert!((10..=12).contains(&steps), "one tick a frame: {steps}");
        assert_eq!(
            session.state("Runner", "jumps"),
            Some(Value::Int(1)),
            "the key reached the game"
        );
        assert!(
            app.wants_animation(),
            "a running game keeps the frames coming"
        );
    }

    #[test]
    fn escape_reaches_the_game_when_nothing_takes_it() {
        inline();
        let step = Duration::from_secs_f64(1.0 / 60.0);
        let app = viso::__test_support::drive_scripted_frames::<Game>(
            vec![
                key_of(KeyCode::Escape, true),
                key_of(KeyCode::Escape, false),
            ],
            step,
            6,
        );
        let root = ROOT.with(Cell::get).expect("built");
        let session = game_session(app.store(), root).expect("the view runs its game");
        assert_eq!(
            session.borrow().state("Runner", "pauses"),
            Some(Value::Int(1)),
            "no handler or layer took Escape, so the game did"
        );
    }
}

mod audio {
    use super::inline;
    use std::cell::Cell;
    use std::rc::Rc;

    use viso::ui::{
        BindingTable, BuildCx, NodeStore, SemanticProjector, StateStore, TextEdits, VirtualLists,
    };
    use viso_behavior::Module;
    use viso_behavior::aot::NativeCode;
    use viso_behavior::native::Natives;
    use viso_dsl::frontend::{Origin, compile_file_for};
    use viso_dsl::hir::TargetProfile;
    use viso_game::AudioHost;
    use viso_game::kit::{Cue, Sfx, Sound, Wave, plays_sound};
    use viso_game_view::{
        GameAudioDevice, GameSession, StartedAudio, game_session, install_game_audio,
    };

    thread_local! {
        static STARTS: Cell<u32> = const { Cell::new(0) };
        static RELOADS: Cell<u32> = const { Cell::new(0) };
        /// Whether the device's output plays.
        static PLAYING: Cell<bool> = const { Cell::new(true) };
        static PAUSES: Cell<u32> = const { Cell::new(0) };
        static RESUMES: Cell<u32> = const { Cell::new(0) };
    }

    /// A device that renders nothing, counting the swaps, pauses and resumes
    /// it is handed.
    struct Quiet(AudioHost);

    impl GameAudioDevice for Quiet {
        fn reload(&mut self, module: &Module, natives: &Natives) -> Result<(), String> {
            RELOADS.with(|n| n.set(n.get() + 1));
            self.0.swapper().swap(&module.encode(), natives)
        }

        fn collect(&mut self) {}

        fn pause(&mut self) -> bool {
            PAUSES.with(|n| n.set(n.get() + 1));
            PLAYING.with(|p| p.replace(false))
        }

        fn resume(&mut self) -> Result<(), String> {
            RESUMES.with(|n| n.set(n.get() + 1));
            PLAYING.with(|p| p.set(true));
            Ok(())
        }
    }

    fn start(
        module: &Module,
        natives: &Natives,
        native: Option<&'static NativeCode>,
    ) -> Result<Option<StartedAudio>, String> {
        STARTS.with(|n| n.set(n.get() + 1));
        let built = AudioHost::new(&module.encode(), natives, native, 2, 64, 48_000.0)?;
        Ok(built.map(|(host, link)| {
            (
                Box::new(Quiet(host)) as Box<dyn GameAudioDevice>,
                Some(link),
            )
        }))
    }

    const SYNTH: &str = "
system Synth implements AudioProcess {
    action audio_process(block: AudioBlock) {}
}
";

    /// The game fixture's module, with an audio system when `synth`.
    fn module(synth: bool) -> Rc<Module> {
        let source = include_str!("fixtures/game.vs").replacen(
            "import viso::math::Vec3F32\n",
            "import viso::math::Vec3F32\nimport viso::game::{AudioProcess, AudioBlock}\n",
            1,
        );
        let source = if synth { source + SYNTH } else { source };
        let compiled = compile_file_for(
            &source,
            &Origin {
                package: "app".into(),
                module: vec!["game".into()],
                language: None,
                ..Default::default()
            },
            viso_game::natives(),
            TargetProfile::default(),
        );
        assert!(!compiled.has_errors(), "{:#?}", compiled.diagnostics);
        Rc::new(compiled.behavior.bytecode().expect("bytecode"))
    }

    #[test]
    fn a_game_starts_its_audio_when_a_reload_adds_it_and_swaps_it_after() {
        inline();
        install_game_audio(Some(start));
        let mut store = NodeStore::new();
        let mut states = StateStore::new();
        let mut bindings = BindingTable::new();
        let mut lists = VirtualLists::new();
        let mut text_edits = TextEdits::new();
        let mut projectors = SemanticProjector::new();
        let root = {
            let mut cx = BuildCx::with_reactive(
                &mut store,
                &mut states,
                &mut bindings,
                &mut lists,
                &mut text_edits,
                &mut projectors,
            );
            viso::view!("fixtures/game.vs")(&mut cx).id()
        };
        let session = game_session(&store, root).expect("a game");
        assert_eq!(STARTS.with(Cell::get), 1, "asked once");
        assert!(!session.borrow().has_audio(), "no audio system, no device");

        let swap = |session: &Rc<std::cell::RefCell<GameSession>>, synth| {
            let module = module(synth);
            let vm = GameSession::stage(&module, &viso_game::natives()).expect("links");
            session
                .borrow_mut()
                .reload(module, vm, None)
                .expect("swaps");
        };
        swap(&session, true);
        assert_eq!(STARTS.with(Cell::get), 2, "the reload added a synth");
        assert!(session.borrow().has_audio());
        assert!(session.borrow_mut().audio_linked(), "linked");

        swap(&session, true);
        assert_eq!(RELOADS.with(Cell::get), 1, "swapped on the running device");
        assert_eq!(STARTS.with(Cell::get), 2);

        // The app goes to the background and comes back: the output pauses
        // once and plays again once.
        let count = |n: &'static std::thread::LocalKey<Cell<u32>>| n.with(Cell::get);
        store.suspend(&states);
        store.suspend(&states);
        assert_eq!(count(&PAUSES), 1, "paused once");
        assert!(!PLAYING.with(Cell::get));
        store.resume();
        store.resume();
        assert_eq!(count(&RESUMES), 1, "played again once");
        assert!(PLAYING.with(Cell::get));

        // An output that was not playing is not started by a resume.
        PLAYING.with(|p| p.set(false));
        store.suspend(&states);
        store.resume();
        assert_eq!(count(&RESUMES), 1, "not the framework's to start");
        install_game_audio(None);
    }

    thread_local! {
        static PLAYED: std::cell::RefCell<Vec<Sound>> = const { std::cell::RefCell::new(Vec::new()) };
    }

    /// A device that only plays the Kit's sounds, recording what it is
    /// handed.
    struct Speaker;

    impl GameAudioDevice for Speaker {
        fn reload(&mut self, _: &Module, _: &Natives) -> Result<(), String> {
            Ok(())
        }

        fn collect(&mut self) {}

        fn play(&mut self, cue: Cue) {
            PLAYED.with(|p| p.borrow_mut().push(cue.sound));
        }
    }

    /// Opens a speaker for a module that cues sounds, as the app's device
    /// does.
    fn speak(
        module: &Module,
        _: &Natives,
        _: Option<&'static NativeCode>,
    ) -> Result<Option<StartedAudio>, String> {
        Ok(plays_sound(module).then(|| (Box::new(Speaker) as Box<dyn GameAudioDevice>, None)))
    }

    #[test]
    fn the_sounds_a_game_cues_reach_its_device_once_each() {
        inline();
        install_game_audio(Some(speak));
        let mut store = NodeStore::new();
        let mut states = StateStore::new();
        let mut bindings = BindingTable::new();
        let mut lists = VirtualLists::new();
        let mut text_edits = TextEdits::new();
        let mut projectors = SemanticProjector::new();
        let root = {
            let mut cx = BuildCx::with_reactive(
                &mut store,
                &mut states,
                &mut bindings,
                &mut lists,
                &mut text_edits,
                &mut projectors,
            );
            viso::view!("fixtures/sounding.vs")(&mut cx).id()
        };
        let session = game_session(&store, root).expect("a game");
        assert!(
            session.borrow().has_audio(),
            "a game that cues sounds opens one"
        );
        assert!(
            !session.borrow_mut().audio_linked(),
            "no audio system to link"
        );
        for _ in 0..3 {
            store.run_frame_clients(1.0 / 60.0);
        }
        store.frame_clients_key(viso::ui::input::Key::Space, true);
        store.run_frame_clients(1.0 / 60.0);
        store.run_frame_clients(1.0 / 60.0);
        let played = PLAYED.with(|p| p.take());
        assert_eq!(
            played,
            [
                Sound::Sfx(Sfx::Coin),
                Sound::Tone {
                    wave: Wave::Sine,
                    from: 440.0,
                    to: 880.0,
                    seconds: 0.1
                },
                Sound::Sfx(Sfx::Jump),
            ]
        );
        assert!(
            session.borrow().scheduler().stage().cues().is_empty(),
            "drained"
        );
        install_game_audio(None);
    }
}
