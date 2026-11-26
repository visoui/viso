//! Starfall Isle: Stormlight, a 3D game written in `.vs`.
//!
//! A star broke over the isle at dusk. Pip, the lamplighter, gathers its
//! shards from the hills, the houses, the ruins and the rubble before the
//! storm-night swallows the island, and carries their light to the beacon on
//! the plaza, while Mossbacks chase, Tickers sweep the dark with searchlights
//! and Glooms bounce whoever lands on them. The game is a `system`
//! (`island.vs`) stepped by the rigid server; its HUD, title, pause and end
//! cards are ordinary components over a `GameViewport` reading the game's
//! queries, with a shockwave pass of its own (`app.vs`).

use viso::prelude::*;

struct Starfall;

impl Application for Starfall {
    fn new(cx: &mut AppCx) -> Self {
        // The faces in `assets/fonts/`, if it holds any; text draws in the
        // platform's fonts otherwise.
        cx.use_packaged_fonts(viso::packaged_fonts!());
        rigid();
        Starfall
    }

    fn window_config(&self) -> WindowConfig {
        WindowConfig {
            title: "Starfall Isle: Stormlight".to_owned(),
            size: (1200.0, 720.0),
            ..WindowConfig::default()
        }
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        let _root = viso::view!("app.vs")(cx).id();
        #[cfg(test)]
        tests::ROOT.with(|r| r.set(Some(_root)));
    }
}

/// Has the game step on the rigid server: its joints, rope, wheels and
/// crates need one.
fn rigid() {
    viso_game_view::install_plugin(|| Box::new(viso_game_rigid::RigidPhysics));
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
    use viso_game_rigid::Rigid;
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
    const TICKER: u64 = 1 << 5;
    const VILLAGER: u64 = 1 << 6;
    const BEACON: u64 = 1 << 7;
    const GLOOM: u64 = 1 << 8;
    const CRATE: u64 = 1 << 9;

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

    /// The game on `SEED` and the rigid server, played by the text tape `tape`.
    fn game(tape: &str) -> Scheduler {
        let mut vm = Vm::new(module(), Budget::default());
        vm.link(&viso_game_view::viso_game::natives(), &[PERSIST_CAPABILITY])
            .expect("links");
        let mut game =
            Scheduler::with_physics(vm, SEED, Box::new(Rigid::new())).expect("the game starts");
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

    /// Runs up to tick `tick`.
    fn run_to(game: &mut Scheduler, tick: u64) {
        let now = game.clock().tick();
        assert!(now <= tick, "already at {now}");
        run(game, (tick - now) as u32);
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

    fn text(game: &mut Scheduler, name: &str) -> String {
        match query(game, name) {
            Value::Str(s) => s.to_string(),
            other => panic!("{name} is no string: {other:?}"),
        }
    }

    /// The phase, as its variant index.
    fn phase(game: &mut Scheduler) -> i64 {
        query(game, "phase").as_int().expect("an enum")
    }

    const TITLE: i64 = 0;
    const INTRO: i64 = 1;
    const PLAYING: i64 = 2;
    const PAUSED: i64 = 3;
    const WON: i64 = 4;
    const LOST: i64 = 5;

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

    /// Pip, or the jeep with Pip in it, touching `other` this tick.
    fn touch(game: &mut Scheduler, other: EntityId) {
        let me = match tagged(game, PIP).first() {
            Some(pip) => pip.id,
            None => one(game, JEEP).id,
        };
        game.push_collision(me, other);
        run(game, 1);
    }

    /// A round under way: Enter on the title, then Enter skips the intro.
    const BEGUN: &str = "5: tap Start\n20: tap Start\n";
    /// The tick by which `BEGUN` has the round in play.
    const IN_PLAY: u64 = 24;

    fn begun(more: &str) -> Scheduler {
        let mut game = game(&format!("{BEGUN}{more}"));
        run_to(&mut game, IN_PLAY);
        assert_eq!(phase(&mut game), PLAYING);
        game
    }

    #[test]
    fn the_island_wakes_on_the_title_and_enter_plays_the_intro() {
        let mut game = game("5: tap Start\n");
        run(&mut game, 3);
        assert_eq!(phase(&mut game), TITLE);
        assert!(bodies(&game).len() > 60, "the plaza and the round's bodies");
        let mut statics = Vec::new();
        game.world().extract_statics(&mut statics);
        assert!(statics.len() > 30, "the island's static scene");
        // Before the star breaks only the shards indoors, in the ruins and
        // under the rubble are there.
        assert_eq!(tagged(&game, SHARD).len(), 4);
        assert_eq!(tagged(&game, COIN).len(), 16);
        assert_eq!(tagged(&game, MOSSBACK).len(), 4);
        assert_eq!(tagged(&game, TICKER).len(), 2);
        assert_eq!(tagged(&game, VILLAGER).len(), 3);
        assert_eq!(tagged(&game, GLOOM).len(), 3);
        assert_eq!(tagged(&game, CRATE).len(), 13);
        assert_eq!(tagged(&game, JEEP).len(), 1);
        run(&mut game, 5);
        assert_eq!(phase(&mut game), INTRO);
        assert_eq!(query(&mut game, "skippable"), TRUE);
        // The star breaks and its shards fall out of the sky.
        run(&mut game, 100);
        let fallen = tagged(&game, SHARD);
        assert_eq!(fallen.len(), 12);
        let high = fallen.iter().map(|s| s.position.y).fold(0.0, f32::max);
        assert!(high > 15.0, "{high}");
        // The intro ends by itself.
        run_to(&mut game, 6 + 560 + 2);
        assert_eq!(phase(&mut game), PLAYING);
        assert_eq!(query(&mut game, "seconds_left"), Value::Int(180));
        assert_eq!(query(&mut game, "lives"), Value::Int(3));
        assert_eq!(query(&mut game, "shards_left"), Value::Int(12));
        assert_eq!(query(&mut game, "skippable"), FALSE);
        run(&mut game, 240);
        for shard in tagged(&game, SHARD) {
            assert!(shard.position.y < 15.0, "it landed: {:?}", shard.position);
        }
        assert_eq!(query(&mut game, "seconds_left"), Value::Int(176));
    }

    #[test]
    fn keys_walk_pip_away_from_the_camera_sprint_and_jump() {
        let mut game = begun(
            "30..60: axis move = (0, 1)\n70..100: axis move = (0, 1)\n70..100: press Sprint\n110: tap Jump\n",
        );
        run_to(&mut game, 30);
        let from = one(&game, PIP).position;
        run_to(&mut game, 60);
        let walked = one(&game, PIP).position;
        // The camera looks along -z: forward is -z, at 6.5 m/s for half a second.
        assert!(
            (from.z - walked.z - 3.25).abs() < 0.3,
            "{from:?} -> {walked:?}"
        );
        assert!((walked.x - from.x).abs() < 0.05);
        run_to(&mut game, 70);
        let from = one(&game, PIP).position;
        run_to(&mut game, 100);
        let ran = one(&game, PIP).position;
        assert!((from.z - ran.z - 5.0).abs() < 0.4, "{from:?} -> {ran:?}");
        run_to(&mut game, 125);
        assert!(one(&game, PIP).position.y > ran.y + 1.0, "it jumped");
    }

    #[test]
    fn the_camera_turns_and_pip_walks_the_way_it_looks() {
        // Turned a quarter right, forward is +x.
        let mut game = begun("30..75: press TurnRight\n80..110: axis move = (0, 1)\n");
        run_to(&mut game, 80);
        assert!((state(&game, "yaw").as_float().unwrap() - 90.0).abs() < 1e-6);
        let from = one(&game, PIP).position;
        run_to(&mut game, 110);
        let to = one(&game, PIP).position;
        assert!(
            to.x - from.x > 2.5 && (to.z - from.z).abs() < 0.2,
            "{from:?} -> {to:?}"
        );
    }

    #[test]
    fn shards_light_the_braziers_and_coins_raise_the_score() {
        let mut game = begun("");
        let shards: Vec<_> = tagged(&game, SHARD).iter().map(|s| s.id).collect();
        touch(&mut game, shards[0]);
        assert_eq!(query(&mut game, "score"), Value::Int(100));
        assert_eq!(query(&mut game, "shards_left"), Value::Int(11));
        assert!(!game.world().is_alive(shards[0]), "gathered");
        assert!(!game.stage().cues().is_empty(), "with a chime");
        touch(&mut game, shards[1]);
        touch(&mut game, shards[2]);
        assert!(
            text(&mut game, "banner").contains("brazier"),
            "{}",
            text(&mut game, "banner")
        );
        let coin = tagged(&game, COIN)[0].id;
        touch(&mut game, coin);
        assert_eq!(query(&mut game, "score"), Value::Int(310));
        assert_eq!(tagged(&game, COIN).len(), 15);
    }

    #[test]
    fn every_shard_then_the_beacon_wins_the_round() {
        let mut game = begun("");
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
        let seconds = int(&game, "ticks_left") / 60;
        assert_eq!(int(&game, "points"), 1200 + seconds * 5 + 3 * 100);
        assert_eq!(query(&mut game, "best"), Value::Int(int(&game, "points")));
        // The fireworks go up and the storm is gone.
        run(&mut game, 120);
        assert!(state(&game, "celebrate").as_int().unwrap() < 480);
    }

    #[test]
    fn mossbacks_take_the_lamps_then_enter_plays_again() {
        let mut game = begun("600: tap Start\n");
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
        assert_eq!(query(&mut game, "look_name"), Value::str("Noir"));
        run_to(&mut game, 603);
        assert_eq!(phase(&mut game), PLAYING, "a new round");
        assert_eq!(query(&mut game, "lives"), Value::Int(3));
        assert_eq!(query(&mut game, "score"), Value::Int(0));
        assert_eq!(query(&mut game, "look_name"), Value::str("Film"));
        assert_eq!(
            tagged(&game, SHARD).len(),
            12,
            "the round starts without the intro"
        );
        assert_eq!(tagged(&game, COIN).len(), 16);
        assert_eq!(tagged(&game, PIP).len(), 1);
        assert_eq!(query(&mut game, "best"), Value::Int(10), "the best stays");
    }

    #[test]
    fn night_falls_the_storm_rises_and_the_clock_ends_the_round() {
        let mut game = begun("");
        assert!(query(&mut game, "night").as_float().unwrap() < 0.01);
        run(&mut game, 5400);
        let half = query(&mut game, "night").as_float().unwrap();
        assert!((half - 0.5).abs() < 0.01, "{half}");
        run(&mut game, 5400);
        assert_eq!(phase(&mut game), LOST);
        assert_eq!(query(&mut game, "seconds_left"), Value::Int(0));
        assert_eq!(query(&mut game, "night").as_float(), Some(1.0));
    }

    #[test]
    fn escape_pauses_the_round_and_r_starts_it_over() {
        let mut game = begun("40: tap Pause\n100: tap Pause\n130: tap Pause\n140: tap Restart\n");
        run_to(&mut game, 42);
        assert_eq!(phase(&mut game), PAUSED);
        let left = int(&game, "ticks_left");
        run(&mut game, 50);
        assert_eq!(int(&game, "ticks_left"), left, "the clock holds");
        run_to(&mut game, 102);
        assert_eq!(phase(&mut game), PLAYING);
        assert!(int(&game, "ticks_left") < left);
        run_to(&mut game, 132);
        assert_eq!(phase(&mut game), PAUSED);
        run_to(&mut game, 143);
        assert_eq!(phase(&mut game), PLAYING);
        assert_eq!(int(&game, "round"), 2);
        assert!(int(&game, "ticks_left") > 10800 - 5, "a fresh clock");
    }

    #[test]
    fn c_cycles_the_looks_and_m_shows_the_map() {
        let mut game = begun(
            "30: tap Look\n40: tap Look\n50: tap Look\n60: tap Look\n70: tap Map\n80: tap Map\n",
        );
        assert_eq!(query(&mut game, "look_name"), Value::str("Film"));
        for name in ["Noir", "Ink", "Clean", "Film"] {
            run(&mut game, 10);
            assert_eq!(query(&mut game, "look_name"), Value::str(name));
        }
        run_to(&mut game, 72);
        assert_eq!(query(&mut game, "map_view"), TRUE);
        run_to(&mut game, 82);
        assert_eq!(query(&mut game, "map_view"), FALSE);
    }

    #[test]
    fn a_pulse_throws_the_crates_and_recharges() {
        let mut game = begun("40: tap Pulse\n");
        run_to(&mut game, 38);
        let before = tagged(&game, CRATE);
        assert_eq!(query(&mut game, "pulse_ready"), TRUE);
        run_to(&mut game, 42);
        assert_eq!(query(&mut game, "pulse_ready"), FALSE);
        run(&mut game, 30);
        let after = tagged(&game, CRATE);
        let moved = before
            .iter()
            .filter(|b| {
                after
                    .iter()
                    .any(|a| a.id == b.id && (a.position - b.position).length() > 0.5)
            })
            .count();
        assert!(moved >= 6, "{moved} crates flew");
        run(&mut game, 50);
        assert_eq!(query(&mut game, "pulse_ready"), TRUE);
    }

    #[test]
    fn a_gloom_bounces_pip_and_a_villager_points_the_way() {
        let mut game = begun("");
        let gloom = tagged(&game, GLOOM)[0].id;
        let low = one(&game, PIP).position.y;
        touch(&mut game, gloom);
        run(&mut game, 25);
        assert!(one(&game, PIP).position.y > low + 4.0, "thrown high");
        run(&mut game, 60);
        let villager = tagged(&game, VILLAGER)[0].id;
        touch(&mut game, villager);
        let banner = text(&mut game, "banner");
        assert!(banner.contains("glimmers to the"), "{banner}");
    }

    #[test]
    fn pip_drives_the_jeep_on_its_wheels_and_bowls_a_mossback_home() {
        // Pip starts at (0, 6), the jeep at (12.5, 2): walk over, then F.
        let mut game = begun(
            "30..140: axis move = (1, 0.3)\n150: tap Board\n160..250: axis move = (0, 1)\n270: tap Board\n",
        );
        run_to(&mut game, 148);
        assert_eq!(query(&mut game, "near_jeep"), TRUE);
        run_to(&mut game, 152);
        assert_eq!(query(&mut game, "driving"), TRUE);
        assert!(tagged(&game, PIP).is_empty(), "Pip is in the jeep");
        let parked = one(&game, JEEP).position;
        run_to(&mut game, 250);
        let jeep = one(&game, JEEP);
        let gone = (jeep.position - parked).length();
        assert!(gone > 5.0, "it drove: {parked:?} -> {:?}", jeep.position);
        assert!(query(&mut game, "km_h").as_int().unwrap() > 5);
        let mossback = tagged(&game, MOSSBACK)[0];
        game.push_collision(jeep.id, mossback.id);
        run(&mut game, 1);
        assert_eq!(query(&mut game, "score"), Value::Int(25));
        assert_eq!(
            query(&mut game, "lives"),
            Value::Int(3),
            "the jeep takes the knock"
        );
        run_to(&mut game, 275);
        assert_eq!(query(&mut game, "driving"), FALSE);
        let pip = one(&game, PIP).position;
        let jeep = one(&game, JEEP).position;
        let apart = ((pip.x - jeep.x).powi(2) + (pip.z - jeep.z).powi(2)).sqrt();
        assert!(apart > 1.5 && apart < 4.0, "out beside it: {apart}");
    }

    #[test]
    fn the_same_input_plays_the_same_round() {
        let play = || {
            let mut game = begun("30..200: axis move = (0.4, 1)\n80: tap Jump\n120: tap Pulse\n");
            run_to(&mut game, 260);
            bodies(&game)
                .iter()
                .map(|b| (b.id, b.position.to_array()))
                .collect::<Vec<_>>()
        };
        assert_eq!(play(), play());
    }

    /// The round's opening as a sheet of frames, as `golden/opening.png`
    /// holds it: the dusk title, the intro, Pip setting off across the
    /// plaza. The sheet steps the arcade server, so the rigid bodies stand
    /// as plain bodies there.
    #[test]
    fn the_opening_draws_as_its_golden() {
        let tape = InputTape::parse(
            "5: tap Start\n40: tap Start\n50..110: axis move = (0.3, 1)\n90: tap Jump\n",
            SEED,
            60,
        )
        .expect("a tape");
        let sheet = SessionSheet {
            module: module().encode(),
            tape: tape.encode(),
            frames: 112,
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

    // The whole window, HUD and shockwave pass over the island, through the
    // software raster on the rigid server: slow without optimized raster
    // crates, so run by hand.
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
            super::rigid();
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
            "{path}: tick {} mode {:?} left {:?} round {:?} points {:?}",
            session.clock().tick(),
            session.state("Starfall", "mode"),
            session.state("Starfall", "ticks_left"),
            session.state("Starfall", "round"),
            session.state("Starfall", "points")
        );
    }

    #[test]
    #[ignore = "slow: draws whole windows through the software raster"]
    fn screens() {
        let title = Script::default().frames(4);
        png(&title.run(), "/tmp/starfall_title.png");
        let intro = title.clone().hold(KeyCode::Enter, 1).frames(4);
        png(&intro.run(), "/tmp/starfall_intro.png");
        let play = intro
            .clone()
            .hold(KeyCode::Enter, 1)
            .frames(2)
            .hold(KeyCode::W, 4)
            .hold(KeyCode::D, 3)
            .frames(1);
        png(&play.run(), "/tmp/starfall_play.png");
        let pulse = play.clone().hold(KeyCode::X, 1).frames(1);
        png(&pulse.run(), "/tmp/starfall_pulse.png");
        let paused = play.clone().hold(KeyCode::Escape, 1).frames(2);
        png(&paused.run(), "/tmp/starfall_paused.png");
        let drive = intro
            .hold(KeyCode::Enter, 1)
            .frames(2)
            .hold(KeyCode::D, 13)
            .hold(KeyCode::W, 1)
            .hold(KeyCode::F, 1)
            .frames(1)
            .hold(KeyCode::W, 8)
            .hold(KeyCode::A, 3)
            .frames(1);
        png(&drive.run(), "/tmp/starfall_drive.png");
    }
}
