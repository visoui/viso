//! The Quick Game Kit: terrain, prefabs, behaviors and vehicles lower to
//! ordinary world commands and replay bit for bit; camera, particles, sound
//! and debug draw are Presentation commands landing on the stage; a
//! misspelled Kit method or variant suggests the nearest.

use std::rc::Rc;

use std::sync::Arc;
use viso_game::kit::{Model, RumbleCue, Sfx, Sound, Synth};
use viso_game::{BodyKind, Extracted, Scheduler};

use viso_behavior::native::Vec3;
use viso_behavior::native::{NativeLibrary, NativeObject, NativeType, Natives, Obj, STANDARD};
use viso_behavior::{Budget, Module, Vm};
use viso_dsl::frontend::{Origin, compile_file_for};
use viso_dsl::hir::{Determinism, TargetProfile};

fn origin() -> Origin {
    Origin {
        package: "app".to_owned(),
        module: vec!["main".to_owned()],
        language: None,
        ..Default::default()
    }
}

fn compiled(source: &str, profile: TargetProfile) -> viso_dsl::frontend::Compiled {
    let profile = TargetProfile {
        tick_rate: 30,
        determinism: Determinism::CrossPlatform,
        ..profile
    };
    compile_file_for(source, &origin(), viso_game::natives(), profile)
}

fn module_for(source: &str, profile: TargetProfile) -> Rc<Module> {
    let compiled = compiled(source, profile);
    let errors: Vec<_> = compiled.errors().collect();
    assert!(errors.is_empty(), "{errors:#?}");
    Rc::new(compiled.behavior.bytecode().expect("verified bytecode"))
}

fn game_for(source: &str, seed: u64) -> Scheduler {
    let mut vm = Vm::new(
        module_for(source, TargetProfile::default()),
        Budget::default(),
    );
    vm.link(&viso_game::natives(), &[]).expect("link");
    Scheduler::with_seed(vm, seed).expect("a started game")
}

fn entities(game: &Scheduler) -> Vec<Extracted> {
    let mut out = Vec::new();
    game.world().extract(1.0, &mut out);
    out
}

fn by_model(game: &Scheduler, model: Model) -> Extracted {
    entities(game)
        .into_iter()
        .find(|e| e.model == model)
        .unwrap_or_else(|| panic!("no {model:?}"))
}

const IMPORTS: &str = "\
import viso::game::quick::{QuickGame, QuickStart, QuickFrame};
import viso::game::{EntityId, Bundle, GameTag};
import viso::input::InputAxis;
import viso::game::kit::{CameraRig, Terrain, Prefab, Particle, Sfx, Wave};
import viso::math::Vec3F32;
";

const ARENA: &str = r#"
export system Arena implements QuickGame {
    state hero: Option<EntityId> = Option::None;
    state ticks = 0;

    action start(cx: QuickStart) {
        cx.kit.terrain(Terrain::hills(64.0, 3.0).seed(5));
        let h = cx.spawn(Bundle::prefab(Prefab::hero).at(Vec3F32::new(0.0f32, 0.9f32, 0.0f32)).tag(GameTag::player));
        hero = Option::Some(h);
        let m = cx.spawn(Bundle::prefab(Prefab::monster).at(Vec3F32::new(6.0f32, 0.8f32, 0.0f32)));
        cx.kit.chase(m, GameTag::player, 20.0, 3.0);
        let v = cx.spawn(Bundle::prefab(Prefab::villager).at(Vec3F32::new(-4.0f32, 0.85f32, 4.0f32)));
        cx.kit.wander(v, 3.0, 1.5, 500ms);
        let g = cx.spawn(Bundle::prefab(Prefab::hero).at(Vec3F32::new(0.0f32, 0.9f32, -6.0f32)).model(Model::robot));
        cx.kit.patrol(g, [Vec3F32::new(3.0f32, 0.0f32, -6.0f32), Vec3F32::new(-3.0f32, 0.0f32, -6.0f32)], 2.0);
        cx.kit.camera(CameraRig::third_person(h).distance(8.0));
        cx.kit.sound(Sfx::powerup);
    }

    action fixed(frame: QuickFrame) {
        ticks += 1;
        if ticks == 10 {
            frame.kit.burst(Particle::confetti, Vec3F32::new(0.0f32, 1.0f32, 0.0f32), 40);
            frame.kit.sound_at(Sfx::coin, Vec3F32::new(4.0f32, 1.0f32, 0.0f32));
            frame.kit.shake(0.3, 0.5);
            frame.kit.rumble(0.8, 0.4, 0.25);
        }
        frame.kit.debug_line(Vec3F32::new(0.0f32, 0.0f32, 0.0f32), Vec3F32::new(0.0f32, 2.0f32, 0.0f32));
    }
}
"#;

fn arena() -> String {
    format!("{IMPORTS}import viso::game::kit::Model;\n{ARENA}")
}

#[test]
fn the_kit_builds_terrain_spawns_prefabs_and_steers_them() {
    let mut game = game_for(&arena(), 7);
    let all = entities(&game);
    assert!(
        all.iter().all(|e| e.model != Model::Ground),
        "terrain is static"
    );
    assert!(all.iter().all(|e| e.model != Model::Auto));
    // The terrain's blocks are static cells, drawn as ground.
    let ground: usize = game
        .world()
        .static_cells()
        .iter()
        .flat_map(|(_, _, data)| data.as_ref().expect("the data").batches.clone())
        .filter(|b| b.mesh == viso_game::level::StaticMesh::Kit(Model::Ground))
        .map(|b| b.boxes.len())
        .sum();
    assert!(ground > 1, "hills are more than the ground block");
    let hero = by_model(&game, Model::Hero);
    assert_eq!(hero.kind, BodyKind::Character);
    let monster = by_model(&game, Model::Monster);
    let start = monster.position.x;
    for _ in 0..30 {
        game.frame(1.0 / 30.0);
    }
    assert!(game.take_faults().is_empty());
    let monster = by_model(&game, Model::Monster);
    assert!(
        (start - monster.position.x - 3.0).abs() < 0.05,
        "it chased the hero 3 m in a second: {} -> {}",
        start,
        monster.position.x
    );
    assert!(
        monster.facing[0] < -0.99,
        "it faces the hero: {:?}",
        monster.facing
    );
    let robot = by_model(&game, Model::Robot);
    assert!(
        (robot.position.x - 2.0).abs() < 0.05,
        "{}",
        robot.position.x
    );
    let villager = by_model(&game, Model::Villager);
    let moved = (villager.position.x + 4.0).abs() + (villager.position.z - 4.0).abs();
    assert!(moved > 0.1, "it wandered");
}

#[test]
fn kit_steering_replays_into_the_same_snapshot() {
    let run = |seed| {
        let mut game = game_for(&arena(), seed);
        game.step(90);
        (game.snapshot().hash(), entities(&game))
    };
    let (a, entities_a) = run(11);
    let (b, entities_b) = run(11);
    assert_eq!(a, b);
    assert_eq!(entities_a, entities_b);
    let (c, _) = run(12);
    assert_ne!(a, c, "the wanderer draws from the seed");

    let mut game = game_for(&arena(), 11);
    game.step(40);
    let saved = game.snapshot();
    game.step(50);
    let end = game.snapshot().hash();
    game.restore(&saved);
    game.step(50);
    assert_eq!(game.snapshot().hash(), end, "a restored kit game resumes");
    assert_eq!(game.snapshot().hash(), a);
}

#[test]
fn presentation_commands_land_on_the_stage_once() {
    let mut game = game_for(&arena(), 7);
    let cues: Vec<_> = game.stage().cues().iter().map(|c| c.sound).collect();
    assert_eq!(cues, [Sound::Sfx(Sfx::Powerup)], "the start's sound");
    game.stage_mut().drain_cues().for_each(drop);
    for _ in 0..12 {
        game.frame(1.0 / 30.0);
    }
    let stage = game.stage();
    assert_eq!(stage.cues().len(), 1);
    let coin = stage.cues()[0];
    assert_eq!(coin.sound, Sound::Sfx(Sfx::Coin));
    let place = coin.place.expect("a placed coin");
    assert!(
        place.dir[0] > 0.0,
        "the coin sounds right of the camera: {place:?}"
    );
    assert!(stage.particles() > 0 && stage.particles() <= 40);
    // Release builds strip debug drawing.
    let lines = if cfg!(debug_assertions) { 1 } else { 0 };
    assert_eq!(stage.debug_shapes().count(), lines, "the last tick's line");
    assert_eq!(
        stage.rumble_cue(),
        Some(RumbleCue {
            strong: 0.8,
            weak: 0.4,
            seconds: 0.25
        })
    );
    let view = stage.view();
    let hero = by_model(&game, Model::Hero).position;
    assert!(view.eye.z > hero.z + 5.0, "behind the hero: {view:?}");
    drop(stage);

    // A replayed tick issues nothing twice.
    let saved = game.snapshot();
    game.stage_mut().drain_cues().for_each(drop);
    assert!(game.stage_mut().take_rumble().is_some());
    game.step(3);
    game.restore(&saved);
    game.step(3);
    assert!(game.stage().cues().is_empty());
    assert_eq!(game.stage().rumble_cue(), None);
    // Those ticks issue only the debug line, which release builds strip.
    assert_eq!(game.replayed_commands() > 0, cfg!(debug_assertions));

    let mut synth = Synth::new(48000.0);
    let mut out = vec![0.0f32; 4800 * 2];
    synth.play(&coin);
    synth.render(&mut out, 2);
    assert!(out.iter().any(|s| s.abs() > 0.01), "the cue renders");
}

#[test]
fn a_release_build_removes_kit_debug_draw() {
    let release = TargetProfile {
        release: true,
        ..TargetProfile::default()
    };
    let mut vm = Vm::new(module_for(&arena(), release), Budget::default());
    vm.link(&viso_game::natives(), &[]).expect("link");
    let mut game = Scheduler::new(vm).expect("a started game");
    game.frame(1.0 / 30.0);
    assert_eq!(game.stage().debug_shapes().count(), 0);
}

const CAR: &str = r#"
export system Driver implements QuickGame {
    state car: Option<EntityId> = Option::None;
    state ticks = 0;

    action start(cx: QuickStart) {
        cx.kit.terrain(Terrain::flat(200.0));
        car = Option::Some(cx.spawn(Bundle::prefab(Prefab::car).at(Vec3F32::new(0.0f32, 0.6f32, 0.0f32))));
    }

    action fixed(frame: QuickFrame) {
        ticks += 1;
        match car {
            Option::Some(id) => {
                let steer = if ticks > 30 { 1.0 } else { 0.0 };
                frame.kit.drive(id, 1.0, steer);
            },
            Option::None => {},
        }
    }
}
"#;

#[test]
fn a_driven_vehicle_accelerates_along_its_facing_and_turns() {
    let mut game = game_for(&format!("{IMPORTS}{CAR}"), 1);
    game.step(30);
    let car = by_model(&game, Model::Car);
    assert!(car.position.z < -5.0, "forward is -z: {:?}", car.position);
    assert!(car.position.x.abs() < 1e-4);
    assert_eq!(car.facing, [0.0, -1.0]);
    game.step(30);
    let car = by_model(&game, Model::Car);
    assert!(car.facing[0] > 0.5, "it turned right: {:?}", car.facing);
    assert!(car.position.x > 0.5);
}

const PLACED: &str = r#"
export system Placer implements QuickGame {
    state peak: F32 = 0.0f32;

    action start(cx: QuickStart) {
        let land = Terrain::hills(64.0, 4.0).seed(7);
        cx.kit.terrain(land);
        for i in 0..64 {
            let x = -31.5 + (i as F64);
            let h = land.height_at(x, 9.0);
            if h > peak {
                peak = h;
            }
        }
        let top = land.height_at(-19.0, 9.0);
        cx.spawn(Bundle::prefab(Prefab::hero).at(Vec3F32::new(-19.0f32, top + 0.9f32, 9.0f32)));
    }

    action fixed(frame: QuickFrame) {}
}
"#;

#[test]
fn a_game_places_a_body_on_the_terrain_by_its_height() {
    let mut game = game_for(
        &format!("{IMPORTS}import viso::game::kit::Model;\n{PLACED}"),
        1,
    );
    let terrain = viso_game::kit::Terrain::hills(64.0, 4.0).seed(7);
    let top = terrain.height_at(-19.0, 9.0).expect("a height");
    let hero = by_model(&game, Model::Hero).position;
    assert_eq!(hero.y, top + 0.9);
    game.step(30);
    assert!(game.take_faults().is_empty());
    let rested = by_model(&game, Model::Hero).position;
    assert!(
        (rested.y - hero.y).abs() < 1e-3,
        "it stands where it was put: {rested:?}"
    );
    let module = game.vm().module();
    let layout = module.layout(module.systems()[0].component);
    let peak = game.instance(0).states()[layout.state("peak").expect("peak")].clone();
    assert!(peak.as_float().is_some_and(|p| p >= 1.0), "{peak:?}");
}

fn errors(source: &str) -> Vec<(String, Vec<String>)> {
    compiled(&format!("{IMPORTS}{source}"), TargetProfile::default())
        .errors()
        .map(|d| {
            let fixes = d.fixes.iter().map(|f| f.title.clone()).collect();
            (d.code.to_string(), fixes)
        })
        .collect()
}

fn quick(body: &str) -> String {
    format!(
        "export system G implements QuickGame {{
    action start(cx: QuickStart) {{ {body} }}
    action fixed(frame: QuickFrame) {{}}
}}"
    )
}

#[test]
fn a_misspelled_kit_method_or_variant_suggests_the_nearest() {
    assert_eq!(
        errors(&quick("cx.kit.sond(Sfx::coin);")),
        [("E2001".to_owned(), vec!["replace with `sound`".to_owned()])]
    );
    assert_eq!(
        errors(&quick("cx.kit.sound(Sfx::jmp);")),
        [("E2001".to_owned(), vec!["replace with `jump`".to_owned()])]
    );
    // Only methods returning what the call must produce are suggested.
    assert_eq!(
        errors(&quick(
            "let at: Vec3F32 = cx.kit.facin(cx.spawn(Bundle::player()));"
        )),
        [("E2001".to_owned(), vec!["replace with `facing`".to_owned()])]
    );
}

#[test]
fn the_kit_tags_its_methods_by_layer() {
    // Simulation methods are reproducible on every target; a Presentation
    // method returns nothing and may be called from the Simulation too.
    assert!(
        errors(&quick(
            "let e = cx.spawn(Bundle::player()); cx.kit.wander(e, 2.0, 1.0, 1s); \
         cx.kit.beep(Wave::saw, 220.0, 440.0, 0.2); cx.kit.emit(e, Particle::smoke);"
        ))
        .is_empty()
    );
}

/// A handle with two methods one edit from `spexd`: `speed` returns an
/// `F64`, `spend` nothing.
#[derive(Debug)]
struct Gauge;

impl NativeObject for Gauge {
    const PATH: &'static str = "app::probe::Gauge";
}

static GAUGE: NativeLibrary = NativeLibrary {
    path: "app::probe",
    version: 1,
    functions: &[
        viso_behavior::native!(action "gauge" |_cx| -> Obj<Gauge> { Ok(Obj::new(Gauge)) })
            .reproducible(Determinism::CrossPlatform),
    ],
    types: &[NativeType::new(
        "Gauge",
        &[
            viso_behavior::native!(fn "speed" |_cx, this: Obj<Gauge>| -> f64 { Ok(1.0) }),
            viso_behavior::native!(action "spend" |_cx, this: Obj<Gauge>| -> () { Ok(()) }),
        ],
    )],
    traits: &[],
    derives: &[],
    widgets: &[],
    session: None,
};

#[test]
fn a_misspelled_method_suggests_those_returning_the_expected_type() {
    let mut natives = Natives::new();
    natives.extend(STANDARD).expect("standard");
    natives.extend(viso_game::NATIVES).expect("game");
    natives.register(&GAUGE).expect("gauge");
    let natives = Arc::new(natives);
    let fixes = |body: &str| -> Vec<String> {
        let source = format!(
            "import app::probe;\n{}",
            quick(&format!("let g = probe::gauge(); {body}"))
        );
        let compiled = compile_file_for(
            &format!("{IMPORTS}{source}"),
            &origin(),
            natives.clone(),
            TargetProfile::default(),
        );
        let errors: Vec<_> = compiled.errors().collect();
        assert_eq!(errors.len(), 1, "{errors:#?}");
        assert_eq!(errors[0].code, "E2001");
        errors[0].fixes.iter().map(|f| f.title.clone()).collect()
    };
    assert_eq!(fixes("let s: F64 = g.spexd();"), ["replace with `speed`"]);
    assert_eq!(
        fixes("g.spexd();"),
        ["replace with `speed`", "replace with `spend`"]
    );
}

const SIDE_ON: &str = r#"
export system Side implements QuickGame {
    state ticks = 0;

    action start(cx: QuickStart) {
        let h = cx.spawn(Bundle::prefab(Prefab::hero).at(Vec3F32::new(3.0f32, 0.9f32, 0.0f32)));
        cx.kit.camera(CameraRig::follow(h).pitch(0.0).distance(30.0).ortho(18.0).flat().lag(0.0));
    }

    action fixed(frame: QuickFrame) {
        ticks += 1;
    }
}
"#;

#[test]
fn an_orthographic_flat_rig_sees_the_world_side_on() {
    let mut game = game_for(&format!("{IMPORTS}{SIDE_ON}"), 1);
    game.frame(1.0 / 30.0);
    let view = game.stage().view();
    assert_eq!(view.ortho, 18.0, "{view:?}");
    assert!(view.flat);
    assert!(
        (view.eye.x - 3.0).abs() < 1e-4 && (view.eye.z - 30.0).abs() < 1e-3,
        "level with the hero, looking along -z: {view:?}"
    );
    assert_eq!(view.eye.y, view.target.y, "no pitch");

    let refused = format!(
        "{IMPORTS}{}",
        SIDE_ON.replace(".ortho(18.0)", ".ortho(0.0)")
    );
    let mut vm = Vm::new(
        module_for(&refused, TargetProfile::default()),
        Budget::default(),
    );
    vm.link(&viso_game::natives(), &[]).expect("link");
    assert!(
        Scheduler::new(vm).is_err(),
        "an orthographic view is more than 0 metres tall"
    );
}

#[test]
fn a_fixed_sun_is_refused_on_terraces_and_below_the_horizon() {
    for (to, why) in [
        (
            ".seed(5).sun(Vec3F32::new(0.4f32, 0.8f32, 0.3f32))",
            "kit.terrain lays terraces: a fixed sun lights a scene's terrain",
        ),
        (
            ".seed(5).sun(Vec3F32::new(0.4f32, -0.8f32, 0.3f32))",
            "a fixed sun is above the horizon",
        ),
    ] {
        let refused = arena().replacen(".seed(5)", to, 1);
        assert_ne!(refused, arena());
        let mut vm = Vm::new(
            module_for(&refused, TargetProfile::default()),
            Budget::default(),
        );
        vm.link(&viso_game::natives(), &[]).expect("link");
        assert!(Scheduler::new(vm).is_err(), "{why}");
    }
}

#[test]
fn a_module_that_cues_a_kit_sound_says_so() {
    assert!(viso_game::kit::plays_sound(&module_for(
        &arena(),
        TargetProfile::default()
    )));
    assert!(!viso_game::kit::plays_sound(&module_for(
        &format!("{IMPORTS}{CAR}"),
        TargetProfile::default()
    )));
}

#[test]
fn a_module_that_cues_a_sound_from_a_graph_or_a_cutscene_says_so() {
    let graph = r#"
import viso::game::{Startup, GameStart, Bundle};
import viso::game::kit::{AnimGraph, Sfx};
const STEPS: AnimGraph = AnimGraph::new().clip("walk", "Walk").event(0.5f32, Sfx::step);
export system Steps implements Startup {
    action startup(cx: GameStart) { cx.kit.animate(cx.spawn(Bundle::player()), STEPS); }
}
"#;
    let cutscene = r#"
import viso::game::{Startup, GameStart};
import viso::game::kit::{Sequence, Sfx};
export system Intro implements Startup {
    action startup(cx: GameStart) { cx.kit.sequence(Sequence::new().sound(1.0, Sfx::explode)); }
}
"#;
    for source in [graph, cutscene] {
        let module = module_for(source, TargetProfile::default());
        assert!(viso_game::kit::plays_sound(&module), "{source}");
    }
}

const LIT: &str = r#"
export system Lit implements QuickGame {
    state lamp: Option<EntityId> = Option::None;
    state ticks = 0;

    action start(cx: QuickStart) {
        let h = cx.spawn(Bundle::prefab(Prefab::hero).at(Vec3F32::new(2.0f32, 0.9f32, 0.0f32)));
        lamp = Option::Some(h);
        cx.kit.light(h, Vec3F32::new(1.0f32, 0.8f32, 0.6f32), 4.0, 6.0);
        cx.kit.bar(h, 1.2, 1.5, Vec3F32::new(0.9f32, 0.1f32, 0.1f32));
        cx.kit.label(h, "Hero", 1.6, 14.0, Vec3F32::new(1.0f32, 1.0f32, 1.0f32));
        let m = cx.spawn(Bundle::prefab(Prefab::monster).at(Vec3F32::new(-3.0f32, 0.8f32, 0.0f32)));
        cx.kit.label(m, "Monster", 1.4, 12.0, Vec3F32::new(1.0f32, 0.3f32, 0.2f32));
        cx.kit.light(m, Vec3F32::new(1.0f32, 1.0f32, 1.0f32), 8.0, 10.0);
        cx.kit.cone(m, Vec3F32::new(0.0f32, -2.0f32, 0.0f32), 20.0, 120.0);
        cx.kit.light_at(Vec3F32::new(0.0f32, 3.0f32, 0.0f32), Vec3F32::new(0.2f32, 0.4f32, 1.0f32), 2.0, 9.0);
    }

    action fixed(frame: QuickFrame) {
        ticks += 1;
        if ticks == 30 {
            match lamp {
                Option::Some(h) => { frame.world.despawn(h); }
                Option::None => {}
            }
        }
        if ticks == 60 {
            frame.kit.clear_lights();
        }
    }
}
"#;

#[test]
fn a_stage_light_bar_and_label_follow_their_entity_and_go_with_it() {
    let mut game = game_for(&format!("{IMPORTS}{LIT}"), 3);
    // Before a frame placed them, only the fixed light is drawn.
    assert_eq!(game.stage().lights().count(), 1);
    game.frame(1.0 / 60.0);
    let lights: Vec<_> = game.stage().lights().copied().collect();
    assert_eq!(lights.len(), 3, "{lights:?}");
    let hero = by_model(&game, Model::Hero).position;
    let on_hero = lights.iter().find(|l| l.cone.is_none() && l.range == 6.0);
    let on_hero = on_hero.expect("the hero's light");
    assert!((on_hero.at - hero).length() < 1e-3, "{on_hero:?} {hero:?}");
    assert_eq!(on_hero.color, [1.0, 0.8, 0.6]);
    let bars: Vec<_> = game.stage().bars().copied().collect();
    assert_eq!(bars.len(), 1);
    assert!((bars[0].at - (hero + Vec3::new(0.0, 1.2, 0.0))).length() < 1e-3);
    assert_eq!(bars[0].fraction, 1.0, "at most full");
    let labels: Vec<_> = game.stage().labels().cloned().collect();
    assert_eq!(labels.len(), 2, "{labels:?}");
    assert!(labels[0].on < labels[1].on, "by entity");
    let named = labels
        .iter()
        .find(|l| &*l.text == "Hero")
        .expect("the hero's label");
    assert!((named.at - (hero + Vec3::new(0.0, 1.6, 0.0))).length() < 1e-3);
    assert_eq!(named.size, 14.0);
    let spot = lights.iter().find_map(|l| l.cone).expect("the spot");
    assert!((spot.direction.y + 1.0).abs() < 1e-6, "pointing down");
    assert!(
        (spot.outer - 89f32.to_radians()).abs() < 1e-6,
        "at most 89°"
    );
    assert!((spot.inner - 20f32.to_radians()).abs() < 1e-6);
    // The hero gone, so is its light.
    game.step(40);
    game.frame(1.0 / 60.0);
    assert_eq!(game.stage().lights().count(), 2);
    assert_eq!(game.stage().bars().count(), 0, "the bar went with the hero");
    let labels: Vec<_> = game.stage().labels().map(|l| l.text.clone()).collect();
    assert_eq!(labels, [Box::from("Monster")], "the label too");
    game.step(40);
    game.frame(1.0 / 60.0);
    assert_eq!(game.stage().lights().count(), 0, "cleared");
}

const ANIMATED: &str = r#"
import viso::game::kit::AnimGraph;

const HERO_MOVES: AnimGraph = AnimGraph::new()
    .blend("move", "speed").point(0.0f32, "Idle").point(3.0f32, "Run").event(0.5f32, Sfx::step)
    .once("wave", "Wave").rate(1.5f32)
    .above("move", "wave", "greet", 0.5f32, 0.2f32)
    .ended("wave", "move", 0.3f32)
    .layer("arms", "Spine", "aiming")
    .blend2("hold", "aim_x", "aim_y").point2(0.0f32, 0.0f32, "Hold").point2(1.0f32, 0.0f32, "AimRight")
    .additive("breath", "", "")
    .clip("breathe", "Breathe");

export system Animated implements QuickGame {
    state hero: Option<EntityId> = Option::None;
    state ticks = 0;

    action start(cx: QuickStart) {
        let h = cx.spawn(Bundle::prefab(Prefab::hero).at(Vec3F32::new(2.0f32, 0.9f32, 0.0f32)));
        hero = Option::Some(h);
        cx.kit.animate(h, HERO_MOVES);
        cx.kit.anim_param(h, "greet", 1.0f32);
        cx.kit.look_at(h, "Head", Vec3F32::new(0.0f32, 2.0f32, 5.0f32));
        cx.kit.reach(h, "Hand_L", Vec3F32::new(1.0f32, 1.0f32, 1.0f32));
        cx.kit.reach_toward(h, "Foot_L", Vec3F32::new(0.2f32, 0.0f32, 0.3f32), Vec3F32::new(0.0f32, 0.5f32, 2.0f32));
        cx.kit.look_along(h, "Eye_L", 2, Vec3F32::new(0.0f32, 2.0f32, 5.0f32));
        cx.kit.aim_weight(h, "Hand_L", 0.25f32);
        let m = cx.spawn(Bundle::prefab(Prefab::monster).at(Vec3F32::new(-3.0f32, 0.8f32, 0.0f32)));
        cx.kit.attach(m, h, "Hand_R");
    }

    action fixed(frame: QuickFrame) {
        ticks += 1;
        if ticks == 30 {
            match hero {
                Option::Some(h) => { frame.world.despawn(h); }
                Option::None => {}
            }
        }
    }
}
"#;

#[test]
fn an_animated_entity_holds_its_graph_params_aims_and_sockets_and_goes_with_them() {
    let mut game = game_for(&format!("{IMPORTS}{ANIMATED}"), 3);
    game.frame(1.0 / 60.0);
    let stage = game.stage();
    let animators = stage.animators();
    assert_eq!(animators.len(), 1);
    let a = &animators[0];
    let graph = a.graph.graph();
    assert_eq!(graph.states.len(), 4);
    assert_eq!(graph.states[1].rate, 1.5);
    assert_eq!(graph.states[0].events, [(0.5, viso_game::kit::Sfx::Step)]);
    assert_eq!(graph.states[2].layer, 1);
    assert_eq!(graph.layers[1].mask.as_deref(), Some("Spine"));
    assert!(!graph.layers[1].additive);
    assert!(graph.layers[2].additive && graph.layers[2].mask.is_none());
    assert_eq!(graph.states[3].layer, 2);
    assert_eq!(
        &*graph.params,
        &[
            "speed".into(),
            "rise".into(),
            "greet".into(),
            "aiming".into(),
            "aim_x".into(),
            "aim_y".into()
        ]
    );
    assert_eq!(a.params[2], 1.0, "set by name");
    assert_eq!(a.aims.len(), 4);
    let aim = |n: &str| a.aims.iter().find(|x| &*x.node == n).unwrap();
    assert_eq!(aim("Hand_L").weight, 0.25);
    assert_eq!(aim("Head").above, 0);
    assert_eq!(aim("Eye_L").above, 2);
    assert!(aim("Foot_L").pole.is_some() && aim("Hand_L").pole.is_none());
    assert_eq!(stage.sockets().len(), 1);
    assert_eq!(&*stage.sockets()[0].socket, "Hand_R");
    assert_eq!(stage.sockets()[0].to, a.on);
    drop(stage);
    // Its entity gone, so are its animator and what was attached to it.
    game.step(40);
    game.frame(1.0 / 60.0);
    assert!(game.stage().animators().is_empty());
    assert!(game.stage().sockets().is_empty());
}

#[test]
fn a_graph_naming_a_state_it_lacks_fails_to_compile() {
    let source = format!(
        "{IMPORTS}import viso::game::kit::AnimGraph;\n\
         const G: AnimGraph = AnimGraph::new().clip(\"idle\", \"Idle\").ended(\"idle\", \"swim\", 0.1f32);\n\
         export system S implements QuickGame {{ action start(cx: QuickStart) {{}} action fixed(frame: QuickFrame) {{}} }}\n"
    );
    let compiled = compiled(&source, TargetProfile::default());
    let errors: Vec<String> = compiled.errors().map(|e| format!("{e:?}")).collect();
    assert!(errors.iter().any(|e| e.contains("swim")), "{errors:#?}");
}

const CUTSCENE: &str = r#"
import viso::game::kit::Sequence;

const INTRO: Sequence = Sequence::new()
    .blend(0.5, 0.5)
    .shot(0.0, Vec3F32::new(0.0f32, 3.0f32, 10.0f32), Vec3F32::new(0.0f32, 1.0f32, 0.0f32))
    .shot_on(2.0, "hero", Vec3F32::new(0.0f32, 1.5f32, 3.0f32), Vec3F32::new(0.0f32, 1.0f32, 0.0f32)).fov(40.0)
    .cut(3.0, Vec3F32::new(20.0f32, 5.0f32, 0.0f32), Vec3F32::new(0.0f32, 0.0f32, 0.0f32))
    .bars(0.0, 0.5, 0.12)
    .fade(3.5, 0.5, Vec3F32::new(0.0f32, 0.0f32, 0.0f32), 1.0)
    .sound(1.0, Sfx::coin)
    .say(1.0, 1.5, "Here he is.")
    .debris(3.0, Vec3F32::new(0.0f32, 2.0f32, 0.0f32), 12, 0.3, 5.0, Vec3F32::new(0.5f32, 0.4f32, 0.3f32))
    .end(4.0);

export system Intro implements QuickGame {
    action start(cx: QuickStart) {
        let h = cx.spawn(Bundle::prefab(Prefab::hero).at(Vec3F32::new(2.0f32, 0.9f32, 0.0f32)));
        cx.kit.camera(CameraRig::fixed(Vec3F32::new(0.0f32, 10.0f32, 14.0f32), Vec3F32::new(0.0f32, 0.0f32, 0.0f32)));
        cx.spawn(Bundle::block(Vec3F32::new(40.0f32, 1.0f32, 40.0f32)).at(Vec3F32::new(0.0f32, -0.5f32, 0.0f32)));
        cx.kit.cast("hero", h);
        cx.kit.sequence(INTRO);
        cx.kit.debris(Vec3F32::new(5.0f32, 1.0f32, 5.0f32), 20, 0.25, 4.0, Vec3F32::new(0.6f32, 0.6f32, 0.6f32));
    }

    action fixed(frame: QuickFrame) {}
}
"#;

#[test]
fn a_sequence_moves_the_view_through_its_shots_and_cues_its_beats() {
    let mut game = game_for(&format!("{IMPORTS}{CUTSCENE}"), 3);
    game.stage_mut().drain_cues().for_each(drop);
    let until = |game: &mut Scheduler, t: f32| {
        while game.stage().sequence_time().is_some_and(|s| s < t) {
            game.frame(1.0 / 60.0);
        }
        game.stage().sequence_time()
    };
    // Eased over from the game camera, its bars coming in.
    until(&mut game, 0.2);
    let view = game.stage().view();
    assert!(view.eye.y < 10.0 && view.eye.y > 3.0, "{view:?}");
    assert!(game.stage().look().bars > 0.0 && game.stage().look().bars < 0.12);
    assert_eq!(game.stage().caption(), None);
    // The coin and the caption at a second.
    until(&mut game, 1.05);
    let cues: Vec<_> = game.stage().cues().iter().map(|c| c.sound).collect();
    assert_eq!(cues, [Sound::Sfx(Sfx::Coin)]);
    assert_eq!(game.stage().caption(), Some("Here he is."));
    assert_eq!(game.stage().look().bars, 0.12);
    // On the hero, falling, at two seconds, through its own lens.
    until(&mut game, 2.0).expect("playing");
    let view = game.stage().view();
    let id = by_model(&game, Model::Hero).id;
    let hero = game
        .world()
        .interpolated(id, game.frame_alpha())
        .expect("the hero");
    let want = hero + Vec3::new(0.0, 1.5, 3.0);
    assert!((view.eye - want).length() < 0.05, "{view:?} {want:?}");
    assert!((view.fov - 40.0).abs() < 0.5, "{}", view.fov);
    // Cut away: there at once.
    until(&mut game, 3.0);
    let view = game.stage().view();
    assert_eq!(view.eye, Vec3::new(20.0, 5.0, 0.0));
    assert_eq!(game.stage().caption(), None, "its second and a half over");
    // Ended: faded out, the game camera back, the bars left as they were.
    until(&mut game, 9.0);
    game.frame(1.0 / 60.0);
    let stage = game.stage();
    assert_eq!(stage.sequence_time(), None);
    assert_eq!(stage.view().eye, Vec3::new(0.0, 10.0, 14.0));
    assert_eq!(stage.look().fade_amount, 1.0);
    assert_eq!(stage.look().bars, 0.12);
    assert_eq!(stage.cues().len(), 1, "the coin once");
}

#[test]
fn debris_flies_lands_on_the_ground_and_a_seek_shows_it_as_old_as_it_is() {
    let mut game = game_for(&format!("{IMPORTS}{CUTSCENE}"), 3);
    // The start's burst, once the physics has stepped and knows the floor.
    for _ in 0..15 {
        game.frame(1.0 / 60.0);
    }
    assert_eq!(game.stage().debris_count(), 20, "the start's burst");
    for _ in 0..60 {
        game.frame(1.0 / 60.0);
    }
    for c in game.stage().debris() {
        let low = c.half.iter().copied().fold(f32::MAX, f32::min);
        assert!(c.at[1] >= low - 1e-3, "on the floor, not through it: {c:?}");
    }
    // The sequence's burst, at three seconds: none before; sought past
    // it, there as it would be by then.
    game.stage_mut().seek_sequence(2.5);
    game.frame(1.0 / 60.0);
    let before = game.stage().debris_count();
    let mut fresh = game_for(&format!("{IMPORTS}{CUTSCENE}"), 3);
    for _ in 0..15 {
        fresh.frame(1.0 / 60.0);
    }
    fresh.stage_mut().seek_sequence(3.5);
    fresh.frame(1.0 / 60.0);
    assert_eq!(fresh.stage().debris_count(), 20 + 12);
    assert_eq!(before, 20);
    let late: Vec<_> = fresh.stage().debris().skip(20).collect();
    assert!(
        late.iter().any(|c| (c.at[0] - 0.0).abs() > 0.3),
        "half a second out, flung apart: {late:?}"
    );
}

const SOFT_PROPS: &str = r#"
export system Props implements QuickGame {
    action start(cx: QuickStart) {
        cx.spawn(Bundle::block(Vec3F32::new(40.0f32, 1.0f32, 40.0f32)).at(Vec3F32::new(0.0f32, -0.5f32, 0.0f32)));
        let h = cx.spawn(Bundle::prefab(Prefab::hero).at(Vec3F32::new(2.0f32, 0.9f32, 0.0f32)));
        let pole = cx.spawn(Bundle::block(Vec3F32::new(0.1f32, 0.1f32, 0.1f32)).at(Vec3F32::new(-3.0f32, 2.5f32, 0.0f32)));
        cx.kit.jelly(h, 0.5, Vec3F32::new(0.2f32, 0.9f32, 0.3f32));
        cx.kit.cloth(pole, 1.0, 1.5, Vec3F32::new(0.8f32, 0.1f32, 0.1f32));
        cx.kit.wind(Vec3F32::new(0.0f32, 0.0f32, 4.0f32));
    }

    action fixed(frame: QuickFrame) {}
}
"#;

#[test]
fn a_jelly_follows_its_entity_and_a_cloth_hangs_in_the_wind() {
    let mut game = game_for(&format!("{IMPORTS}{SOFT_PROPS}"), 3);
    for _ in 0..180 {
        game.frame(1.0 / 60.0);
    }
    let stage = game.stage();
    let softs: Vec<_> = stage.softs().collect();
    assert_eq!(softs.len(), 2);
    let hero = by_model(&game, Model::Hero).id;
    let at = game
        .world()
        .interpolated(hero, game.frame_alpha())
        .expect("the hero");
    let jelly = softs.iter().find(|s| s.owner == hero).expect("the jelly");
    let n = jelly.positions().len() as f32;
    let c = jelly
        .positions()
        .iter()
        .fold(Vec3::ZERO, |a, &p| a + Vec3::from_array(p))
        / n;
    assert!((c - at).length() < 0.1, "about the hero: {c:?} {at:?}");
    let cloth = softs.iter().find(|s| s.owner != hero).expect("the cloth");
    let low = cloth
        .positions()
        .iter()
        .map(|p| p[1])
        .fold(f32::MAX, f32::min);
    let out = cloth
        .positions()
        .iter()
        .map(|p| p[2])
        .fold(f32::MIN, f32::max);
    // Lifted by the wind, never longer than it is.
    assert!(low > 0.95 && low < 2.4, "below the pole: {low}");
    assert!(out > 0.2, "blown along the wind: {out}");
    drop(stage);
    game.stage_mut().drop_soft(hero);
    assert_eq!(game.stage().softs().count(), 1);
}

#[test]
fn a_skipped_sequence_ends_as_it_would_with_nothing_cued() {
    let mut game = game_for(&format!("{IMPORTS}{CUTSCENE}"), 3);
    game.frame(1.0 / 60.0);
    game.stage_mut().drain_cues().for_each(drop);
    game.stage_mut().seek_sequence(3.2);
    game.frame(1.0 / 60.0);
    assert_eq!(game.stage().view().eye, Vec3::new(20.0, 5.0, 0.0));
    game.stage_mut().skip_sequence();
    let stage = game.stage();
    assert_eq!(stage.sequence_time(), None);
    assert_eq!(stage.look().fade_amount, 1.0);
    assert_eq!(stage.look().bars, 0.12);
    assert!(stage.cues().is_empty(), "the coin passed by");
}

#[test]
fn a_carve_hides_its_target_s_model_and_holds_the_cut_in_its_own_space() {
    let source = format!(
        "{IMPORTS}import viso::game::kit::{{CarveOp, Model}};\n{}",
        r#"
export system Carving implements QuickGame {
    state ticks = 0;

    action start(cx: QuickStart) {
        let wall = cx.spawn(Bundle::prefab(Prefab::wall).at(Vec3F32::new(2.0f32, 1.5f32, 0.0f32)));
        cx.kit.carve(wall, CarveOp::subtract, Model::cube, Vec3F32::new(3.0f32, 1.0f32, 0.0f32), Vec3F32::new(1.0f32, 1.0f32, 2.0f32));
        cx.kit.carve(wall, CarveOp::union, Model::sphere, Vec3F32::new(2.0f32, 3.0f32, 0.0f32), Vec3F32::new(1.0f32, 1.0f32, 1.0f32));
    }

    action fixed(frame: QuickFrame) {
        ticks += 1;
    }
}
"#
    );
    let run = || {
        let mut game = game_for(&source, 3);
        game.step(5);
        game
    };
    let game = run();
    let wall = entities(&game)
        .into_iter()
        .find(|e| e.half_extents.x == 2.0)
        .expect("the wall");
    assert_eq!(wall.model, Model::Hidden, "drawn by its carved solid");
    let world = game.world();
    let store = world.store();
    assert_eq!(
        store.get::<viso_game::Carved>(wall.id).map(|c| c.model),
        Some(Model::Cube as u16)
    );
    let c = store.component::<viso_game::Carve>().expect("carves");
    let mut carves: Vec<(viso_game::EntityId, viso_game::Carve)> = Vec::new();
    for t in store.matching(&[c], &[]) {
        let table = store.table(t);
        for p in 0..table.pages() {
            let rows = table.column::<viso_game::Carve>(p).expect("a column");
            carves.extend(table.entities(p).iter().copied().zip(rows.iter().copied()));
        }
    }
    carves.sort_by_key(|(e, _)| *e);
    assert_eq!(carves.len(), 2);
    let [(_, cut), (_, added)] = [carves[0], carves[1]];
    assert_eq!(cut.target, wall.id);
    // About the wall's centre, and half the size asked.
    assert_eq!(cut.at.to_array(), [1.0, -0.5, 0.0]);
    assert_eq!(cut.half.to_array(), [0.5, 0.5, 1.0]);
    assert_eq!(cut.shape, Model::Cube as u16);
    assert_eq!(added.op, viso_game::kit::CarveOp::Union as u16);
    assert_eq!(added.at.to_array(), [0.0, 1.5, 0.0]);
    drop(store);
    assert_eq!(game.snapshot().hash(), run().snapshot().hash());
}
