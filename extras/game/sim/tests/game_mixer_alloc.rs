//! The mixer's render path allocates nothing once warm: compressed clips
//! streamed from MP3, FLAC and Vorbis, voices placed around the head and
//! moved, voices yielding to a full pool, vehicles driven each tick, the
//! music changing section and intensity, and the master bus, all counted
//! by a global allocator on the rendering thread. An ignored test prints
//! what such a mix costs of a core.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::Arc;

use viso_game::kit::music::{Next, Timed};
use viso_game::kit::spatial::Placement;
use viso_game::kit::{
    AudioCue, Bus, Clip, ClipBank, Cue, EnginePreset, MixCue, MusicCue, Quantize, Score, Section,
    Sfx, Sound, Stem, Synth, VehicleInput, stream_sound,
};
use viso_game::realtime_queue;

/// Counts the allocations of a thread while it measures.
struct Counting;

thread_local! {
    static MEASURING: Cell<bool> = const { Cell::new(false) };
    static ALLOCATIONS: Cell<u64> = const { Cell::new(0) };
}

fn count() {
    // `try_with`: the allocator also runs while thread locals are torn down.
    let _ = MEASURING.try_with(|measuring| {
        if measuring.get() {
            let _ = ALLOCATIONS.try_with(|n| n.set(n.get() + 1));
        }
    });
}

// SAFETY: every call is forwarded to the system allocator unchanged; the
// counting touches only `const`-initialized thread locals, which allocate
// nothing.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count();
        // SAFETY: the caller's contract, forwarded.
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        count();
        // SAFETY: the caller's contract, forwarded.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        count();
        // SAFETY: the caller's contract, forwarded.
        unsafe { System.realloc(ptr, layout, new_size) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        count();
        // SAFETY: the caller's contract, forwarded.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// The allocations and frees `f` makes on this thread.
fn allocations(f: impl FnOnce()) -> u64 {
    ALLOCATIONS.with(|n| n.set(0));
    MEASURING.with(|m| m.set(true));
    f();
    MEASURING.with(|m| m.set(false));
    ALLOCATIONS.with(Cell::get)
}

const RATE: f32 = 48_000.0;
const BLOCK: usize = 512;
const MP3: u64 = 1;
const FLAC: u64 = 2;
const VORBIS: u64 = 3;
const TONE: u64 = 4;
const SCORE: u64 = 10;
const CAR: u32 = 100;
const TRUCK: u32 = 101;

/// The fixtures, kept compressed and decoded as they play, a decoded clip,
/// and a score of two sections layering them.
fn bank() -> Arc<ClipBank> {
    let streamed = |bytes: &[u8]| {
        let clip = stream_sound(bytes).expect("decodes");
        assert!(clip.is_streamed());
        clip
    };
    let tone: Vec<f32> = (0..48_000).map(|i| (i as f32 * 0.03).sin() * 0.3).collect();
    let mut bank = ClipBank::new([
        (
            MP3,
            streamed(include_bytes!("sounds/codec/mp3_cbr_stereo.mp3")),
        ),
        (
            FLAC,
            streamed(include_bytes!("sounds/codec/flac16_stereo.flac")),
        ),
        (
            VORBIS,
            streamed(include_bytes!("sounds/codec/vorbis_stereo.ogg")),
        ),
        (TONE, Clip::new(RATE, 1, tone).expect("a clip")),
    ]);
    let mut verse = Section::new(
        1,
        vec![
            Stem::new(MP3),
            Stem {
                enter: 0.3,
                full: 0.8,
                ..Stem::new(FLAC)
            },
        ],
    );
    verse.next = Next::Loop;
    let mut chorus = Section::new(
        1,
        vec![
            Stem::new(VORBIS),
            Stem {
                enter: 0.5,
                ..Stem::new(TONE)
            },
        ],
    );
    chorus.next = Next::Goto(0);
    bank.insert_score(SCORE, Score::new(180.0, vec![verse, chorus]));
    Arc::new(bank)
}

fn looped(id: u64, key: u32, place: Option<Placement>) -> AudioCue {
    AudioCue::Play(Cue {
        key,
        gain: 0.4,
        place,
        ..Cue::new(
            Sound::Clip {
                id,
                looped: true,
                fade: 0.01,
            },
            Bus::SFX,
        )
    })
}

fn around(i: usize, t: f32) -> Placement {
    let a = i as f32 * 0.7 + t;
    Placement {
        dir: [a.sin(), 0.1, a.cos()],
        occlusion: if i.is_multiple_of(3) { 0.6 } else { 0.0 },
        ..Placement::ahead(2.0 + i as f32 * 1.5)
    }
}

/// A mixer playing the whole bank: streamed loops placed around the
/// listener in a pool of `voices`, two vehicles, the music, the master bus.
fn busy(voices: u16) -> Synth {
    let mut synth = Synth::new(RATE);
    synth.set_bank(bank());
    let (events, _) = realtime_queue::<Timed>(64);
    synth.set_music_events(events);
    synth.apply(&AudioCue::Mix(MixCue::Voices { count: voices }));
    synth.apply(&AudioCue::Mix(MixCue::Reverb {
        wet: 0.2,
        seconds: 1.5,
    }));
    for i in 0..usize::from(voices) {
        let id = [MP3, FLAC, VORBIS, TONE][i % 4];
        synth.apply(&looped(id, i as u32 + 1, Some(around(i, 0.0))));
    }
    for (key, engine) in [(CAR, EnginePreset::Inline4), (TRUCK, EnginePreset::Diesel6)] {
        synth.apply(&AudioCue::Play(Cue {
            key,
            gain: 0.6,
            place: Some(Placement::ahead(8.0)),
            ..Cue::new(Sound::Vehicle { engine, seed: key }, Bus::SFX)
        }));
    }
    synth.apply(&AudioCue::Mix(MixCue::Music(MusicCue::Play {
        score: SCORE,
        section: 0,
        fade: 0.2,
    })));
    synth
}

/// What a game tells the mixer in tick `tick`: everything moved, the
/// vehicles driven, now and then a new sound in the full pool, a section
/// change, an intensity, a loop stopped and started again.
fn tick(synth: &mut Synth, tick: usize, voices: u16) {
    let t = tick as f32 * 0.016;
    for i in 0..usize::from(voices) {
        synth.apply(&AudioCue::Mix(MixCue::Move {
            key: i as u32 + 1,
            place: around(i, t),
            gain: 0.4,
            pitch: 1.0 + 0.02 * (t + i as f32).sin(),
            send: 0.1,
        }));
    }
    for (n, key) in [CAR, TRUCK].into_iter().enumerate() {
        let rpm = 900.0 + 3000.0 * (0.5 + 0.5 * (t * (1.0 + n as f32)).sin());
        synth.apply(&AudioCue::Mix(MixCue::Vehicle {
            key,
            input: VehicleInput {
                rpm,
                throttle: 0.5 + 0.5 * t.sin(),
                load: 0.6,
                gear: 1 + (tick / 60 % 4) as i8,
                speed: rpm / 100.0,
                slip: if tick % 90 < 10 { 0.4 } else { 0.0 },
                ..VehicleInput::default()
            },
        }));
    }
    if tick.is_multiple_of(7) {
        synth.apply(&AudioCue::Play(Cue::new(Sound::Sfx(Sfx::Coin), Bus::SFX)));
    }
    if tick.is_multiple_of(40) {
        synth.apply(&AudioCue::Mix(MixCue::Thump {
            key: CAR,
            strength: 0.8,
        }));
    }
    if tick.is_multiple_of(50) {
        let section = (tick / 50 % 2) as u16;
        synth.apply(&AudioCue::Mix(MixCue::Music(MusicCue::Goto {
            section,
            at: Quantize::Bar,
        })));
        synth.apply(&AudioCue::Mix(MixCue::Music(MusicCue::Intensity {
            level: (tick % 150) as f32 / 150.0,
            seconds: 0.5,
        })));
    }
    if tick % 30 == 15 {
        let key = (tick / 30) as u32 % u32::from(voices) + 1;
        synth.apply(&AudioCue::Mix(MixCue::Stop { key, seconds: 0.01 }));
        let id = [MP3, FLAC, VORBIS, TONE][key as usize % 4];
        synth.apply(&looped(id, key, Some(around(key as usize, t))));
    }
}

#[test]
fn a_busy_mix_renders_without_allocating() {
    let voices = 12;
    let mut synth = busy(voices);
    let mut out = vec![0.0f32; BLOCK * 2];
    // Warm: every clip has claimed its decoder and every path has run.
    for n in 0..200 {
        tick(&mut synth, n, voices);
        synth.render(&mut out, 2);
    }
    assert_eq!(synth.vehicles(), 2);
    assert!(synth.music().playing());
    let made = allocations(|| {
        for n in 200..1200 {
            tick(&mut synth, n, voices);
            synth.render(&mut out, 2);
            synth.render_planar(&mut out, 2);
        }
    });
    assert_eq!(made, 0, "the warm mixer allocated {made} times");
    assert!(out.iter().any(|&s| s != 0.0), "it sounds");
    let load = synth.load();
    assert!(load.renders >= 2200 && load.voices > 0, "{load:?}");
}

#[test]
#[ignore = "timing: run in release with --ignored --nocapture"]
fn mixer_cost() {
    for voices in [8u16, 32, 64] {
        let mut synth = busy(voices);
        let mut out = vec![0.0f32; BLOCK * 2];
        for n in 0..100 {
            tick(&mut synth, n, voices);
            synth.render(&mut out, 2);
        }
        let blocks = 2000;
        let start = std::time::Instant::now();
        for n in 100..100 + blocks {
            tick(&mut synth, n, voices);
            synth.render(&mut out, 2);
        }
        let spent = start.elapsed().as_secs_f64();
        let played = (blocks * BLOCK) as f64 / f64::from(RATE);
        let load = synth.load();
        println!(
            "{voices:>3} placed streamed voices + 2 vehicles + music + master: \
             {:.2}% of a core ({:.0}x real time), peak render {:.1} us of {:.1} us",
            spent / played * 100.0,
            played / spent,
            load.peak_nanos as f64 / 1000.0,
            BLOCK as f64 / f64::from(RATE) * 1.0e6,
        );
    }
}
