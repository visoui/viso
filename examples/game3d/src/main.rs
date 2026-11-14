//! Starfall Isle: a small 3D game written in `.vs`.
//!
//! A star broke over a terraced island at dusk. Pip, the lamplighter,
//! gathers its shards before night falls and relights the beacon on the
//! plaza, while Mossbacks chase and clockwork Tickers patrol. The game is a
//! `system` (`island.vs`); its HUD, title, pause and end cards are ordinary
//! components over a `GameViewport` reading the game's queries (`app.vs`).

use viso::prelude::*;

struct Starfall;

impl Application for Starfall {
    fn new(cx: &mut AppCx) -> Self {
        // A face of its own, so the HUD draws the same on every host,
        // headless included.
        cx.use_packaged_fonts(viso::packaged_fonts!());
        Starfall
    }

    fn window_config(&self) -> WindowConfig {
        WindowConfig {
            title: "Starfall Isle".to_owned(),
            size: (1100.0, 680.0),
            ..WindowConfig::default()
        }
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        let _root = viso::view!("app.vs")(cx).id();
        #[cfg(test)]
        tests::ROOT.with(|r| r.set(Some(_root)));
    }
}

fn main() {
    viso::run::<Starfall>();
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;
    use std::time::Duration;

    use viso::__private::viso_behavior::persist::PERSIST_CAPABILITY;
    use viso::__private::viso_behavior::{Budget, Module, Value, Vm};
    use viso::__private::viso_view::headless::{HeadlessSurface, SessionSheet};
    use viso::__test_support::{DrivenApp, drive_scripted_frames};
    use viso::platform::{KeyCode, Modifiers, RawEvent, RawKey, WindowId};
    use viso_dsl::frontend::{Origin, compile_file_for};
    use viso_dsl::hir::{CapabilitySet, TargetProfile};
    use viso_game_view::viso_game::{EntityId, Extracted, InputTape, Scheduler};
    use viso_game_view::{game_session, render_sheet};
    use viso_image::snapshot::{Image, compare};

    thread_local! {
        /// The root of the view, which runs the game.
        pub(super) static ROOT: Cell<Option<viso::ui::NodeId>> = const { Cell::new(None) };
    }

    const SEED: u64 = 0x5eed;
    const TRUE: Value = Value::Int(1);
    const FALSE: Value = Value::Int(0);

    /// The tag bits of `island.vs`'s `Tag`, in declaration order.
    const PIP: u64 = 1 << 0;
    const JEEP: u64 = 1 << 1;
    const SHARD: u64 = 1 << 2;
    const COIN: u64 = 1 << 3;
    const MOSSBACK: u64 = 1 << 4;
    const BEACON: u64 = 1 << 7;

    /// The game's systems, compiled as the view compiles them.
    fn module() -> Rc<Module> {
        let mut capabilities = CapabilitySet::new();
        capabilities.insert(PERSIST_CAPABILITY);
        let compiled = compile_file_for(
            include_str!("island.vs"),
            &Origin {
                package: "starfall".into(),
                module: vec!["island".into()],
                language: None,
                ..Default::default()
            },
            viso_game_view::viso_game::natives(),
            TargetProfile {
                capabilities,
                ..TargetProfile::default()
            },
        );
        let errors: Vec<_> = compiled.errors().collect();
        assert!(errors.is_empty(), "{errors:#?}");
        Rc::new(compiled.behavior.bytecode().expect("bytecode"))
    }

    /// The game on `seed`, played by the text tape `tape`.
    fn game(tape: &str) -> Scheduler {
        let mut vm = Vm::new(module(), Budget::default());
        vm.link(&viso_game_view::viso_game::natives(), &[PERSIST_CAPABILITY])
            .expect("links");
        let mut game = Scheduler::with_seed(vm, SEED).expect("the game starts");
        game.play(InputTape::parse(tape, SEED, 60).expect("a tape"))
            .expect("the tape fits");
        game
    }

    /// Runs `ticks` ticks, failing on any fault.
    fn run(game: &mut Scheduler, ticks: u32) {
        game.step(ticks);
        let faults = game.take_faults();
        assert!(faults.is_empty(), "{faults:#?}");
    }

    fn state(game: &Scheduler, name: &str) -> Value {
        let module = game.vm().module();
        let layout = module.layout(module.systems()[0].component);
        let slot = layout
            .state(name)
            .unwrap_or_else(|| panic!("no state {name}"));
        game.instance(0).states()[slot].clone()
    }

    fn int(game: &Scheduler, name: &str) -> i64 {
        state(game, name)
            .as_int()
            .unwrap_or_else(|| panic!("{name} is no integer"))
    }

    /// What the HUD's query `name` reads.
    fn query(game: &mut Scheduler, name: &str) -> Value {
        let chunk = {
            let module = game.vm().module();
            let layout = module.layout(module.systems()[0].component);
            layout
                .member(name)
                .unwrap_or_else(|| panic!("no query {name}"))
        };
        game.query(0, chunk).expect("the query runs")
    }

    /// The phase, as its variant index: title, playing, paused, won, lost.
    fn phase(game: &mut Scheduler) -> i64 {
        query(game, "phase").as_int().expect("an enum")
    }

    const TITLE: i64 = 0;
    const PLAYING: i64 = 1;
    const PAUSED: i64 = 2;
    const WON: i64 = 3;
    const LOST: i64 = 4;

    fn bodies(game: &Scheduler) -> Vec<Extracted> {
        let mut out = Vec::new();
        game.world().extract(1.0, &mut out);
        out
    }

    fn tagged(game: &Scheduler, tag: u64) -> Vec<Extracted> {
        bodies(game)
            .into_iter()
            .filter(|e| e.tags & tag != 0)
            .collect()
    }

    fn one(game: &Scheduler, tag: u64) -> Extracted {
        let found = tagged(game, tag);
        assert_eq!(found.len(), 1, "one body tagged {tag:#b}");
        found[0]
    }

    /// Pip touching `other` this tick.
    fn touch(game: &mut Scheduler, other: EntityId) {
        let pip = one(game, PIP).id;
        game.push_collision(pip, other);
        run(game, 1);
    }

    /// A round under way: the title, then Enter.
    const BEGUN: &str = "5: tap Start\n";

    #[test]
    fn the_island_wakes_on_the_title_and_a_round_begins_on_enter() {
        let mut game = game(BEGUN);
        run(&mut game, 3);
        assert_eq!(phase(&mut game), TITLE);
        assert!(bodies(&game).len() > 50, "trees and the round's bodies");
        let mut terrain = Vec::new();
        game.world().extract_statics(&mut terrain);
        assert!(terrain.len() > 30, "the terrain's static blocks");
        assert_eq!(tagged(&game, SHARD).len(), 10);
        assert_eq!(tagged(&game, COIN).len(), 12);
        assert_eq!(tagged(&game, MOSSBACK).len(), 4);
        // The shards fall from the sky onto the hills.
        let high = tagged(&game, SHARD)
            .iter()
            .map(|s| s.position.y)
            .fold(0.0, f32::max);
        assert!(high > 10.0, "{high}");
        run(&mut game, 5);
        assert_eq!(phase(&mut game), PLAYING);
        assert_eq!(query(&mut game, "seconds_left"), Value::Int(120));
        assert_eq!(query(&mut game, "lives"), Value::Int(3));
        assert_eq!(query(&mut game, "shards_left"), Value::Int(10));
        run(&mut game, 240);
        for shard in tagged(&game, SHARD) {
            assert!(shard.position.y < 4.5, "it landed: {:?}", shard.position);
        }
        assert_eq!(query(&mut game, "seconds_left"), Value::Int(116));
    }

    #[test]
    fn keys_walk_pip_away_from_the_camera_and_jump() {
        let mut game = game(&format!(
            "{BEGUN}10..40: axis move = (0, 1)\n50: tap Jump\n"
        ));
        run(&mut game, 9);
        let from = one(&game, PIP).position;
        run(&mut game, 31);
        let to = one(&game, PIP).position;
        // The camera looks along -z: forward is -z, at 6.5 m/s for half a second.
        assert!((from.z - to.z - 3.25).abs() < 0.2, "{from:?} -> {to:?}");
        assert!((to.x - from.x).abs() < 0.01);
        run(&mut game, 20);
        assert!(one(&game, PIP).position.y > to.y + 1.0, "it jumped");
    }

    #[test]
    fn the_camera_turns_and_pip_walks_the_way_it_looks() {
        // Turned a quarter right, forward is +x.
        let mut game = game(&format!(
            "{BEGUN}10..60: press TurnRight\n70..100: axis move = (0, 1)\n"
        ));
        run(&mut game, 69);
        assert!((state(&game, "yaw").as_float().unwrap() - 90.0).abs() < 1e-6);
        let from = one(&game, PIP).position;
        run(&mut game, 31);
        let to = one(&game, PIP).position;
        assert!(
            to.x - from.x > 2.5 && (to.z - from.z).abs() < 0.1,
            "{from:?} -> {to:?}"
        );
    }

    #[test]
    fn a_shard_and_a_coin_raise_the_score() {
        let mut game = game(BEGUN);
        run(&mut game, 10);
        let shard = tagged(&game, SHARD)[0].id;
        touch(&mut game, shard);
        assert_eq!(query(&mut game, "score"), Value::Int(100));
        assert_eq!(query(&mut game, "shards_left"), Value::Int(9));
        assert!(!game.world().is_alive(shard), "gathered");
        assert!(!game.stage().cues().is_empty(), "with a chime");
        let coin = tagged(&game, COIN)[0].id;
        touch(&mut game, coin);
        assert_eq!(query(&mut game, "score"), Value::Int(110));
        assert_eq!(tagged(&game, COIN).len(), 11);
    }

    #[test]
    fn every_shard_then_the_beacon_wins_the_round() {
        let mut game = game(BEGUN);
        run(&mut game, 10);
        let beacon = one(&game, BEACON).id;
        touch(&mut game, beacon);
        assert_eq!(
            phase(&mut game),
            PLAYING,
            "the beacon waits for every shard"
        );
        for shard in tagged(&game, SHARD) {
            touch(&mut game, shard.id);
        }
        assert_eq!(query(&mut game, "shards_left"), Value::Int(0));
        touch(&mut game, beacon);
        assert_eq!(phase(&mut game), WON);
        let seconds = 120 - 1;
        assert_eq!(int(&game, "points"), 1000 + seconds * 5 + 3 * 100);
        assert_eq!(query(&mut game, "best"), Value::Int(int(&game, "points")));
    }

    #[test]
    fn mossbacks_take_the_lamps_then_enter_plays_again() {
        let mut game = game(&format!("{BEGUN}400: tap Start\n"));
        run(&mut game, 10);
        let coin = tagged(&game, COIN)[0].id;
        touch(&mut game, coin);
        let mossback = tagged(&game, MOSSBACK)[0].id;
        touch(&mut game, mossback);
        assert_eq!(query(&mut game, "lives"), Value::Int(2));
        // Sheltered a moment, a second strike takes nothing.
        touch(&mut game, mossback);
        assert_eq!(query(&mut game, "lives"), Value::Int(2));
        for lives in [1, 0] {
            run(&mut game, 130);
            touch(&mut game, mossback);
            assert_eq!(query(&mut game, "lives"), Value::Int(lives));
        }
        assert_eq!(phase(&mut game), LOST);
        assert_eq!(query(&mut game, "best"), Value::Int(10));
        let tick = game.clock().tick();
        run(&mut game, (402 - tick) as u32);
        assert_eq!(phase(&mut game), PLAYING, "a new round");
        assert_eq!(query(&mut game, "lives"), Value::Int(3));
        assert_eq!(query(&mut game, "score"), Value::Int(0));
        assert_eq!(tagged(&game, SHARD).len(), 10);
        assert_eq!(tagged(&game, COIN).len(), 12);
        assert_eq!(tagged(&game, PIP).len(), 1);
        assert_eq!(query(&mut game, "best"), Value::Int(10), "the best stays");
    }

    #[test]
    fn the_clock_running_out_ends_the_round() {
        let mut game = game(BEGUN);
        run(&mut game, 6 + 7200);
        assert_eq!(phase(&mut game), LOST);
        assert_eq!(query(&mut game, "seconds_left"), Value::Int(0));
    }

    #[test]
    fn escape_pauses_the_round_and_r_starts_it_over() {
        let mut game = game(&format!(
            "{BEGUN}30: tap Pause\n100: tap Pause\n130: tap Pause\n140: tap Restart\n"
        ));
        run(&mut game, 32);
        assert_eq!(phase(&mut game), PAUSED);
        let left = int(&game, "ticks_left");
        run(&mut game, 60);
        assert_eq!(int(&game, "ticks_left"), left, "the clock holds");
        run(&mut game, 10);
        assert_eq!(phase(&mut game), PLAYING);
        assert!(int(&game, "ticks_left") < left);
        run(&mut game, 30);
        assert_eq!(phase(&mut game), PAUSED);
        run(&mut game, 12);
        assert_eq!(phase(&mut game), PLAYING);
        assert_eq!(int(&game, "round"), 2);
        assert!(int(&game, "ticks_left") > 7200 - 5, "a fresh clock");
    }

    #[test]
    fn pip_drives_the_jeep_and_bowls_a_mossback_home() {
        // Pip starts at (0, 5), the jeep at (5.5, 2.5): walk right, then F.
        let mut game = game(&format!(
            "{BEGUN}10..40: axis move = (1, 0)\n45: tap Board\n50..110: axis move = (0, 1)\n120: tap Board\n"
        ));
        run(&mut game, 44);
        assert_eq!(query(&mut game, "near_jeep"), TRUE);
        run(&mut game, 3);
        assert_eq!(query(&mut game, "driving"), TRUE);
        assert!(tagged(&game, PIP).is_empty(), "Pip is in the jeep");
        let parked = one(&game, JEEP).position;
        run(&mut game, 60);
        let jeep = one(&game, JEEP);
        assert!(
            parked.z - jeep.position.z > 5.0,
            "it drove forward: {:?}",
            jeep.position
        );
        let mossback = tagged(&game, MOSSBACK)[0];
        game.push_collision(jeep.id, mossback.id);
        run(&mut game, 1);
        assert_eq!(query(&mut game, "score"), Value::Int(25));
        assert_eq!(
            query(&mut game, "lives"),
            Value::Int(3),
            "the jeep takes the knock"
        );
        run(&mut game, 15);
        assert_eq!(query(&mut game, "driving"), FALSE);
        let pip = one(&game, PIP).position;
        let jeep = one(&game, JEEP).position;
        let apart = ((pip.x - jeep.x).powi(2) + (pip.z - jeep.z).powi(2)).sqrt();
        assert!(apart > 1.5 && apart < 3.5, "out beside it: {apart}");
    }

    /// The round's opening as a sheet of frames, as `golden/opening.png`
    /// holds it: the shards falling over the hills, the title camera, Pip
    /// setting off.
    #[test]
    fn the_opening_draws_as_its_golden() {
        let tape = InputTape::parse(
            "5: tap Start\n20..70: axis move = (0.3, 1)\n55: tap Jump\n",
            SEED,
            60,
        )
        .expect("a tape");
        let sheet = SessionSheet {
            module: module().encode(),
            tape: tape.encode(),
            frames: 72,
            tiles: 2,
            tile: HeadlessSurface {
                width: 320,
                height: 180,
                scale: 1.0,
            },
            output: String::new(),
        };
        let image = render_sheet(&sheet).expect("the sheet draws");
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("golden/opening.png");
        if std::env::var_os("BLESS").is_some() {
            std::fs::write(&path, image.to_png()).unwrap();
            return;
        }
        let golden = Image::from_png(&std::fs::read(&path).expect("the golden exists; BLESS=1"))
            .expect("the golden decodes");
        let comparison = compare(&golden, &image, 0.05);
        assert!(
            comparison.same_size && comparison.differing == 0,
            "the opening departs from its golden: {comparison:?}"
        );
    }

    // The whole window, HUD over the island, through the software raster:
    // slow without optimized raster crates, so run by hand.
    //
    // cargo test -p viso-example-game3d --config 'profile.dev.package.viso-gpu.opt-level=3' \
    //   --config 'profile.dev.package.viso-gpu-abi.opt-level=3' \
    //   --config 'profile.dev.package.viso-render.opt-level=3' -- --ignored screens

    const WIN: WindowId = WindowId(1);
    /// Eight ticks a frame, so a few frames cover seconds of play.
    const STRIDE: Duration = Duration::from_micros(8 * 16_667 + 100);

    #[derive(Default, Clone)]
    struct Script(Vec<RawEvent>);

    impl Script {
        fn frames(mut self, n: u32) -> Script {
            self.0
                .extend((0..n).map(|_| RawEvent::RedrawRequested { window: WIN }));
            self
        }

        fn key(mut self, code: KeyCode, pressed: bool) -> Script {
            self.0.push(RawEvent::Key(RawKey {
                window: WIN,
                code,
                logical: code.us_char(),
                pressed,
                repeat: false,
                modifiers: Modifiers::default(),
            }));
            self
        }

        fn hold(self, code: KeyCode, frames: u32) -> Script {
            self.key(code, true).frames(frames).key(code, false)
        }

        fn run(&self) -> DrivenApp<super::Starfall> {
            // The script's own beats are its frames, input between them; no
            // budget beats after.
            drive_scripted_frames::<super::Starfall>(self.0.clone(), STRIDE, 0)
        }
    }

    fn png(app: &DrivenApp<super::Starfall>, path: &str) {
        let (w, h, bgra) = app.pixels().expect("the window has a surface");
        std::fs::write(path, Image::from_bgra8(w, h, &bgra).to_png()).expect("written");
        let root = ROOT.with(Cell::get).expect("built");
        let session = game_session(app.store(), root).expect("the view runs the game");
        let session = session.borrow();
        eprintln!(
            "{path}: tick {} mode {:?} left {:?} round {:?} ticks {:?} points {:?}",
            session.clock().tick(),
            session.state("Starfall", "mode"),
            session.state("Starfall", "ticks_left"),
            session.state("Starfall", "round"),
            session.state("Starfall", "ticks"),
            session.state("Starfall", "points")
        );
    }

    #[test]
    #[ignore = "slow: draws whole windows through the software raster"]
    fn screens() {
        let title = Script::default().frames(4);
        png(&title.run(), "/tmp/starfall_title.png");
        let play = title
            .clone()
            .hold(KeyCode::Enter, 1)
            .frames(2)
            .hold(KeyCode::W, 4)
            .hold(KeyCode::D, 3)
            .frames(1);
        png(&play.run(), "/tmp/starfall_play.png");
        let paused = play.clone().hold(KeyCode::Escape, 1).frames(1);
        png(&paused.run(), "/tmp/starfall_paused.png");
        let drive = title
            .hold(KeyCode::Enter, 1)
            .frames(2)
            .hold(KeyCode::D, 4)
            .hold(KeyCode::F, 1)
            .frames(1)
            .hold(KeyCode::W, 6)
            .hold(KeyCode::A, 3)
            .frames(1);
        png(&drive.run(), "/tmp/starfall_drive.png");
    }
}
