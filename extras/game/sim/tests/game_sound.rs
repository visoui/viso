//! Sampled sound end to end: a game names WAV files with `asset("….wav")`,
//! plays them once, on an entity and as looped music, and sets a bus's
//! volume; the stage cues them, follows the entity as it moves and goes,
//! keeps the volume where the game persists, and a synthesizer playing
//! the decoded clips sounds them.

use std::rc::Rc;
use std::sync::Arc;

use viso_behavior::persist::{MemoryStore, Persist};
use viso_behavior::{Budget, Module, Vm};
use viso_dsl::frontend::{Origin, compile_file_for};
use viso_dsl::hir::TargetProfile;
use viso_game::Scheduler;
use viso_game::kit::{
    AudioCue, Bus, ClipBank, Cue, MixCue, Sound, Synth, clip::encode_wav16, decode_wav,
};

const GAME: &str = r#"
import viso::game::{Startup, GameStart, FixedUpdate, FrameUpdate, FixedFrame, RenderFrame};
import viso::game::{Bundle, EntityId};
import viso::math::Vec3F32;

export system Sounds implements Startup + FixedUpdate + FrameUpdate {
    state car: List<EntityId> = [];
    state ticks = 0;
    @local state started = false;

    action startup(cx: GameStart) {
        cx.spawn(Bundle::block(Vec3F32::new(80.0f32, 1.0f32, 80.0f32)).at(Vec3F32::new(0.0f32, -0.5f32, 0.0f32)));
        let size = Vec3F32::new(0.8f32, 1.8f32, 0.8f32);
        car = [cx.spawn(Bundle::character(size).at(Vec3F32::new(0.0f32, 0.9f32, 6.0f32)))];
    }

    action fixed_update(frame: FixedFrame) {
        ticks += 1;
        if ticks < 120 {
            frame.physics.walk(car[0], 6.0f32, 0.0f32);
        }
        if ticks == 150 {
            frame.world.despawn(car[0]);
        }
    }

    action frame_update(frame: RenderFrame) {
        if !started {
            started = true;
            frame.kit.music(asset("sounds/hum.wav"));
            frame.kit.route(asset("sounds/hit.wav"), "voice");
            frame.kit.volume("voice", 0.25);
            frame.kit.play(asset("sounds/hit.wav"));
            frame.kit.loop_on(car[0], asset("sounds/hum.wav"));
            frame.kit.volume("music", 0.5);
        }
    }
}
"#;

fn module() -> Rc<Module> {
    use viso_dsl::assets::{AssetCatalog, AssetFormat};
    let origin = Origin {
        package: "app".to_owned(),
        module: vec!["main".to_owned()],
        language: None,
        ..Default::default()
    };
    let catalog = AssetCatalog::of(
        "/nonexistent/assets".into(),
        [
            ("sounds/hum.wav".to_owned(), AssetFormat::Wav),
            ("sounds/hit.wav".to_owned(), AssetFormat::Wav),
        ],
    );
    let profile = TargetProfile {
        assets: Some(Rc::new(catalog)),
        ..TargetProfile::default()
    };
    let compiled = compile_file_for(GAME, &origin, viso_game::natives(), profile);
    let errors: Vec<_> = compiled.errors().collect();
    assert!(errors.is_empty(), "{errors:#?}");
    let module = compiled.behavior.bytecode().expect("bytecode");
    Rc::new(module.with_tick_rate(60).expect("a tick rate"))
}

fn game(module: &Rc<Module>, store: &MemoryStore) -> Scheduler {
    let mut vm = Vm::new(module.clone(), Budget::default());
    vm.link(&viso_game::natives(), &[]).expect("link");
    vm.services_mut().insert(Persist::new(store.clone()));
    Scheduler::new(vm).expect("a game")
}

fn id(path: &str) -> u64 {
    viso_dsl::assets::ResourceId::of(path).0
}

/// The clips the view would decode from its assets: a 220 Hz hum of a
/// second and a tenth of a second of noise.
fn bank() -> Arc<ClipBank> {
    let hum: Vec<f32> = (0..22050)
        .map(|i| (i as f32 * 220.0 / 22050.0 * std::f32::consts::TAU).sin() * 0.5)
        .collect();
    let hit: Vec<f32> = (0..2205)
        .map(|i| if i % 7 < 3 { 0.4 } else { -0.4 })
        .collect();
    let clip = |samples: &[f32]| decode_wav(&encode_wav16(22050, 1, samples)).expect("a clip");
    Arc::new(ClipBank::new([
        (id("sounds/hum.wav"), clip(&hum)),
        (id("sounds/hit.wav"), clip(&hit)),
    ]))
}

/// Drains the stage into `synth`, as the device does a frame, and renders
/// the frame's sixtieth of a second.
fn drain(game: &mut Scheduler, synth: &mut Synth) -> (Vec<Sound>, Vec<MixCue>) {
    let mut stage = game.stage_mut();
    let cues: Vec<_> = stage.drain_cues().collect();
    let mixes: Vec<_> = stage.drain_mixes().collect();
    for cue in &cues {
        synth.apply(&AudioCue::Play(*cue));
    }
    for mix in &mixes {
        synth.apply(&AudioCue::Mix(*mix));
    }
    let mut block = vec![0.0; 800 * 2];
    synth.render(&mut block, 2);
    (cues.iter().map(|c| c.sound).collect(), mixes)
}

fn energy(synth: &mut Synth) -> f32 {
    let mut out = vec![0.0; 800 * 2];
    synth.render(&mut out, 2);
    out.iter().map(|s| s * s).sum()
}

#[test]
fn clips_play_follow_their_entity_and_keep_the_volume() {
    let module = module();
    let store = MemoryStore::default();
    let mut game = game(&module, &store);
    let lengths = bank()
        .get(id("sounds/hit.wav"))
        .map(|c| vec![(id("sounds/hit.wav"), c.seconds())])
        .unwrap();
    game.stage_mut().set_clip_seconds(lengths);
    let mut synth = Synth::new(48000.0);
    synth.set_bank(bank());

    // The first frame cues the music, the hit and the loop on the car, and
    // sets the music bus.
    game.frame(1.0 / 60.0);
    // The hit plays on the bus the game named and routed it to.
    let voice = game.stage_mut().bus("voice").expect("a bus");
    assert_eq!(voice, Bus(3));
    let hit = game
        .stage()
        .cues()
        .iter()
        .find(|c| matches!(c.sound, Sound::Clip { id: h, .. } if h == id("sounds/hit.wav")))
        .map(|c| c.bus);
    assert_eq!(hit, Some(voice));
    let (sounds, mixes) = drain(&mut game, &mut synth);
    let hum = id("sounds/hum.wav");
    assert!(sounds.contains(&Sound::Clip {
        id: hum,
        looped: true,
        fade: 1.0
    }));
    assert!(sounds.contains(&Sound::Clip {
        id: id("sounds/hit.wav"),
        looped: false,
        fade: 0.0
    }));
    assert_eq!(
        sounds
            .iter()
            .filter(|s| matches!(s, Sound::Clip { id, looped: true, .. } if *id == hum))
            .count(),
        2,
        "the music and the loop on the car"
    );
    assert!(mixes.contains(&MixCue::Volume {
        bus: Bus::MUSIC,
        gain: 0.5
    }));
    assert_eq!(game.stage().following(), 1);
    assert_eq!(synth.voices(), 3);
    assert!(energy(&mut synth) > 1.0, "the clips sound");
    assert_eq!(
        store.get("viso::audio::volume").map(String::from_utf8),
        Some(Ok("music 0.5\nvoice 0.25\n".to_owned()))
    );

    // As the car drives off the loop on it is moved: quieter and darker
    // (the air's low-pass lower) the farther it gets.
    let mut placed = Vec::new();
    for _ in 0..110 {
        game.frame(1.0 / 60.0);
        let (_, mixes) = drain(&mut game, &mut synth);
        placed.extend(mixes.into_iter().filter_map(|m| match m {
            MixCue::Move { place, .. } => {
                Some((place.gain(), -place.falloff.air_corner(place.distance)))
            }
            _ => None,
        }));
    }
    assert!(placed.len() > 100, "{} moves", placed.len());
    let (first, last) = (placed[0], placed[placed.len() - 1]);
    assert!(
        last.0 < first.0,
        "it fades with distance: {first:?} {last:?}"
    );
    assert!(last.1 >= first.1);

    // The car goes; the loop on it stops, the music plays on.
    for _ in 0..60 {
        game.frame(1.0 / 60.0);
        let (_, mixes) = drain(&mut game, &mut synth);
        if mixes.iter().any(|m| matches!(m, MixCue::Stop { .. })) {
            break;
        }
    }
    assert_eq!(game.stage().following(), 0);
    for _ in 0..4 {
        energy(&mut synth);
    }
    assert_eq!(synth.voices(), 1, "only the music");

    // The next run starts at the volume kept, and tells the audio thread.
    let mut next = game_again(&module, &store);
    assert_eq!(next.stage().volume("music"), 0.5);
    assert_eq!(next.stage().volume("voice"), 0.25);
    let mut fresh = Synth::new(48000.0);
    let (_, mixes) = drain(&mut next, &mut fresh);
    assert!(mixes.contains(&MixCue::Volume {
        bus: Bus::MUSIC,
        gain: 0.5
    }));
}

fn game_again(module: &Rc<Module>, store: &MemoryStore) -> Scheduler {
    game(module, store)
}

#[test]
fn a_wav_asset_is_a_sound_asset_and_plays_only_as_one() {
    // A WAV is typed `SoundAsset`; a model's place does not take it.
    use viso_dsl::assets::{AssetCatalog, AssetFormat};
    let origin = Origin {
        package: "app".to_owned(),
        module: vec!["main".to_owned()],
        language: None,
        ..Default::default()
    };
    let catalog = Rc::new(AssetCatalog::of(
        "/nonexistent/assets".into(),
        [("sounds/hum.wav".to_owned(), AssetFormat::Wav)],
    ));
    let compile = |body: &str| {
        let source = format!(
            "import viso::game::{{FrameUpdate, RenderFrame}};\n\
             export system S implements FrameUpdate {{\n\
                 action frame_update(frame: RenderFrame) {{ {body} }}\n\
             }}\n"
        );
        let profile = TargetProfile {
            assets: Some(catalog.clone()),
            ..TargetProfile::default()
        };
        compile_file_for(&source, &origin, viso_game::natives(), profile)
            .errors()
            .count()
    };
    assert_eq!(
        compile("let s: SoundAsset = asset(\"sounds/hum.wav\"); frame.kit.play(s);"),
        0
    );
    assert!(compile("let m: ModelAsset = asset(\"sounds/hum.wav\");") > 0);
    assert!(
        compile("let s = SoundAsset { resource: 1 };") > 0,
        "only `asset` makes one"
    );
}

const HEARD: &str = r#"
import viso::game::{Startup, GameStart, FixedUpdate, FrameUpdate, FixedFrame, RenderFrame};
import viso::game::{Bundle, EntityId};
import viso::game::kit::{CameraRig, Sfx};
import viso::math::Vec3F32;

export system Heard implements Startup + FixedUpdate + FrameUpdate {
    state cars: List<EntityId> = [];
    @local state started = false;

    action startup(cx: GameStart) {
        cx.spawn(Bundle::block(Vec3F32::new(120.0f32, 1.0f32, 120.0f32)).at(Vec3F32::new(0.0f32, -0.5f32, 0.0f32)));
        // A wall between the camera and the second car.
        cx.spawn(Bundle::block(Vec3F32::new(4.0f32, 4.0f32, 0.5f32)).at(Vec3F32::new(-3.0f32, 2.0f32, -6.0f32)));
        let size = Vec3F32::new(0.8f32, 1.8f32, 0.8f32);
        cars = [
            cx.spawn(Bundle::character(size).at(Vec3F32::new(4.0f32, 0.9f32, -40.0f32))),
            cx.spawn(Bundle::character(size).at(Vec3F32::new(-6.0f32, 0.9f32, -12.0f32))),
        ];
    }

    action fixed_update(frame: FixedFrame) {
        frame.physics.walk(cars[0], 0.0f32, 12.0f32);
    }

    action frame_update(frame: RenderFrame) {
        if !started {
            started = true;
            frame.kit.camera(CameraRig::fixed(Vec3F32::new(0.0f32, 1.5f32, 0.0f32), Vec3F32::new(0.0f32, 1.5f32, -10.0f32)));
            frame.kit.reverb(0.4, 2.0);
            frame.kit.loop_on(cars[0], asset("sounds/hum.wav"));
            frame.kit.loop_on(cars[1], asset("sounds/hum.wav"));
            frame.kit.sound_at(Sfx::coin, Vec3F32::new(-6.0f32, 0.9f32, -12.0f32));
        }
    }
}
"#;

#[test]
fn a_sound_behind_a_wall_is_occluded_and_one_coming_nearer_rises() {
    use viso_dsl::assets::{AssetCatalog, AssetFormat};
    let origin = Origin {
        package: "app".to_owned(),
        module: vec!["main".to_owned()],
        language: None,
        ..Default::default()
    };
    let catalog = AssetCatalog::of(
        "/nonexistent/assets".into(),
        [("sounds/hum.wav".to_owned(), AssetFormat::Wav)],
    );
    let profile = TargetProfile {
        assets: Some(Rc::new(catalog)),
        ..TargetProfile::default()
    };
    let compiled = compile_file_for(HEARD, &origin, viso_game::natives(), profile);
    let errors: Vec<_> = compiled.errors().collect();
    assert!(errors.is_empty(), "{errors:#?}");
    let module = Rc::new(
        compiled
            .behavior
            .bytecode()
            .expect("bytecode")
            .with_tick_rate(60)
            .expect("a tick rate"),
    );
    let mut game = game(&module, &MemoryStore::default());
    game.frame(1.0 / 60.0);
    let (cues, mixes) = {
        let mut stage = game.stage_mut();
        let cues: Vec<_> = stage.drain_cues().collect();
        (cues, stage.drain_mixes().collect::<Vec<_>>())
    };
    assert!(mixes.contains(&MixCue::Reverb {
        wet: 0.4,
        seconds: 2.0
    }));
    // The coin is heard behind the wall as the car there is.
    let coin = cues
        .iter()
        .find(|c| c.sound == Sound::Sfx(viso_game::kit::Sfx::Coin))
        .expect("the coin");
    let heard = |c: &viso_game::kit::Cue| {
        let place = c.place.expect("a placed sound");
        (place.gain(), place.occlusion, c.send)
    };
    let (gain, occlusion, _) = heard(coin);
    assert!(occlusion == 1.0 && gain < 0.3, "{coin:?}");
    let keys: Vec<u32> = cues.iter().filter(|c| c.key != 0).map(|c| c.key).collect();
    assert_eq!(keys.len(), 2);
    let behind = cues.iter().find(|c| c.key == keys[1]).unwrap();
    assert_eq!(heard(behind), heard(coin));
    let open = cues.iter().find(|c| c.key == keys[0]).unwrap();
    assert!(heard(open).1 == 0.0 && open.send < behind.send, "{open:?}");
    // The first car comes on at 12 m/s: higher by 343 / (343 - 12), less
    // as it passes the camera's side; the one behind the wall stands.
    let mut pitches = Vec::new();
    for _ in 0..90 {
        game.frame(1.0 / 60.0);
        let mixes: Vec<_> = game.stage_mut().drain_mixes().collect();
        for m in mixes {
            if let MixCue::Move { key, pitch, .. } = m {
                pitches.push((key, pitch));
            }
        }
    }
    let near: Vec<f32> = pitches
        .iter()
        .filter(|p| p.0 == keys[0])
        .map(|p| p.1)
        .collect();
    let still: Vec<f32> = pitches
        .iter()
        .filter(|p| p.0 == keys[1])
        .map(|p| p.1)
        .collect();
    assert!(near[10] > 1.02 && near[10] < 1.05, "{near:?}");
    assert!(still.iter().all(|&p| (p - 1.0).abs() < 1e-4), "{still:?}");
    // Past the camera it goes away, and falls below its own pitch.
    let mut away = Vec::new();
    for _ in 0..200 {
        game.frame(1.0 / 60.0);
        away.extend(game.stage_mut().drain_mixes().filter_map(|m| match m {
            MixCue::Move { key, pitch, .. } if key == keys[0] => Some(pitch),
            _ => None,
        }));
    }
    assert!(away.last().is_some_and(|&p| p < 0.98), "{away:?}");
    // The wall a body: only statics occluding, the one behind it is heard
    // clear; everything occluding, it is occluded again.
    let occluded = |game: &mut Scheduler, occlusion| {
        game.stage_mut().set_occlusion(occlusion);
        game.frame(1.0 / 60.0);
        let mixes: Vec<_> = game.stage_mut().drain_mixes().collect();
        mixes
            .into_iter()
            .find_map(|m| match m {
                MixCue::Move { key, place, .. } if key == keys[1] => Some(place.occlusion),
                _ => None,
            })
            .expect("placed")
    };
    let clear = occluded(&mut game, viso_game::kit::SoundOcclusion::Statics);
    assert_eq!(clear, 0.0);
    let walled = occluded(&mut game, viso_game::kit::SoundOcclusion::All);
    assert_eq!(walled, 1.0);
}

const CROWD: &str = r#"
import viso::game::{Startup, GameStart, FrameUpdate, RenderFrame};
import viso::game::{Bundle, EntityId};
import viso::math::Vec3F32;

export system Crowd implements Startup + FrameUpdate {
    state ids: List<EntityId> = [];
    @local state frames = 0;

    action startup(cx: GameStart) {
        let size = Vec3F32::new(0.8f32, 1.8f32, 0.8f32);
        for i in 0..64 {
            ids.push(cx.spawn(Bundle::character(size).at(Vec3F32::new(i as F32, 0.9f32, 6.0f32))));
        }
    }

    action frame_update(frame: RenderFrame) {
        frames += 1;
        if frames == 1 {
            for id in ids {
                frame.kit.loop_on(id, asset("sounds/hum.wav"));
            }
        }
        if frames == 4 {
            frame.kit.silence(ids[0]);
        }
    }
}
"#;

#[test]
fn a_stop_is_never_dropped_however_many_sounds_follow() {
    let module = {
        let source = CROWD;
        use viso_dsl::assets::{AssetCatalog, AssetFormat};
        let origin = Origin {
            package: "app".to_owned(),
            module: vec!["main".to_owned()],
            language: None,
            ..Default::default()
        };
        let catalog = AssetCatalog::of(
            "/nonexistent/assets".into(),
            [("sounds/hum.wav".to_owned(), AssetFormat::Wav)],
        );
        let profile = TargetProfile {
            assets: Some(Rc::new(catalog)),
            ..TargetProfile::default()
        };
        let compiled = compile_file_for(source, &origin, viso_game::natives(), profile);
        let errors: Vec<_> = compiled.errors().collect();
        assert!(errors.is_empty(), "{errors:#?}");
        let module = compiled.behavior.bytecode().expect("bytecode");
        Rc::new(module.with_tick_rate(60).expect("a tick rate"))
    };
    let store = MemoryStore::default();
    let mut game = game(&module, &store);
    // Sixty-four loops started and glided for frames the host has not
    // drained, then one silenced.
    for _ in 0..6 {
        game.frame(1.0 / 60.0);
    }
    assert_eq!(game.stage().following(), 63);
    let mut stage = game.stage_mut();
    let cues = stage.drain_cues().count();
    let mixes: Vec<_> = stage.drain_mixes().collect();
    assert_eq!(cues, 64, "every loop starts");
    let stops = mixes
        .iter()
        .filter(|m| matches!(m, MixCue::Stop { .. }))
        .count();
    assert_eq!(stops, 1, "{mixes:?}");
    // One glide a voice, however many frames waited.
    assert!(mixes.len() <= 65, "{}", mixes.len());
}

#[test]
fn ogg_vorbis_and_ogg_opus_sounds_play() {
    use viso_dsl::assets::AssetFormat;
    use viso_game::kit::decode_sound;
    // Each sounds its 440 Hz: some 176 sign changes in a fifth of a second.
    let crossings = |clip| {
        let mut synth = Synth::new(48000.0);
        synth.set_bank(Arc::new(ClipBank::new([(7, clip)])));
        synth.play(&Cue::new(
            Sound::Clip {
                id: 7,
                looped: false,
                fade: 0.0,
            },
            Bus::SFX,
        ));
        let mut out = vec![0.0; 9600 * 2];
        synth.render(&mut out, 2);
        let left: Vec<f32> = out.iter().step_by(2).copied().skip(480).collect();
        left.windows(2)
            .filter(|w| (w[0] < 0.0) != (w[1] < 0.0))
            .count()
    };

    let vorbis = include_bytes!("sounds/tone.ogg");
    assert_eq!(AssetFormat::sniff(vorbis), Some(AssetFormat::Ogg));
    let clip = decode_sound(vorbis).expect("a Vorbis clip");
    assert_eq!((clip.rate(), clip.channels()), (22050.0, 2));
    // A quarter of a second, give or take the encoder's padding.
    assert!((clip.seconds() - 0.25).abs() < 0.03, "{}", clip.seconds());
    let n = crossings(clip);
    assert!((150..200).contains(&n), "Vorbis: {n} crossings");

    let opus = include_bytes!("sounds/tone.opus");
    assert_eq!(AssetFormat::sniff(opus), Some(AssetFormat::Ogg));
    let clip = decode_sound(opus).expect("an Opus clip");
    // Opus always decodes at 48 kHz; the pre-skip and the end padding are
    // trimmed to the quarter second encoded.
    assert_eq!((clip.rate(), clip.channels()), (48000.0, 1));
    assert!((clip.seconds() - 0.25).abs() < 1e-6, "{}", clip.seconds());
    let n = crossings(clip);
    assert!((150..200).contains(&n), "Opus: {n} crossings");
}
