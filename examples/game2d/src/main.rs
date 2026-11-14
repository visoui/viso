//! Moonmint: a small 2D platformer written in `.vs`. Pip hops the ledges
//! of a moonlit hollow catching the mints the moon sheds; a mint left too
//! long sours into a Grumble, which Pip pops by landing on it. The game is a
//! fixed-step system drawn flat through an orthographic camera, stepped by
//! the planar rigid server, its ledges one-way; its HUD ordinary components
//! reading the game's queries.

use viso::prelude::*;

struct Game;

impl Application for Game {
    fn new(cx: &mut AppCx) -> Self {
        cx.use_packaged_fonts(viso::packaged_fonts!());
        planar();
        Game
    }

    fn window_config(&self) -> WindowConfig {
        WindowConfig {
            title: "Moonmint".to_owned(),
            size: (960.0, 600.0),
            ..WindowConfig::default()
        }
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        viso::view!("app.vs")(cx);
    }
}

/// Has the game step on the planar server, the 2D one.
fn planar() {
    viso_game_view::install_plugin(|| Box::new(viso_game_rigid::PlanarPhysics));
}

fn main() {
    viso::run::<Game>();
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use viso::__test_support::{DrivenApp, drive_scripted_frames};
    use viso::platform::{KeyCode, Modifiers, RawEvent, RawKey, WindowId};
    use viso::ui::input::Key;
    use viso::ui::{
        BindingTable, BuildCx, ComputedStore, EffectStore, NodeId, NodeStore, SemanticProjector,
        StateStore, TextEdits, VirtualLists, settle_states,
    };
    use viso_image::snapshot::{Image, compare};

    const TICK: f64 = 1.0 / 60.0;

    /// Has the game this test starts tick in the frame that sends the tick,
    /// so each frame shows what its input did, the same on every run.
    fn inline() {
        viso_game_view::set_session_executor(Some(viso_game_view::SessionExecutor::Inline));
        super::planar();
    }

    /// The app driven through the frame loop, its game ticking inline.
    fn driven(script: Vec<RawEvent>, stride: Duration, extra: u32) -> DrivenApp<super::Game> {
        inline();
        drive_scripted_frames::<super::Game>(script, stride, extra)
    }

    /// The screen built into a bare node store, its game ticked one tick a
    /// frame and its HUD settled after each, with nothing drawn: the
    /// gameplay runs as fast as the rules do.
    struct Screen {
        store: NodeStore,
        states: StateStore,
        bindings: BindingTable,
        lists: VirtualLists,
        projectors: SemanticProjector,
        computeds: ComputedStore,
        effects: EffectStore,
        root: NodeId,
    }

    impl Screen {
        fn new() -> Screen {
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
                viso::view!("app.vs")(&mut cx).id()
            };
            let mut screen = Screen {
                store,
                states,
                bindings,
                lists,
                projectors,
                computeds: ComputedStore::new(),
                effects: EffectStore::new(),
                root,
            };
            screen.settle();
            screen
        }

        fn settle(&mut self) {
            settle_states(
                &mut self.store,
                &mut self.states,
                &mut self.bindings,
                &mut self.computeds,
                &mut self.projectors,
                &mut self.effects,
                &mut self.lists,
                &mut Vec::new(),
            )
            .expect("the HUD settles");
        }

        /// Runs `n` frames of one tick each.
        fn run(&mut self, n: usize) {
            for _ in 0..n {
                self.store.run_frame_clients(TICK);
                self.settle();
            }
        }

        fn key(&mut self, key: Key, down: bool) {
            self.store.frame_clients_key(key, down);
        }

        /// A tap of `key`: down for a frame, then up.
        fn tap(&mut self, key: Key) {
            self.key(key, true);
            self.run(1);
            self.key(key, false);
            self.run(1);
        }

        /// The texts shown, in tree order.
        fn texts(&self) -> Vec<String> {
            let mut out = Vec::new();
            collect(&self.store, self.root, &mut out);
            out
        }

        fn shows(&self, text: &str) -> bool {
            self.texts().iter().any(|t| t == text)
        }

        /// The number the HUD shows after `label`.
        fn counter(&self, label: &str) -> i64 {
            let texts = self.texts();
            let at = texts
                .iter()
                .position(|t| t == label)
                .unwrap_or_else(|| panic!("no `{label}` in {texts:?}"));
            texts[at + 1].parse().expect("a number")
        }
    }

    fn collect(store: &NodeStore, id: NodeId, out: &mut Vec<String>) {
        if store.hidden(id) {
            return;
        }
        if let Some(request) = store.text_request(id) {
            out.push(request.text.to_string());
        }
        let kids: Vec<_> = store.arena().children(id).collect();
        for kid in kids {
            collect(store, kid, out);
        }
    }

    #[test]
    fn the_title_waits_and_space_starts_the_first_night() {
        let mut screen = Screen::new();
        screen.run(30);
        assert!(screen.shows("MOONMINT"), "{:?}", screen.texts());
        assert!(screen.shows("Press Space to begin"));
        assert_eq!(screen.counter("SCORE"), 0);
        assert_eq!(screen.counter("NIGHT"), 1);
        screen.tap(Key::Space);
        screen.run(2);
        assert!(!screen.shows("MOONMINT"), "the run began");
        assert!(screen.shows("Night 1"), "the night's banner");
    }

    /// A run started from the title after `wait` frames on it.
    fn run_started(wait: usize) -> Screen {
        let mut screen = Screen::new();
        screen.run(wait);
        screen.tap(Key::Space);
        screen
    }

    #[test]
    fn running_to_the_first_mint_catches_it_for_points() {
        let mut screen = run_started(10);
        // The first mint falls ahead of Pip a moment into the run.
        screen.run(45);
        assert_eq!(screen.counter("SCORE"), 0);
        screen.key(Key::D, true);
        screen.run(45);
        screen.key(Key::D, false);
        screen.run(2);
        assert_eq!(screen.counter("SCORE"), 10, "{:?}", screen.texts());
    }

    #[test]
    fn a_hollow_left_alone_sours_until_dawn_and_space_plays_again() {
        let mut screen = run_started(10);
        let mut ticks = 0;
        while !screen.shows("DAWN BREAKS") {
            screen.run(60);
            ticks += 60;
            assert!(ticks < 60 * 240, "the Grumbles take every lantern in time");
        }
        assert!(
            !screen.shows("Press Space to play again"),
            "a moment's rest first"
        );
        screen.tap(Key::Space);
        assert!(screen.shows("DAWN BREAKS"), "too soon to start over");
        screen.run(70);
        assert!(screen.shows("Press Space to play again"));
        screen.tap(Key::Space);
        screen.run(1);
        assert!(!screen.shows("DAWN BREAKS"), "a new run");
        assert!(screen.shows("Night 1"));
        assert_eq!(screen.counter("SCORE"), 0);
        assert_eq!(screen.counter("NIGHT"), 1);
    }

    #[test]
    fn the_same_input_plays_the_same_night() {
        let play = || {
            let mut screen = run_started(25);
            screen.key(Key::D, true);
            screen.run(120);
            screen.key(Key::Space, true);
            screen.run(30);
            screen.key(Key::Space, false);
            screen.key(Key::D, false);
            screen.key(Key::A, true);
            screen.run(600);
            screen.texts()
        };
        assert_eq!(play(), play());
    }

    /// The app driven through the frame loop in a small window, so the
    /// software raster draws each frame quickly.
    fn drive(script: &[RawEvent]) -> DrivenApp<super::Game> {
        let mut events = vec![RawEvent::Resized {
            window: WindowId(1),
            width: 160,
            height: 100,
        }];
        events.extend_from_slice(script);
        driven(
            events,
            Duration::from_nanos(16_666_667),
            script.len() as u32 + 6,
        )
    }

    fn frames(n: usize) -> Vec<RawEvent> {
        (0..n)
            .flat_map(|_| {
                [
                    RawEvent::Wakeup,
                    RawEvent::RedrawRequested {
                        window: WindowId(1),
                    },
                ]
            })
            .collect()
    }

    fn raw(code: KeyCode, pressed: bool) -> RawEvent {
        RawEvent::Key(RawKey {
            window: WindowId(1),
            code,
            logical: code.us_char(),
            pressed,
            repeat: false,
            modifiers: Modifiers::default(),
        })
    }

    fn press(code: KeyCode) -> Vec<RawEvent> {
        let mut out = vec![raw(code, true)];
        out.extend(frames(2));
        out.push(raw(code, false));
        out.extend(frames(2));
        out
    }

    /// The shown node under `id` labelled `label`.
    fn labelled(store: &NodeStore, id: NodeId, label: &str) -> bool {
        if store.hidden(id) {
            return false;
        }
        if store
            .semantics(id)
            .is_some_and(|s| s.label.as_deref() == Some(label))
        {
            return true;
        }
        let kids: Vec<_> = store.arena().children(id).collect();
        kids.into_iter().any(|kid| labelled(store, kid, label))
    }

    fn on_screen(app: &DrivenApp<super::Game>, label: &str) -> bool {
        app.root()
            .is_some_and(|root| labelled(app.store(), root, label))
    }

    /// Frames of the app at its own size as it runs, for a look at it:
    /// written to the directory `GAME2D_SHOTS` names, when it names one.
    /// Slow without optimizations, as the software raster draws every frame.
    #[test]
    fn shots() {
        let Some(dir) = std::env::var_os("GAME2D_SHOTS") else {
            return;
        };
        let dir = std::path::PathBuf::from(dir);
        let shoot = |script: &[RawEvent], ticks: u32, name: &str| {
            let app = driven(
                script.to_vec(),
                Duration::from_nanos(16_666_667) * ticks,
                script.len() as u32 + 2,
            );
            let (w, h, bgra) = app.pixels().expect("the window has a surface");
            let image = Image::from_bgra8(w, h, &bgra).to_png();
            std::fs::write(dir.join(format!("{name}.png")), image).unwrap();
        };
        let mut script = frames(20);
        shoot(&script, 1, "title");
        script.extend(press(KeyCode::Space));
        script.extend(frames(48));
        script.push(raw(KeyCode::D, true));
        script.extend(frames(40));
        script.push(raw(KeyCode::Space, true));
        script.extend(frames(25));
        script.push(raw(KeyCode::Space, false));
        script.extend(frames(30));
        script.push(raw(KeyCode::D, false));
        script.push(raw(KeyCode::A, true));
        script.extend(frames(20));
        shoot(&script, 1, "play");
        script.push(raw(KeyCode::A, false));
        script.extend(frames(400));
        shoot(&script, 4, "later");
    }

    /// A night begun drawn by a game on the simulation thread as by one
    /// ticking inline: the same hollow, ledges and ground, the frames apart
    /// only where a tick behind moves a mint or a star twinkles.
    #[test]
    fn a_night_draws_alike_on_the_simulation_thread() {
        let shoot = |executor: viso_game_view::SessionExecutor| {
            let mut script = vec![RawEvent::Resized {
                window: WindowId(1),
                width: 480,
                height: 300,
            }];
            script.extend(frames(1));
            script.extend(press(KeyCode::Space));
            script.extend(frames(20));
            super::planar();
            viso_game_view::set_session_executor(Some(executor));
            let app =
                drive_scripted_frames::<super::Game>(script, Duration::from_nanos(16_666_667), 4);
            let (w, h, bgra) = app.pixels().expect("the window has a surface");
            Image::from_bgra8(w, h, &bgra)
        };
        let inline = shoot(viso_game_view::SessionExecutor::Inline);
        let threaded = shoot(viso_game_view::SessionExecutor::Thread);
        if let Some(dir) = std::env::var_os("GAME2D_SHOTS") {
            let dir = std::path::PathBuf::from(dir);
            std::fs::write(dir.join("night-inline.png"), inline.to_png()).unwrap();
            std::fs::write(dir.join("night-threaded.png"), threaded.to_png()).unwrap();
        }
        let comparison = compare(&inline, &threaded, 0.1);
        let pixels = u64::from(inline.width) * u64::from(inline.height);
        assert!(
            comparison.same_size && comparison.differing * 50 < pixels,
            "the threaded frame departs from the inline one: {comparison:?}"
        );
    }

    /// A run's first catch in a small window, its beats four ticks apart, as `golden/first-catch.png` holds it: the sky, the hollow
    /// drawn flat, the confetti of the catch and the HUD over them.
    #[test]
    fn the_first_catch_matches_its_golden() {
        let mut script = vec![RawEvent::Resized {
            window: WindowId(1),
            width: 400,
            height: 250,
        }];
        script.extend(frames(1));
        script.extend(press(KeyCode::Space));
        // The first mint waits ahead: run into it.
        script.push(raw(KeyCode::D, true));
        // The script lands first, then nine beats of four ticks each run
        // Pip onto the mint just as it is caught.
        let app = driven(script, Duration::from_nanos(16_666_667) * 4, 9);
        let (w, h, bgra) = app.pixels().expect("the window has a surface");
        let image = Image::from_bgra8(w, h, &bgra);
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("golden/first-catch.png");
        if std::env::var_os("BLESS").is_some() {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, image.to_png()).unwrap();
            return;
        }
        let golden = Image::from_png(&std::fs::read(&path).expect("the golden exists; BLESS=1"))
            .expect("the golden decodes");
        let comparison = compare(&golden, &image, 0.0);
        assert!(
            comparison.same_size && comparison.differing == 0,
            "the frame departs from its golden: {comparison:?}"
        );
    }

    #[test]
    fn escape_pauses_a_run_and_goes_on() {
        let mut script = frames(2);
        script.extend(press(KeyCode::Space));
        script.extend(press(KeyCode::Escape));
        let app = drive(&script);
        assert!(on_screen(&app, "PAUSED"), "the shortcut paused the run");
        script.extend(press(KeyCode::Escape));
        let app = drive(&script);
        assert!(!on_screen(&app, "PAUSED"), "and resumed it");
    }

    #[test]
    fn escape_on_the_title_starts_nothing() {
        let mut script = frames(2);
        script.extend(press(KeyCode::Escape));
        let app = drive(&script);
        assert!(on_screen(&app, "MOONMINT"));
        assert!(!on_screen(&app, "PAUSED"), "only a run pauses");
    }

    #[test]
    fn a_gamepad_starts_a_run() {
        use viso::platform::backend::headless::HeadlessGamepads;
        use viso::platform::{GamepadButton, GamepadState};
        let pads = HeadlessGamepads::default();
        let pad = pads.connect("Test Pad");
        pads.idle();
        let mut south = GamepadState::default();
        south.set(GamepadButton::South, true);
        pads.set(pad, south);
        pads.set(pad, GamepadState::default());
        let app = viso::__test_support::drive_gamepad_frames::<super::Game>(
            vec![RawEvent::Resized {
                window: WindowId(1),
                width: 160,
                height: 100,
            }],
            pads,
            Duration::from_nanos(16_666_667),
            8,
        );
        assert!(!on_screen(&app, "MOONMINT"), "South jumped into a run");
        assert!(on_screen(&app, "Night 1"));
    }
}
