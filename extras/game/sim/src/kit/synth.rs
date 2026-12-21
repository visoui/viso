//! Synthesized and sampled sound: the [`Sfx`] bank, plain tones, the
//! package's clips, vehicles and music, rendered by a realtime mixer.
//!
//! A game's sound commands land on the [`Stage`] as [`Cue`]s and
//! [`MixCue`]s; the host drains them to a [`Synth`] on its audio thread,
//! which renders them into the output buffer. The synthesizer is
//! realtime-safe: a fixed set of voices, no allocation, no lock, no host
//! call. Square and saw waves are band-limited (PolyBLEP), so a high note does
//! not alias into a buzz; every synthesized voice has a short attack and a
//! squared decay. Clips play from a [`ClipBank`] at their own rate, read
//! between their samples on a cubic, once or looped. Each voice is on a
//! [`Bus`] whose volume, and the master's, scale it; a voice started with a
//! key can be moved — its gain, pan and muffling glide to the new ones over
//! a few milliseconds — and stopped with a fade. A muffled voice passes a
//! one-pole low-pass, as a far sound loses its highs; a voice's pitch scales
//! its rate (Doppler). A voice given a [`Placement`] is heard through the
//! [`Spatializer`] instead of panned: distance, air, occlusion, the pinna
//! and the head.
//!
//! Voices are pooled: at most [`DEFAULT_VOICES`] sound at once until set
//! otherwise, and a bus may be held to fewer ([`MixCue::Pool`]). A sound
//! starting in a full pool takes the place of the quietest voice there,
//! which yields over 3 ms instead of being cut; a looped clip that yields
//! is parked and sounds again, where it would be, once there is room.
//!
//! Vehicles ([`Sound::Vehicle`]) are synthesized engines, tyres and wind,
//! told what the vehicle does each tick ([`MixCue::Vehicle`]); the music
//! bus plays the bank's scores ([`MixCue::Music`]). Each voice sends a share
//! of itself to a room's reverb, combs and all-passes over buffers set aside
//! when the mixer is made, off until a room is set. The sum, with what the
//! output already held, passes the master bus: a compressor, then a
//! look-ahead limiter keeping the true peak under its ceiling
//! ([`Dynamics`]). Each render times itself against a budget, a share of
//! the time its frames last ([`MixerLoad`]); over it, the mixer may shed
//! its quietest voice.
//!
//! [`Stage`]: super::Stage

use alloc::boxed::Box;
use alloc::sync::Arc;
use core::sync::atomic::{AtomicU64, Ordering};

use super::clip::{ClipBank, Cursor};
use super::dynamics::{Dynamics, MasterBus};
use super::instrument::{Ensemble, Instruments, NoteCue};
use super::music::{MusicCue, MusicPlayer, Timed};
use super::spatial::{Placement, Spatializer};
use super::vehicle_sound::{EnginePreset, EngineSpec, VehicleInput, VehicleSound};
use super::{Bus, MAX_BUSES, Sfx, Wave};
use crate::audio::RealtimeSender;

/// The most voices a mixer can be set to sound at once
/// ([`MixCue::Voices`]).
pub const MAX_VOICES: usize = 256;
/// The voices sounding at once until set otherwise; past it the quietest
/// yields.
pub const DEFAULT_VOICES: usize = 32;
/// The vehicles a mixer sounds at once.
pub const MAX_VEHICLES: usize = 8;
/// Seconds a voice takes to yield its place.
pub const YIELD: f32 = 0.003;
/// The looped voices a full mixer keeps aside to resume: a looped sound
/// another took the voice of sounds again once one is free.
const PARKED: usize = 32;
/// Seconds a voice takes to reach full level.
const ATTACK: f32 = 0.004;
/// Seconds a moved voice's gains take to glide most of the way.
const GLIDE: f32 = 0.02;
/// The buses, the master first.
const BUSES: usize = MAX_BUSES;
/// No clip, no vehicle.
const NO_CLIP: u32 = u32::MAX;
const NO_VEHICLE: u8 = u8::MAX;
/// The frames rendered at a time: vehicles and music fill this many ahead.
const CHUNK: usize = 256;

/// A sound to start.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Cue {
    pub sound: Sound,
    /// In `[0, 1]`.
    pub gain: f32,
    /// In `[-1, 1]`, left to right; a placed sound ignores it.
    pub pan: f32,
    /// The bus whose volume it plays at.
    pub bus: Bus,
    /// What a [`MixCue`] names it by later; 0 for none.
    pub key: u32,
    /// How much of its highs it loses besides, in `[0, 1]`.
    pub muffle: f32,
    /// What its rate is scaled by, in `[0.25, 4]`: 1 as it was made.
    pub pitch: f32,
    /// The share of it sent to the reverb, in `[0, 1]`.
    pub send: f32,
    /// Where it is around the listener, heard through the head; `None`
    /// pans it.
    pub place: Option<Placement>,
}

impl Cue {
    /// `sound` at full gain, centred, unmuffled, on `bus`, without a key.
    pub const fn new(sound: Sound, bus: Bus) -> Cue {
        Cue {
            sound,
            gain: 1.0,
            pan: 0.0,
            bus,
            key: 0,
            muffle: 0.0,
            pitch: 1.0,
            send: 0.0,
            place: None,
        }
    }
}

/// What a cue plays.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Sound {
    Sfx(Sfx),
    /// A tone of `wave` gliding from `from` to `to` hertz over `seconds`.
    Tone {
        wave: Wave,
        from: f32,
        to: f32,
        seconds: f32,
    },
    /// The bank's clip of resource `id`, rising from silence over `fade`
    /// seconds, again from its start when it ends if `looped`.
    Clip {
        id: u64,
        looped: bool,
        fade: f32,
    },
    /// A vehicle of `engine`, its variation drawn from `seed`, sounding
    /// until stopped and told what it does by [`MixCue::Vehicle`].
    Vehicle {
        engine: EnginePreset,
        seed: u32,
    },
}

/// A change to what sounds: after the cues of the same drain.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum MixCue {
    /// The voices of `key` glide to these.
    Place {
        key: u32,
        gain: f32,
        pan: f32,
        muffle: f32,
        pitch: f32,
        send: f32,
    },
    /// The placed voices of `key` glide to `place`, and their gain, pitch
    /// and reverb send to these.
    Move {
        key: u32,
        place: Placement,
        gain: f32,
        pitch: f32,
        send: f32,
    },
    /// The voices of `key` fade out over `seconds`.
    Stop { key: u32, seconds: f32 },
    /// `bus` plays at `gain` of its sounds' own, in `[0, 1]`.
    Volume { bus: Bus, gain: f32 },
    /// The room the sends ring in: its return at `wet`, in `[0, 1]` (0 for
    /// none), dying away by 60 dB over `seconds`, in `[0.1, 10]`.
    Reverb { wet: f32, seconds: f32 },
    /// At most `count` voices sound at once, from 1 to [`MAX_VOICES`].
    Voices { count: u16 },
    /// At most `voices` of them on `bus`; 0 lifts the bus's own limit.
    Pool { bus: Bus, voices: u16 },
    /// The master bus's compressor and limiter.
    Dynamics(Dynamics),
    /// The share of the time its frames last a render may take, in
    /// `(0, 1]`, and whether, over it, the quietest voice yields.
    Budget { share: f32, shed: bool },
    /// The vehicle of `key` does this now.
    Vehicle { key: u32, input: VehicleInput },
    /// The vehicle of `key` hits a bump of `strength`, in `[0, 1.5]`.
    Thump { key: u32, strength: f32 },
    /// A change to the music.
    Music(MusicCue),
    /// A note or a change to the instruments, played on the music bus.
    Note(NoteCue),
}

/// What crosses to the audio thread: a sound to start or a change.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum AudioCue {
    Play(Cue),
    Mix(MixCue),
}

/// How long a mixer's renders take against their budget.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct MixerLoad {
    /// Nanoseconds the last render took, and the most any did.
    pub nanos: u64,
    pub peak_nanos: u64,
    /// Nanoseconds the last render could take: its budget share of the time
    /// its frames last.
    pub budget_nanos: u64,
    /// The last render's time over its budget, and its average over the
    /// last second or so.
    pub load: f32,
    pub average: f32,
    /// Renders, and those over budget.
    pub renders: u64,
    pub overruns: u64,
    /// The voices sounding after the last render.
    pub voices: u32,
    /// The decibels the master bus's compressor and limiter take off now.
    pub reduction: f32,
}

/// A mixer's load, published for another thread to read without a lock.
#[derive(Debug, Default)]
pub struct LoadMeter {
    nanos: AtomicU64,
    peak: AtomicU64,
    budget: AtomicU64,
    /// The last load and the average, as `f32` bits each in one word.
    loads: AtomicU64,
    renders: AtomicU64,
    overruns: AtomicU64,
    voices: AtomicU64,
    reduction: AtomicU64,
}

impl LoadMeter {
    /// What the mixer published last.
    pub fn load(&self) -> MixerLoad {
        let loads = self.loads.load(Ordering::Relaxed);
        MixerLoad {
            nanos: self.nanos.load(Ordering::Relaxed),
            peak_nanos: self.peak.load(Ordering::Relaxed),
            budget_nanos: self.budget.load(Ordering::Relaxed),
            load: f32::from_bits(loads as u32),
            average: f32::from_bits((loads >> 32) as u32),
            renders: self.renders.load(Ordering::Relaxed),
            overruns: self.overruns.load(Ordering::Relaxed),
            voices: self.voices.load(Ordering::Relaxed) as u32,
            reduction: f32::from_bits(self.reduction.load(Ordering::Relaxed) as u32),
        }
    }

    fn publish(&self, load: &MixerLoad) {
        self.nanos.store(load.nanos, Ordering::Relaxed);
        self.peak.store(load.peak_nanos, Ordering::Relaxed);
        self.budget.store(load.budget_nanos, Ordering::Relaxed);
        let loads = u64::from(load.load.to_bits()) | u64::from(load.average.to_bits()) << 32;
        self.loads.store(loads, Ordering::Relaxed);
        self.renders.store(load.renders, Ordering::Relaxed);
        self.overruns.store(load.overruns, Ordering::Relaxed);
        self.voices.store(u64::from(load.voices), Ordering::Relaxed);
        self.reduction
            .store(u64::from(load.reduction.to_bits()), Ordering::Relaxed);
    }
}

/// A clock for timing renders: none on the web, whose `Instant` panics.
#[cfg(all(feature = "std", not(target_arch = "wasm32")))]
type Started = std::time::Instant;
#[cfg(not(all(feature = "std", not(target_arch = "wasm32"))))]
#[derive(Clone, Copy)]
struct Started;

#[cfg(all(feature = "std", not(target_arch = "wasm32")))]
fn started() -> Started {
    std::time::Instant::now()
}

#[cfg(all(feature = "std", not(target_arch = "wasm32")))]
fn elapsed(start: Started) -> u64 {
    u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX)
}

#[cfg(not(all(feature = "std", not(target_arch = "wasm32"))))]
fn started() -> Started {
    Started
}

#[cfg(not(all(feature = "std", not(target_arch = "wasm32"))))]
fn elapsed(_: Started) -> u64 {
    0
}

/// One note of a bank sound.
#[derive(Debug, Clone, Copy)]
struct Note {
    wave: Wave,
    from: f32,
    to: f32,
    seconds: f32,
    gain: f32,
    delay: f32,
}

const fn note(wave: Wave, from: f32, to: f32, seconds: f32, gain: f32, delay: f32) -> Note {
    Note {
        wave,
        from,
        to,
        seconds,
        gain,
        delay,
    }
}

/// A sequence of equal notes `step` seconds apart, each sounding 90% of it.
macro_rules! jingle {
    ($wave:expr, $step:expr, $gain:expr; $($hz:expr),*) => {{
        const NOTES: &[f32] = &[$($hz),*];
        const N: usize = NOTES.len();
        const fn build() -> [Note; N] {
            let mut out = [note($wave, 0.0, 0.0, 0.0, 0.0, 0.0); N];
            let mut i = 0;
            while i < N {
                out[i] = note($wave, NOTES[i], NOTES[i], $step * 0.9, $gain, $step * i as f32);
                i += 1;
            }
            out
        }
        const OUT: [Note; N] = build();
        &OUT
    }};
}

/// Notes of a bank sound, as a constant.
macro_rules! notes {
    ($($note:expr),* $(,)?) => {{
        const NOTES: &[Note] = &[$($note),*];
        NOTES
    }};
}

/// The pitch at which noise is white: the top a note plays at. Below it
/// the noise's highs roll off from its pitch.
const WHITE: f32 = 8000.0;

/// The level a beep plays at, as loud as the bank's sounds.
const TONE_GAIN: f32 = 0.25;

// Equal-tempered note frequencies, A4 = 440 Hz.
const A3: f32 = 220.0;
const C4: f32 = 261.626;
const E4: f32 = 329.628;
const C5: f32 = 523.251;
const E5: f32 = 659.255;
const G5: f32 = 783.991;
const B5: f32 = 987.767;
const C6: f32 = 1046.502;
const E6: f32 = 1318.51;

/// The notes of a bank sound.
fn bank(sfx: Sfx) -> &'static [Note] {
    use Wave::{Noise, Saw, Sine, Square, Triangle};
    match sfx {
        Sfx::Jump => notes![note(Square, 260.0, 540.0, 0.12, 0.22, 0.0)],
        Sfx::Shoot => notes![note(Square, 880.0, 180.0, 0.09, 0.20, 0.0)],
        Sfx::Zap => notes![
            note(Saw, 1200.0, 90.0, 0.18, 0.22, 0.0),
            note(Noise, WHITE, WHITE, 0.10, 0.12, 0.0),
        ],
        Sfx::Grab => notes![note(Sine, 320.0, 180.0, 0.12, 0.25, 0.0)],
        Sfx::Angry => notes![note(Square, 150.0, 90.0, 0.25, 0.22, 0.0)],
        Sfx::Calm => notes![note(Sine, 390.0, 520.0, 0.20, 0.20, 0.0)],
        Sfx::Rescue => jingle!(Triangle, 0.09, 0.22; E5, G5),
        Sfx::Shove => notes![note(Noise, WHITE, WHITE, 0.06, 0.30, 0.0)],
        Sfx::Board => notes![note(Sine, 220.0, 330.0, 0.11, 0.22, 0.0)],
        Sfx::Coin => jingle!(Triangle, 0.07, 0.20; B5, E6),
        Sfx::Hurt => notes![note(Saw, 300.0, 120.0, 0.15, 0.22, 0.0)],
        Sfx::Win => jingle!(Triangle, 0.10, 0.22; C5, E5, G5, C6),
        Sfx::Lose => jingle!(Square, 0.14, 0.20; E4, C4, A3),
        Sfx::Powerup => jingle!(Square, 0.06, 0.16; C5, E5, G5, C6, E6),
        Sfx::Explode => notes![
            note(Noise, WHITE, WHITE, 0.50, 0.35, 0.0),
            note(Saw, 120.0, 40.0, 0.40, 0.25, 0.0),
        ],
        Sfx::Click => notes![note(Sine, 1400.0, 1400.0, 0.03, 0.18, 0.0)],
        Sfx::Step => notes![note(Noise, WHITE, WHITE, 0.04, 0.12, 0.0)],
        Sfx::Squeak => notes![note(Sine, 900.0, 1400.0, 0.08, 0.18, 0.0)],
        Sfx::Roar => notes![
            note(Saw, 220.0, 60.0, 0.5, 0.28, 0.0),
            note(Noise, WHITE, WHITE, 0.35, 0.14, 0.0),
        ],
        Sfx::Bark => notes![
            note(Square, 520.0, 520.0, 0.06, 0.30, 0.0),
            note(Square, 340.0, 340.0, 0.06, 0.30, 0.06),
        ],
        Sfx::Moo => notes![note(Square, 200.0, 150.0, 0.35, 0.18, 0.0)],
        Sfx::Clank => notes![
            note(Square, 980.0, 980.0, 0.07, 0.30, 0.0),
            note(Square, 300.0, 300.0, 0.07, 0.30, 0.07),
        ],
        Sfx::Whip => notes![note(Square, 420.0, 1500.0, 0.09, 0.25, 0.0)],
    }
}
#[derive(Debug, Clone, Copy)]
struct Voice {
    wave: Wave,
    from: f32,
    to: f32,
    length: f32,
    /// The gains it plays at, and the ones they glide to.
    left: f32,
    right: f32,
    to_left: f32,
    to_right: f32,
    delay: f32,
    t: f32,
    phase: f32,
    noise: u32,
    /// The low-passed noise of a noise below [`WHITE`].
    hiss: f32,
    /// The bank clip it plays, or [`NO_CLIP`], its place in frames and the
    /// frames it moves a sample.
    clip: u32,
    at: f64,
    step: f64,
    looped: bool,
    /// Seconds of its rise from silence.
    fade_in: f32,
    /// Seconds left of its fade out, and its whole length; 0 for none.
    fade_left: f32,
    fade_len: f32,
    bus: u8,
    key: u32,
    /// Its own level under its cue's gain: a note's in its bank sound.
    level: f32,
    /// The low-pass's coefficient (1 passes all) and its state.
    pass: f32,
    to_pass: f32,
    low: (f32, f32),
    /// What its rate is scaled by, and its reverb send, and what they glide
    /// to.
    pitch: f32,
    to_pitch: f32,
    send: f32,
    to_send: f32,
    /// Where it reads its clip.
    cursor: Cursor,
    /// Where it is around the listener, when it is placed: its slot's
    /// spatializer hears it there.
    place: Option<Placement>,
    /// The vehicle it sounds, or [`NO_VEHICLE`].
    vehicle: u8,
    /// Fading out to give its place to another.
    yielding: bool,
    /// How loud it sounds now, for the quietest to yield.
    loud: f32,
    active: bool,
}

const SILENT: Voice = Voice {
    wave: Wave::Sine,
    from: 0.0,
    to: 0.0,
    length: 0.0,
    left: 0.0,
    right: 0.0,
    to_left: 0.0,
    to_right: 0.0,
    delay: 0.0,
    t: 0.0,
    phase: 0.0,
    noise: 0x02f6_e2b1,
    hiss: 0.0,
    clip: NO_CLIP,
    at: 0.0,
    step: 0.0,
    looped: false,
    fade_in: 0.0,
    fade_left: 0.0,
    fade_len: 0.0,
    bus: 0,
    key: 0,
    level: 1.0,
    pass: 1.0,
    to_pass: 1.0,
    low: (0.0, 0.0),
    pitch: 1.0,
    to_pitch: 1.0,
    send: 0.0,
    to_send: 0.0,
    cursor: Cursor::START,
    place: None,
    vehicle: NO_VEHICLE,
    yielding: false,
    loud: 0.0,
    active: false,
};

impl Voice {
    /// Whether it sounds or waits to, not yielding.
    fn sounding(&self) -> bool {
        self.active && !self.yielding
    }

    /// The order voices yield in: a vehicle, which cannot resume, last;
    /// those through their attack before those still rising, not yet heard
    /// at their level; then the quietest first.
    fn yields_before(&self, other: &Voice) -> core::cmp::Ordering {
        let rank = |v: &Voice| (v.vehicle != NO_VEHICLE, v.t < ATTACK);
        rank(self)
            .cmp(&rank(other))
            .then(self.loud.total_cmp(&other.loud))
    }

    /// Whether, taken, it is kept to resume: a looped clip.
    fn parks(&self) -> bool {
        self.looped && self.clip != NO_CLIP
    }
}

/// A vehicle's sound and the samples it filled ahead.
#[derive(Debug)]
struct VehicleSlot {
    sound: VehicleSound,
    used: bool,
    buf: [f32; CHUNK],
}

/// Ends `v`, letting go of the decoder and the vehicle it holds.
fn retire(v: &mut Voice, bank: &ClipBank, vehicles: &mut [VehicleSlot]) {
    if let Some(clip) = bank.at(v.clip) {
        clip.release(&mut v.cursor);
    }
    if let Some(slot) = vehicles.get_mut(usize::from(v.vehicle)) {
        slot.used = false;
    }
    v.vehicle = NO_VEHICLE;
    v.active = false;
}

/// `v` in `[0, 1]`, 0 when it is no number.
fn unit(v: f32) -> f32 {
    if v.is_finite() {
        v.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// A pitch in `[0.25, 4]`, 1 when it is no number.
fn pitch_of(p: f32) -> f32 {
    if p.is_finite() {
        p.clamp(0.25, 4.0)
    } else {
        1.0
    }
}

/// The comb delays of the reverb at 44.1 kHz, in samples, and how much
/// longer the right channel's are.
const COMBS: [usize; 4] = [1116, 1188, 1277, 1356];
const ALLPASSES: [usize; 2] = [556, 441];
const SPREAD: usize = 23;
/// How much a comb's feedback is low-passed: the room's walls taking highs.
const DAMP: f32 = 0.3;
/// The level the sends go into the combs at.
const REVERB_IN: f32 = 0.06;

/// A delay line: a comb's or an all-pass's.
#[derive(Debug, Clone)]
struct Line {
    buf: alloc::vec::Vec<f32>,
    at: usize,
    low: f32,
}

impl Line {
    fn new(len: usize) -> Line {
        Line {
            buf: alloc::vec![0.0; len.max(1)],
            at: 0,
            low: 0.0,
        }
    }

    /// A feedback comb whose feedback is low-passed.
    fn comb(&mut self, input: f32, feedback: f32) -> f32 {
        let out = self.buf[self.at];
        self.low = out * (1.0 - DAMP) + self.low * DAMP;
        self.buf[self.at] = input + self.low * feedback;
        self.at = (self.at + 1) % self.buf.len();
        out
    }

    /// A Schroeder all-pass.
    fn allpass(&mut self, input: f32) -> f32 {
        let held = self.buf[self.at];
        self.buf[self.at] = input + held * 0.5;
        self.at = (self.at + 1) % self.buf.len();
        held - input
    }
}

/// A room's reverb: parallel combs into all-passes, each channel's lines a
/// little longer on the right, so the tail is wide.
#[derive(Debug, Clone)]
struct Reverb {
    combs: [[Line; 4]; 2],
    allpasses: [[Line; 2]; 2],
    feedback: [f32; 4],
    wet: f32,
    /// Samples of tail left after the last send.
    ringing: u32,
    tail: u32,
}

impl Reverb {
    fn new(rate: f32) -> Reverb {
        let scale =
            |len: usize, side: usize| ((len + side * SPREAD) as f32 * rate / 44_100.0) as usize;
        let combs = |side| COMBS.map(|len| Line::new(scale(len, side)));
        let allpasses = |side| ALLPASSES.map(|len| Line::new(scale(len, side)));
        let mut reverb = Reverb {
            combs: [combs(0), combs(1)],
            allpasses: [allpasses(0), allpasses(1)],
            feedback: [0.0; 4],
            wet: 0.0,
            ringing: 0,
            tail: 0,
        };
        reverb.set(0.0, 1.5, rate);
        reverb
    }

    /// The return at `wet`, dying away by 60 dB over `seconds`.
    fn set(&mut self, wet: f32, seconds: f32, rate: f32) {
        let seconds = if seconds.is_finite() {
            seconds.clamp(0.1, 10.0)
        } else {
            1.5
        };
        for (f, line) in self.feedback.iter_mut().zip(&self.combs[0]) {
            *f = 10.0f32.powf(-3.0 * line.buf.len() as f32 / (seconds * rate));
        }
        self.wet = wet;
        self.tail = (seconds * rate) as u32;
        if wet <= 0.0 {
            self.ringing = 0;
        }
    }

    /// The return of a frame that sends `input`.
    fn next(&mut self, input: f32) -> (f32, f32) {
        if self.wet <= 0.0 {
            return (0.0, 0.0);
        }
        if input != 0.0 {
            self.ringing = self.tail;
        } else if self.ringing == 0 {
            return (0.0, 0.0);
        } else {
            self.ringing -= 1;
        }
        let input = input * REVERB_IN;
        let mut out = [0.0f32; 2];
        for (side, o) in out.iter_mut().enumerate() {
            let mut sum = 0.0;
            for (line, &f) in self.combs[side].iter_mut().zip(&self.feedback) {
                sum += line.comb(input, f);
            }
            for line in &mut self.allpasses[side] {
                sum = line.allpass(sum);
            }
            *o = sum * self.wet;
        }
        (out[0], out[1])
    }
}

/// The low-pass coefficient muffling `muffle` stands for at `rate`: a
/// cutoff from 20 kHz unmuffled down to 1 kHz fully, exponentially between.
fn pass_of(muffle: f32, rate: f32) -> f32 {
    let muffle = if muffle.is_finite() {
        muffle.clamp(0.0, 1.0)
    } else {
        0.0
    };
    if muffle <= 0.0 {
        return 1.0;
    }
    let cutoff = 20_000.0 * (1_000.0f32 / 20_000.0).powf(muffle);
    let x = core::f32::consts::TAU * cutoff / rate;
    (x / (1.0 + x)).clamp(0.0, 1.0)
}

/// The left and right gains of `gain` at `pan`, equal power.
fn gains(gain: f32, pan: f32) -> (f32, f32) {
    let gain = if gain.is_finite() {
        gain.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let pan = if pan.is_finite() {
        pan.clamp(-1.0, 1.0)
    } else {
        0.0
    };
    (
        ((1.0 - pan) * 0.5).sqrt() * gain,
        ((1.0 + pan) * 0.5).sqrt() * gain,
    )
}

/// A realtime mixer of synthesized and sampled voices, vehicles and music.
#[derive(Debug)]
pub struct Synth {
    rate: f32,
    /// Room for the most voices, made once, and each slot's path through
    /// the head; the voices past `high` are silent.
    voices: Box<[Voice]>,
    spaces: Box<[Spatializer]>,
    high: usize,
    /// The voices that sound at once, and each bus's own limit (0 none).
    limit: usize,
    pools: [u16; BUSES],
    /// The looped voices taken for others, oldest first, and the frames
    /// since each was: it resumes where it would be.
    parked: [(Voice, u64); PARKED],
    parked_len: usize,
    /// The frames rendered.
    frames: u64,
    bank: Arc<ClipBank>,
    /// Each bus's volume, the master first, and where it glides from.
    volumes: [f32; BUSES],
    mix: [f32; BUSES],
    /// The per-sample step of a glide.
    glide: f32,
    reverb: Reverb,
    vehicles: Box<[VehicleSlot]>,
    music: MusicPlayer,
    music_buf: Box<[[f32; CHUNK]; 2]>,
    /// The instruments played by note, summed into the music's buffer.
    ensemble: Box<Ensemble>,
    master: MasterBus,
    /// The share of its frames' time a render may take, and whether over it
    /// the quietest voice yields.
    budget: f32,
    shed: bool,
    load: MixerLoad,
    meter: Arc<LoadMeter>,
}

impl Synth {
    /// A silent synthesizer rendering at `sample_rate` hertz, with no clip.
    pub fn new(sample_rate: f32) -> Synth {
        let rate = if sample_rate.is_finite() {
            sample_rate.clamp(8000.0, 192_000.0)
        } else {
            48000.0
        };
        let vehicles = (0..MAX_VEHICLES)
            .map(|i| VehicleSlot {
                sound: VehicleSound::new(rate, EngineSpec::default(), i as u32),
                used: false,
                buf: [0.0; CHUNK],
            })
            .collect();
        Synth {
            rate,
            voices: alloc::vec![SILENT; MAX_VOICES].into_boxed_slice(),
            spaces: alloc::vec![Spatializer::new(rate); MAX_VOICES].into_boxed_slice(),
            high: 0,
            limit: DEFAULT_VOICES,
            pools: [0; BUSES],
            parked: [(SILENT, 0); PARKED],
            parked_len: 0,
            frames: 0,
            bank: Arc::new(ClipBank::default()),
            volumes: [1.0; BUSES],
            mix: [1.0; BUSES],
            glide: 1.0 - (-1.0 / (GLIDE * rate)).exp(),
            reverb: Reverb::new(rate),
            vehicles,
            music: MusicPlayer::new(rate),
            music_buf: Box::new([[0.0; CHUNK]; 2]),
            ensemble: Box::new(Ensemble::new(rate)),
            master: MasterBus::new(&Dynamics::default(), rate),
            budget: 0.25,
            shed: false,
            load: MixerLoad::default(),
            meter: Arc::new(LoadMeter::default()),
        }
    }

    /// Plays notes ([`MixCue::Note`]) on `instruments` from now on: the
    /// patches and sound fonts a channel's [`Program`](super::Program)
    /// names. Set up off the audio thread, or handed over whole.
    pub fn set_instruments(&mut self, instruments: Arc<Instruments>) {
        self.ensemble.set_instruments(instruments);
    }

    /// Plays clips from `bank` from now on; the clips sounding stop and the
    /// music's stems start again where they are in it. The bank it held is
    /// let go of, never freed here while the game keeps it.
    pub fn set_bank(&mut self, bank: Arc<ClipBank>) {
        let old = core::mem::replace(&mut self.bank, bank);
        for v in self.voices[..self.high].iter_mut() {
            if v.active && v.clip != NO_CLIP {
                retire(v, &old, &mut self.vehicles);
            }
        }
        for (v, _) in &mut self.parked[..self.parked_len] {
            retire(v, &old, &mut self.vehicles);
        }
        self.parked_len = 0;
        self.music.rebind(&old);
    }

    /// Sends what the music does through `events` from now on.
    pub fn set_music_events(&mut self, events: RealtimeSender<Timed>) {
        self.music.set_events(events);
    }

    /// The music player.
    pub fn music(&self) -> &MusicPlayer {
        &self.music
    }

    /// How long its renders take against their budget.
    pub fn load(&self) -> MixerLoad {
        self.load
    }

    /// Where its load is published, for another thread to read.
    pub fn meter(&self) -> Arc<LoadMeter> {
        Arc::clone(&self.meter)
    }

    /// The latency of the master bus, in frames.
    pub fn latency(&self) -> usize {
        self.master.limiter.latency()
    }

    /// Takes `cue`: starts a sound or changes what sounds.
    pub fn apply(&mut self, cue: &AudioCue) {
        match cue {
            AudioCue::Play(cue) => self.play(cue),
            AudioCue::Mix(mix) => self.mix(mix),
        }
    }

    /// The voices of `key`, sounding and parked.
    fn keyed(&mut self, key: u32) -> impl Iterator<Item = (Option<usize>, &mut Voice)> {
        let high = self.high;
        let sounding = self.voices[..high]
            .iter_mut()
            .enumerate()
            .map(|(i, v)| (Some(i), v));
        let parked = self.parked[..self.parked_len]
            .iter_mut()
            .map(|p| (None, &mut p.0));
        sounding
            .chain(parked)
            .filter(move |(_, v)| v.active && v.key == key && key != 0)
    }

    /// Changes what sounds.
    pub fn mix(&mut self, mix: &MixCue) {
        match *mix {
            MixCue::Place {
                key,
                gain,
                pan,
                muffle,
                pitch,
                send,
            } => {
                let (l, r) = gains(gain, pan);
                let pass = pass_of(muffle, self.rate);
                let (pitch, send) = (pitch_of(pitch), unit(send));
                let mut doppler = [None; MAX_VEHICLES];
                for (_, v) in self.keyed(key) {
                    (v.to_left, v.to_right) = if v.place.is_some() {
                        let g = unit(gain) * v.level;
                        (g, g)
                    } else {
                        (l * v.level, r * v.level)
                    };
                    v.to_pass = pass;
                    v.to_pitch = pitch;
                    v.to_send = send;
                    if let Some(d) = doppler.get_mut(usize::from(v.vehicle)) {
                        *d = Some(pitch);
                    }
                }
                self.tell_doppler(&doppler);
            }
            MixCue::Move {
                key,
                place,
                gain,
                pitch,
                send,
            } => {
                let (pitch, send, gain) = (pitch_of(pitch), unit(send), unit(gain));
                let mut doppler = [None; MAX_VEHICLES];
                let mut aimed = [false; MAX_VOICES];
                for (slot, v) in self.keyed(key) {
                    v.place = Some(place);
                    v.to_left = gain * v.level;
                    v.to_right = gain * v.level;
                    v.to_pitch = pitch;
                    v.to_send = send;
                    if let Some(slot) = slot {
                        aimed[slot] = true;
                    }
                    if let Some(d) = doppler.get_mut(usize::from(v.vehicle)) {
                        *d = Some(pitch);
                    }
                }
                for (space, _) in self.spaces.iter_mut().zip(aimed).filter(|(_, a)| *a) {
                    space.aim(&place);
                }
                self.tell_doppler(&doppler);
            }
            MixCue::Stop { key, seconds } => {
                let seconds = if seconds.is_finite() {
                    seconds.clamp(0.0, 10.0)
                } else {
                    0.0
                };
                if key == 0 {
                    return;
                }
                self.unpark(|v| v.key == key);
                let bank = &*self.bank;
                for v in self.voices[..self.high]
                    .iter_mut()
                    .filter(|v| v.active && v.key == key)
                {
                    if seconds <= 0.0 {
                        retire(v, bank, &mut self.vehicles);
                    } else if v.fade_left <= 0.0 || v.fade_left > seconds {
                        v.fade_left = seconds;
                        v.fade_len = seconds;
                    }
                }
            }
            MixCue::Volume { bus, gain } => {
                if let Some(volume) = self.volumes.get_mut(usize::from(bus.0)) {
                    *volume = if gain.is_finite() {
                        gain.clamp(0.0, 1.0)
                    } else {
                        1.0
                    };
                }
            }
            MixCue::Reverb { wet, seconds } => self.reverb.set(unit(wet), seconds, self.rate),
            MixCue::Voices { count } => {
                self.limit = usize::from(count).clamp(1, MAX_VOICES);
                while self.sounding(None) > self.limit {
                    let Some(i) = self.quietest(None) else { break };
                    self.give_way(i);
                }
            }
            MixCue::Pool { bus, voices } => {
                let Some(pool) = self.pools.get_mut(usize::from(bus.0)) else {
                    return;
                };
                *pool = voices;
                let bus = Some(bus.0);
                while voices > 0 && self.sounding(bus) > usize::from(voices) {
                    let Some(i) = self.quietest(bus) else { break };
                    self.give_way(i);
                }
            }
            MixCue::Dynamics(d) => self.master.set(&d, self.rate),
            MixCue::Budget { share, shed } => {
                self.budget = if share.is_finite() {
                    share.clamp(0.01, 1.0)
                } else {
                    0.25
                };
                self.shed = shed;
            }
            MixCue::Vehicle { key, input } => {
                let mut told = [false; MAX_VEHICLES];
                for (_, v) in self.keyed(key) {
                    if let Some(t) = told.get_mut(usize::from(v.vehicle)) {
                        *t = true;
                    }
                }
                for (slot, _) in self.vehicles.iter_mut().zip(told).filter(|(_, t)| *t) {
                    slot.sound.set(&input);
                }
            }
            MixCue::Thump { key, strength } => {
                let mut told = [false; MAX_VEHICLES];
                for (_, v) in self.keyed(key) {
                    if let Some(t) = told.get_mut(usize::from(v.vehicle)) {
                        *t = true;
                    }
                }
                for (slot, _) in self.vehicles.iter_mut().zip(told).filter(|(_, t)| *t) {
                    slot.sound.thump(strength);
                }
            }
            MixCue::Music(cue) => self.music.apply(&cue, &self.bank),
            MixCue::Note(cue) => self.ensemble.apply(&cue),
        }
    }

    /// Shifts the vehicles `doppler` names by their factor.
    fn tell_doppler(&mut self, doppler: &[Option<f32>; MAX_VEHICLES]) {
        for (slot, d) in self.vehicles.iter_mut().zip(doppler) {
            if let Some(d) = d {
                slot.sound.set_doppler(*d);
            }
        }
    }

    /// The voices sounding, on `bus` when given.
    fn sounding(&self, bus: Option<u8>) -> usize {
        self.voices[..self.high]
            .iter()
            .filter(|v| v.sounding() && bus.is_none_or(|b| v.bus == b))
            .count()
    }

    /// The quietest voice sounding, on `bus` when given.
    fn quietest(&self, bus: Option<u8>) -> Option<usize> {
        self.voices[..self.high]
            .iter()
            .enumerate()
            .filter(|(_, v)| v.sounding() && bus.is_none_or(|b| v.bus == b))
            .min_by(|a, b| a.1.yields_before(b.1))
            .map(|(i, _)| i)
    }

    /// Has voice `i` yield its place over [`YIELD`] seconds; a looped clip
    /// is parked to resume.
    fn give_way(&mut self, i: usize) {
        let v = self.voices[i];
        if v.parks() {
            // The voice fading out keeps its decoder; the parked one takes
            // one again as it resumes.
            self.park(Voice {
                cursor: Cursor::START,
                ..v
            });
        }
        let v = &mut self.voices[i];
        v.yielding = true;
        if v.fade_left <= 0.0 || v.fade_left > YIELD {
            v.fade_left = YIELD;
            v.fade_len = YIELD;
        }
    }

    /// The slot a sound on `bus` starts in: a free one, the quietest of a
    /// full pool yielding to it; when none is free, the quietest voice's,
    /// cut.
    fn slot_for(&mut self, bus: u8) -> usize {
        let pool = usize::from(self.pools.get(usize::from(bus)).copied().unwrap_or(0));
        let full = if pool > 0 && self.sounding(Some(bus)) >= pool {
            Some(Some(bus))
        } else {
            (self.sounding(None) >= self.limit).then_some(None)
        };
        if let Some(i) = full.and_then(|of| self.quietest(of)) {
            self.give_way(i);
        }
        if let Some(i) = self.voices.iter().position(|v| !v.active) {
            self.high = self.high.max(i + 1);
            return i;
        }
        let i = (0..MAX_VOICES)
            .min_by(|&a, &b| self.voices[a].yields_before(&self.voices[b]))
            .unwrap_or(0);
        let v = self.voices[i];
        if v.parks() {
            self.park(v);
            self.voices[i].active = false;
        } else {
            retire(&mut self.voices[i], &self.bank, &mut self.vehicles);
        }
        i
    }

    /// Keeps the looped `v`, whose voice another takes, to resume once one
    /// is free; the oldest parked goes when there is no room.
    fn park(&mut self, v: Voice) {
        if !v.parks() {
            return;
        }
        if self.parked_len == PARKED {
            retire(&mut self.parked[0].0, &self.bank, &mut self.vehicles);
            self.parked.copy_within(1.., 0);
            self.parked_len -= 1;
        }
        self.parked[self.parked_len] = (
            Voice {
                yielding: false,
                ..v
            },
            self.frames,
        );
        self.parked_len += 1;
    }

    /// Drops the parked voices `drop` picks.
    fn unpark(&mut self, drop: impl Fn(&Voice) -> bool) {
        let mut kept = 0;
        for i in 0..self.parked_len {
            if drop(&self.parked[i].0) {
                retire(&mut self.parked[i].0, &self.bank, &mut self.vehicles);
            } else {
                self.parked[kept] = self.parked[i];
                kept += 1;
            }
        }
        self.parked_len = kept;
    }

    /// Sounds the parked voices again, newest first, while there is room:
    /// each where it would be had it sounded on, rising again from silence.
    fn resume(&mut self) {
        while self.parked_len > 0 {
            let (mut v, since) = self.parked[self.parked_len - 1];
            let pool = usize::from(self.pools.get(usize::from(v.bus)).copied().unwrap_or(0));
            if self.sounding(None) >= self.limit || (pool > 0 && self.sounding(Some(v.bus)) >= pool)
            {
                return;
            }
            let Some(slot) = self.voices.iter().position(|v| !v.active) else {
                return;
            };
            self.parked_len -= 1;
            if let Some(clip) = self.bank.at(v.clip) {
                let frames = clip.frames().max(1) as f64;
                let gone = (self.frames - since) as f64 * v.step * f64::from(v.pitch);
                v.at = (v.at + gone) % frames;
            }
            v.t = 0.0;
            v.fade_in = v.fade_in.max(ATTACK);
            v.cursor.rewind();
            if let Some(place) = &v.place {
                self.spaces[slot] = Spatializer::new(self.rate);
                self.spaces[slot].snap(place);
            }
            self.voices[slot] = v;
            self.high = self.high.max(slot + 1);
        }
    }

    /// Starts `cue`.
    pub fn play(&mut self, cue: &Cue) {
        let (left, right) = match cue.place {
            Some(_) => (unit(cue.gain), unit(cue.gain)),
            None => gains(cue.gain, cue.pan),
        };
        let pass = pass_of(cue.muffle, self.rate);
        let (pitch, send) = (pitch_of(cue.pitch), unit(cue.send));
        let (bus, key, place) = (cue.bus.0, cue.key, cue.place);
        let finite = |v: f32, low: f32, high: f32| {
            if v.is_finite() {
                v.clamp(low, high)
            } else {
                low
            }
        };
        let base = Voice {
            left,
            right,
            to_left: left,
            to_right: right,
            bus,
            key,
            pass,
            to_pass: pass,
            pitch,
            to_pitch: pitch,
            send,
            to_send: send,
            place,
            loud: left.max(right),
            active: true,
            ..SILENT
        };
        match cue.sound {
            Sound::Clip { id, looped, fade } => {
                let Some(index) = self.bank.find(id) else {
                    return;
                };
                let Some(clip) = self.bank.at(index) else {
                    return;
                };
                let step = f64::from(clip.rate()) / f64::from(self.rate);
                let slot = self.slot_for(bus);
                self.start(
                    slot,
                    Voice {
                        clip: index,
                        step,
                        looped,
                        fade_in: finite(fade, 0.0, 10.0),
                        ..base
                    },
                );
            }
            Sound::Vehicle { engine, seed } => {
                let Some(j) = self.vehicles.iter().position(|s| !s.used) else {
                    return;
                };
                let slot = self.slot_for(bus);
                let vehicle = &mut self.vehicles[j];
                vehicle.sound.reset(EngineSpec::preset(engine), seed);
                vehicle.sound.set_doppler(pitch);
                vehicle.used = true;
                self.start(
                    slot,
                    Voice {
                        vehicle: j as u8,
                        fade_in: ATTACK,
                        ..base
                    },
                );
            }
            Sound::Sfx(sfx) => {
                for n in bank(sfx) {
                    self.note(n, base, finite);
                }
            }
            Sound::Tone {
                wave,
                from,
                to,
                seconds,
            } => self.note(&note(wave, from, to, seconds, TONE_GAIN, 0.0), base, finite),
        }
    }

    /// Starts `n` as a voice like `base`.
    fn note(&mut self, n: &Note, base: Voice, finite: impl Fn(f32, f32, f32) -> f32) {
        let slot = self.slot_for(base.bus);
        let level = finite(n.gain, 0.0, 1.0);
        self.start(
            slot,
            Voice {
                wave: n.wave,
                from: finite(n.from, 20.0, 8000.0),
                to: finite(n.to, 20.0, 8000.0),
                length: finite(n.seconds, 0.01, 3.0),
                left: base.left * level,
                right: base.right * level,
                to_left: base.left * level,
                to_right: base.right * level,
                delay: finite(n.delay, 0.0, 3.0),
                noise: 0x02f6_e2b1 ^ slot as u32,
                hiss: 0.0,
                level,
                loud: base.loud * level,
                ..base
            },
        );
    }

    /// Puts `v` in `slot`, its path through the head at its place.
    fn start(&mut self, slot: usize, v: Voice) {
        if let Some(place) = &v.place {
            self.spaces[slot] = Spatializer::new(self.rate);
            self.spaces[slot].snap(place);
        }
        self.voices[slot] = v;
        self.high = self.high.max(slot + 1);
    }

    /// Mixes every sounding voice and the music into `out`, interleaved
    /// frames of `channels` samples — left then right, and the mono mix
    /// when `channels` is 1 — and passes the sum, with what `out` held,
    /// through the master bus; channels past the second are left alone.
    pub fn render(&mut self, out: &mut [f32], channels: usize) {
        self.render_into(out, channels, false);
    }

    /// [`render`](Self::render) into `out` laid out channel-major, as an
    /// audio device's block is: each of `channels` channels' frames in turn.
    pub fn render_planar(&mut self, out: &mut [f32], channels: usize) {
        self.render_into(out, channels, true);
    }

    fn render_into(&mut self, out: &mut [f32], channels: usize, planar: bool) {
        let start = started();
        self.resume();
        let Some(frames) = out.len().checked_div(channels) else {
            return;
        };
        self.frames += frames as u64;
        if self.silent() {
            self.mix = self.volumes;
        }
        let mut done = 0;
        while done < frames {
            let n = (frames - done).min(CHUNK);
            self.fill_ahead(n);
            for i in 0..n {
                let (l, r) = self.next_frame(i);
                let f = done + i;
                if channels == 1 {
                    let m = out[f] + (l + r) * core::f32::consts::FRAC_1_SQRT_2;
                    out[f] = self.master.next(m, m).0;
                } else {
                    let (a, b) = if planar {
                        (f, frames + f)
                    } else {
                        (f * channels, f * channels + 1)
                    };
                    let (yl, yr) = self.master.next(out[a] + l, out[b] + r);
                    out[a] = yl;
                    out[b] = yr;
                }
            }
            done += n;
        }
        while self.high > 0 && !self.voices[self.high - 1].active {
            self.high -= 1;
        }
        self.measure(start, frames);
    }

    /// Fills the vehicles' and the music's next `n` frames.
    fn fill_ahead(&mut self, n: usize) {
        for slot in self.vehicles.iter_mut().filter(|s| s.used) {
            slot.sound.fill(&mut slot.buf[..n]);
        }
        let [l, r] = &mut *self.music_buf;
        l[..n].fill(0.0);
        r[..n].fill(0.0);
        self.music.render(&self.bank, &mut l[..n], &mut r[..n]);
        if self.ensemble.playing() {
            self.ensemble.render(&mut l[..n], &mut r[..n]);
        }
    }

    /// Times the render begun at `start` of `frames` frames against its
    /// budget, sheds the quietest voice when asked and over it, and
    /// publishes the load.
    fn measure(&mut self, start: Started, frames: usize) {
        let nanos = elapsed(start);
        let budget = (frames as f64 / f64::from(self.rate) * 1e9 * f64::from(self.budget)) as u64;
        let load = &mut self.load;
        load.nanos = nanos;
        load.peak_nanos = load.peak_nanos.max(nanos);
        load.budget_nanos = budget;
        load.load = if budget > 0 {
            nanos as f32 / budget as f32
        } else {
            0.0
        };
        load.average = if load.renders == 0 {
            load.load
        } else {
            load.average + (load.load - load.average) * 0.05
        };
        load.renders += 1;
        let over = nanos > budget && budget > 0;
        if over {
            load.overruns += 1;
        }
        if over
            && self.shed
            && let Some(i) = self.quietest(None)
        {
            self.give_way(i);
        }
        self.load.voices = self.sounding(None) as u32;
        self.load.reduction = self.master.reduction_db();
        self.meter.publish(&self.load);
    }

    /// Whether nothing sounds: no voice, no music, and no reverb ringing on.
    fn silent(&self) -> bool {
        self.reverb.ringing == 0
            && !self.music.playing()
            && !self.ensemble.playing()
            && !self.voices[..self.high].iter().any(|v| v.active)
    }

    /// Frame `i` of the chunk: every sounding voice, the music and the
    /// reverb, left and right, before the master bus.
    fn next_frame(&mut self, i: usize) -> (f32, f32) {
        let dt = 1.0 / self.rate;
        let k = self.glide;
        for (m, &v) in self.mix.iter_mut().zip(&self.volumes) {
            *m += (v - *m) * k;
        }
        let mix = self.mix;
        let bank = &*self.bank;
        let vehicles = &mut self.vehicles;
        let (mut l, mut r) = (0.0f32, 0.0f32);
        let mut sent = 0.0f32;
        for (v, space) in self.voices[..self.high]
            .iter_mut()
            .zip(self.spaces.iter_mut())
            .filter(|(v, _)| v.active)
        {
            if v.delay > 0.0 {
                v.delay -= dt;
                continue;
            }
            v.left += (v.to_left - v.left) * k;
            v.right += (v.to_right - v.right) * k;
            v.pass += (v.to_pass - v.pass) * k;
            v.pitch += (v.to_pitch - v.pitch) * k;
            v.send += (v.to_send - v.send) * k;
            let mut level = mix[0] * mix[usize::from(v.bus).min(BUSES - 1)];
            if v.fade_left > 0.0 {
                level *= v.fade_left / v.fade_len;
                v.fade_left -= dt;
                if v.fade_left <= 0.0 {
                    retire(v, bank, vehicles);
                    continue;
                }
            }
            let rise = |v: &mut Voice| {
                let rise = if v.fade_in > 0.0 {
                    (v.t / v.fade_in).min(1.0)
                } else {
                    (v.t / ATTACK).min(1.0)
                };
                v.t += dt;
                rise
            };
            // The samples, their envelope, and the share of it past the
            // attack, which says how loud the voice is to be.
            let (sl, sr, env, sustain) = if let Some(slot) = vehicles.get(usize::from(v.vehicle)) {
                let x = slot.buf[i];
                (x, x, rise(v), slot.sound.level().max(0.05))
            } else if v.clip != NO_CLIP {
                let Some(clip) = bank.at(v.clip) else {
                    retire(v, bank, vehicles);
                    continue;
                };
                let frames = clip.frames();
                if v.at >= frames as f64 {
                    if v.looped && frames > 0 {
                        v.at %= frames as f64;
                    } else {
                        retire(v, bank, vehicles);
                        continue;
                    }
                }
                let at = v.at as usize;
                let u = (v.at - at as f64) as f32;
                let [p, a, b, n] = clip.window(&mut v.cursor, at, v.looped);
                v.at += v.step * f64::from(v.pitch);
                (
                    hermite(p.0, a.0, b.0, n.0, u),
                    hermite(p.1, a.1, b.1, n.1, u),
                    rise(v),
                    1.0,
                )
            } else {
                if v.t >= v.length {
                    retire(v, bank, vehicles);
                    continue;
                }
                let u = v.t / v.length;
                let hz = (v.from + (v.to - v.from) * u) * v.pitch;
                let step = (hz * dt).min(0.5);
                let raw = wave(v, step);
                v.phase = (v.phase + step).fract();
                let decay = (1.0 - u) * (1.0 - u);
                let env = (v.t / ATTACK).min(1.0) * decay;
                v.t += dt;
                (raw, raw, env, decay)
            };
            v.loud = level * sustain * v.left.max(v.right);
            let level = level * env;
            let (sl, sr) = if v.place.is_some() {
                let (a, b) = space.next((sl + sr) * 0.5 * level);
                (a * v.left, b * v.right)
            } else {
                (sl * level * v.left, sr * level * v.right)
            };
            if v.place.is_some() {
                v.loud *= space.gain();
            }
            let (ol, or) = if v.pass < 1.0 {
                v.low.0 += (sl - v.low.0) * v.pass;
                v.low.1 += (sr - v.low.1) * v.pass;
                v.low
            } else {
                v.low = (sl, sr);
                (sl, sr)
            };
            l += ol;
            r += or;
            sent += (ol + or) * v.send;
        }
        let (rl, rr) = self.reverb.next(sent * 0.5);
        let music = mix[0] * mix[usize::from(Bus::MUSIC.0)];
        let [ml, mr] = &*self.music_buf;
        (l + rl + ml[i] * music, r + rr + mr[i] * music)
    }

    /// The voices sounding or waiting to, not those yielding.
    pub fn voices(&self) -> usize {
        self.sounding(None)
    }

    /// The voices of `key` sounding.
    pub fn voices_of(&self, key: u32) -> usize {
        self.voices[..self.high]
            .iter()
            .filter(|v| v.sounding() && v.key == key && key != 0)
            .count()
    }

    /// The voices parked to resume.
    pub fn parked(&self) -> usize {
        self.parked_len
    }

    /// The vehicles sounding.
    pub fn vehicles(&self) -> usize {
        self.vehicles.iter().filter(|s| s.used).count()
    }
}

/// The curve through `a` at 0 and `b` at 1 at `u`, its slopes there those
/// from `p` before `a` to `b` and from `a` to `n` after `b`: a sampled
/// sound read between its samples, nearer the sound it was sampled from
/// than a straight line, a sine of eight samples a cycle eight times so.
#[inline]
pub(super) fn hermite(p: f32, a: f32, b: f32, n: f32, u: f32) -> f32 {
    let c1 = 0.5 * (b - p);
    let c2 = p - 2.5 * a + 2.0 * b - 0.5 * n;
    let c3 = 0.5 * (n - p) + 1.5 * (a - b);
    ((c3 * u + c2) * u + c1) * u + a
}

/// The seconds `sfx` sounds.
pub fn sfx_seconds(sfx: Sfx) -> f32 {
    bank(sfx)
        .iter()
        .map(|n| n.delay + n.seconds)
        .fold(0.0, f32::max)
}

/// The voice's waveform at its phase, `step` its phase increment.
fn wave(v: &mut Voice, step: f32) -> f32 {
    let t = v.phase;
    match v.wave {
        Wave::Sine => (t * core::f32::consts::TAU).sin(),
        Wave::Square => {
            let square = if t < 0.5 { 1.0 } else { -1.0 };
            square + blep(t, step) - blep((t + 0.5).fract(), step)
        }
        Wave::Saw => 2.0 * t - 1.0 - blep(t, step),
        Wave::Triangle => 1.0 - 4.0 * (t - 0.5).abs(),
        Wave::Noise => {
            v.noise ^= v.noise << 13;
            v.noise ^= v.noise >> 17;
            v.noise ^= v.noise << 5;
            let white = (v.noise as f32 / u32::MAX as f32) * 2.0 - 1.0;
            if v.from >= WHITE && v.to >= WHITE {
                return white;
            }
            // A one-pole low-pass at the pitch, scaled back to white's
            // loudness.
            let a = 1.0 - (-core::f32::consts::TAU * step).exp();
            v.hiss += a * (white - v.hiss);
            (v.hiss * ((2.0 - a) / a).sqrt()).clamp(-1.0, 1.0)
        }
    }
}

/// The PolyBLEP correction of a unit step at phase 0, for phase `t` and
/// increment `step`.
fn blep(t: f32, step: f32) -> f32 {
    if step <= 0.0 {
        0.0
    } else if t < step {
        let t = t / step;
        t + t - t * t - 1.0
    } else if t > 1.0 - step {
        let t = (t - 1.0) / step;
        t * t + t + t + 1.0
    } else {
        0.0
    }
}
#[cfg(test)]
#[cfg(test)]
mod tests {
    use super::*;
    use alloc::sync::Arc;
    use alloc::vec;
    use alloc::vec::Vec;

    fn render(cue: Cue, seconds: f32) -> (Synth, Vec<f32>) {
        let mut synth = Synth::new(48000.0);
        synth.play(&cue);
        let mut out = vec![0.0; (48000.0 * seconds) as usize * 2];
        synth.render(&mut out, 2);
        (synth, out)
    }

    fn energy(samples: impl Iterator<Item = f32>) -> f32 {
        samples.map(|s| s * s).sum()
    }

    #[test]
    fn every_bank_sound_sounds_and_ends() {
        for (i, _) in Sfx::VARIANTS.iter().enumerate() {
            let sfx = Sfx::from_index(i as i64).expect("a variant");
            let cue = Cue {
                gain: 1.0,
                pan: 0.0,
                ..Cue::new(Sound::Sfx(sfx), Bus::SFX)
            };
            let (synth, out) = render(cue, 1.2);
            assert!(energy(out.iter().copied()) > 1.0, "{sfx:?} is silent");
            assert!(out.iter().all(|s| s.abs() < 1.0), "{sfx:?} clips");
            assert_eq!(synth.voices(), 0, "{sfx:?} still sounds");
        }
    }

    #[test]
    fn a_tone_sounds_at_its_pitch() {
        let cue = Cue {
            gain: 1.0,
            pan: 0.0,
            ..Cue::new(
                Sound::Tone {
                    wave: Wave::Sine,
                    from: 440.0,
                    to: 440.0,
                    seconds: 1.0,
                },
                Bus::SFX,
            )
        };
        let (_, out) = render(cue, 0.5);
        let left: Vec<f32> = out.iter().step_by(2).copied().collect();
        let rises = left
            .windows(2)
            .filter(|w| w[0] < 0.0 && w[1] >= 0.0)
            .count();
        assert!(
            (219..=221).contains(&rises),
            "{rises} cycles in half a second"
        );
    }

    #[test]
    fn pan_moves_the_sound_between_channels() {
        let cue = |pan| Cue {
            pan,
            ..Cue::new(Sound::Sfx(Sfx::Calm), Bus::SFX)
        };
        let (_, out) = render(cue(-1.0), 0.3);
        let (l, r) = (
            energy(out.iter().step_by(2).copied()),
            energy(out.iter().skip(1).step_by(2).copied()),
        );
        assert!(l > 1.0 && r < 1e-6, "{l} {r}");
    }

    #[test]
    fn band_limiting_cuts_the_aliases_of_a_high_square_wave() {
        // At 48 kHz the 15th and 31st harmonics of 3.1 kHz fold back to
        // 1.5 kHz and 100 Hz, where a square wave has no energy of its own.
        let power = |samples: &[f32], hz: f32| {
            let coeff = 2.0 * (core::f32::consts::TAU * hz / 48000.0).cos();
            let (mut s1, mut s2) = (0.0f32, 0.0f32);
            for &x in samples {
                let s0 = x + coeff * s1 - s2;
                s2 = s1;
                s1 = s0;
            }
            s1 * s1 + s2 * s2 - coeff * s1 * s2
        };
        let mut voice = Voice {
            wave: Wave::Square,
            active: true,
            ..SILENT
        };
        let step = 3100.0 / 48000.0;
        let (mut limited, mut naive) = (Vec::new(), Vec::new());
        for _ in 0..48000 {
            naive.push(if voice.phase < 0.5 { 1.0 } else { -1.0 });
            limited.push(wave(&mut voice, step));
            voice.phase = (voice.phase + step).fract();
        }
        for hz in [1500.0, 100.0] {
            let (l, n) = (power(&limited, hz), power(&naive, hz));
            assert!(l < n * 0.25, "{hz} Hz: {l} vs {n}");
        }
    }

    #[test]
    fn a_planar_block_holds_what_an_interleaved_one_does() {
        let cue = Cue {
            pan: 0.5,
            ..Cue::new(Sound::Sfx(Sfx::Coin), Bus::SFX)
        };
        let (_, interleaved) = render(cue, 0.2);
        let mut synth = Synth::new(48000.0);
        synth.play(&cue);
        let frames = interleaved.len() / 2;
        let mut planar = vec![0.0; frames * 2];
        synth.render_planar(&mut planar, 2);
        for i in 0..frames {
            assert_eq!(planar[i], interleaved[2 * i], "left at {i}");
            assert_eq!(planar[frames + i], interleaved[2 * i + 1], "right at {i}");
        }
    }

    fn clip_synth(samples: Vec<f32>, rate: f32) -> Synth {
        let mut synth = Synth::new(48000.0);
        let clip = super::super::clip::Clip::new(rate, 1, samples).unwrap();
        synth.set_bank(Arc::new(ClipBank::new([(7, clip)])));
        synth
    }

    fn clip_cue(looped: bool) -> Cue {
        Cue {
            key: 3,
            ..Cue::new(
                Sound::Clip {
                    id: 7,
                    looped,
                    fade: 0.0,
                },
                Bus::MUSIC,
            )
        }
    }

    #[test]
    fn a_clip_plays_at_its_own_rate_once_or_looped() {
        // A quarter second of a constant at 24 kHz lasts a quarter second
        // at 48 kHz.
        let mut synth = clip_synth(vec![0.5; 6000], 24000.0);
        synth.play(&clip_cue(false));
        let mut out = vec![0.0; 48000 * 2];
        synth.render(&mut out, 2);
        let sounding = out.iter().step_by(2).filter(|s| s.abs() > 0.1).count();
        assert!((11900..=12100).contains(&sounding), "{sounding} frames");
        assert_eq!(synth.voices(), 0);
        let mut looped = clip_synth(vec![0.5; 6000], 24000.0);
        looped.play(&clip_cue(true));
        looped.render(&mut out, 2);
        assert_eq!(looped.voices_of(3), 1, "a loop goes on");
        // An unknown clip plays nothing.
        let mut none = clip_synth(vec![0.5; 10], 24000.0);
        none.play(&Cue::new(
            Sound::Clip {
                id: 8,
                looped: false,
                fade: 0.0,
            },
            Bus::SFX,
        ));
        assert_eq!(none.voices(), 0);
    }

    #[test]
    fn buses_moves_stops_and_muffling_shape_what_sounds() {
        let level = |synth: &mut Synth| {
            let mut out = vec![0.0; 4800 * 2];
            synth.render(&mut out, 2);
            let tail = &out[out.len() - 200..];
            (
                tail.iter().step_by(2).map(|s| s.abs()).sum::<f32>() / 100.0,
                tail.iter().skip(1).step_by(2).map(|s| s.abs()).sum::<f32>() / 100.0,
            )
        };
        let mut synth = clip_synth(vec![0.5; 48000 * 4], 48000.0);
        synth.play(&clip_cue(true));
        let (l, r) = level(&mut synth);
        assert!((l - r).abs() < 1e-3 && l > 0.3, "{l} {r}");
        // The music bus at a quarter.
        synth.mix(&MixCue::Volume {
            bus: Bus::MUSIC,
            gain: 0.25,
        });
        let (quiet, _) = level(&mut synth);
        assert!((quiet / l - 0.25).abs() < 0.02, "{quiet} of {l}");
        // Moved hard left, it glides there.
        synth.mix(&MixCue::Place {
            key: 3,
            gain: 1.0,
            pan: -1.0,
            muffle: 0.0,
            pitch: 1.0,
            send: 0.0,
        });
        let (l2, r2) = level(&mut synth);
        assert!(l2 > 0.1 && r2 < 1e-3, "{l2} {r2}");
        // Stopped, it fades out and ends.
        synth.mix(&MixCue::Stop {
            key: 3,
            seconds: 0.05,
        });
        level(&mut synth);
        assert_eq!(synth.voices(), 0);
    }

    #[test]
    fn a_noise_darkens_below_its_top_pitch_and_keeps_its_loudness() {
        let noise = |hz: f32| {
            let tone = Sound::Tone {
                wave: Wave::Noise,
                from: hz,
                to: hz,
                seconds: 1.0,
            };
            let (_, out) = render(Cue::new(tone, Bus::SFX), 0.5);
            out.iter().step_by(2).copied().collect::<Vec<f32>>()
        };
        // How much of its energy is in how fast it changes: 2 for white.
        let brightness =
            |s: &[f32]| energy(s.windows(2).map(|w| w[1] - w[0])) / energy(s.iter().copied());
        let (white, mid, low) = (noise(WHITE), noise(2000.0), noise(200.0));
        let (bw, bm, bl) = (brightness(&white), brightness(&mid), brightness(&low));
        assert!(bw > 1.5 && bm < bw * 0.5 && bl < bm * 0.2, "{bw} {bm} {bl}");
        let (ew, el) = (energy(white.iter().copied()), energy(low.iter().copied()));
        assert!(el > ew * 0.5 && el < ew * 2.0, "{ew} {el}");
    }

    #[test]
    fn a_beep_plays_as_loud_as_the_banks_sounds() {
        let peak = |out: &[f32]| out.iter().fold(0.0f32, |m, s| m.max(s.abs()));
        let tone = Sound::Tone {
            wave: Wave::Triangle,
            from: 660.0,
            to: 660.0,
            seconds: 0.2,
        };
        let (_, beep) = render(Cue::new(tone, Bus::SFX), 0.2);
        let (_, coin) = render(Cue::new(Sound::Sfx(Sfx::Coin), Bus::SFX), 0.2);
        let (b, c) = (peak(&beep), peak(&coin));
        assert!(b > c * 0.5 && b < c * 2.0, "beep {b}, coin {c}");
    }

    #[test]
    fn a_muffled_sound_loses_its_highs() {
        // A square wave's energy above a kilohertz is most of what a
        // muffled one loses.
        let tone = Sound::Tone {
            wave: Wave::Square,
            from: 2000.0,
            to: 2000.0,
            seconds: 1.0,
        };
        let energy_of = |muffle| {
            let mut synth = Synth::new(48000.0);
            synth.play(&Cue {
                muffle,
                ..Cue::new(tone, Bus::SFX)
            });
            let mut out = vec![0.0; 4800 * 2];
            synth.render(&mut out, 2);
            energy(out.iter().copied())
        };
        let (clear, muffled) = (energy_of(0.0), energy_of(1.0));
        assert!(muffled < clear * 0.5, "{muffled} vs {clear}");
    }

    #[test]
    fn a_full_synth_steals_the_voice_nearest_its_end() {
        let mut synth = Synth::new(48000.0);
        let cue = Cue {
            gain: 0.5,
            pan: 0.0,
            ..Cue::new(Sound::Sfx(Sfx::Jump), Bus::SFX)
        };
        for _ in 0..DEFAULT_VOICES + 5 {
            synth.play(&cue);
        }
        assert_eq!(synth.voices(), DEFAULT_VOICES);
        synth.mix(&MixCue::Voices { count: 40 });
        for _ in 0..10 {
            synth.play(&cue);
        }
        assert_eq!(synth.voices(), 40);
    }

    #[test]
    fn a_loop_a_full_mixer_took_resumes_where_it_would_be() {
        // One voice: a jump takes the loop's, which comes back once the
        // jump ends, as far into the clip as it would have played.
        let mut synth = clip_synth(vec![0.5; 48000], 24000.0);
        synth.mix(&MixCue::Voices { count: 1 });
        synth.play(&clip_cue(true));
        let mut out = vec![0.0; 4800 * 2];
        synth.render(&mut out, 2);
        synth.play(&Cue::new(Sound::Sfx(Sfx::Jump), Bus::SFX));
        assert_eq!((synth.voices_of(3), synth.parked()), (0, 1));
        let mut long = vec![0.0; 48000 * 2];
        synth.render(&mut long, 2);
        assert!(sfx_seconds(Sfx::Jump) < 1.0);
        synth.render(&mut out, 2);
        assert_eq!((synth.voices_of(3), synth.parked()), (1, 0));
        // 4800 + 48000 frames at half rate, then 4800 more played.
        let at = synth.voices[0].at;
        let expect = ((4800.0 + 48000.0) * 0.5 + 4800.0 * 0.5) % 48000.0;
        assert!((at - expect).abs() < 2.0, "{at} vs {expect}");
        // Stopping it drops it whether parked or sounding.
        synth.play(&Cue::new(Sound::Sfx(Sfx::Jump), Bus::SFX));
        synth.mix(&MixCue::Stop {
            key: 3,
            seconds: 0.0,
        });
        assert_eq!(synth.parked(), 0);
    }

    #[test]
    fn a_clip_is_read_between_its_samples_on_a_curve() {
        let h = core::f32::consts::TAU / 8.0;
        let (mut line, mut curve) = (0.0f32, 0.0f32);
        for k in 0..8000 {
            let x = k as f32 / 1000.0;
            let (i, u) = (x.floor(), x.fract());
            let f = |d: f32| ((i + d) * h).sin();
            let want = (x * h).sin();
            line = line.max((f(0.0) + (f(1.0) - f(0.0)) * u - want).abs());
            curve = curve.max((hermite(f(-1.0), f(0.0), f(1.0), f(2.0), u) - want).abs());
        }
        assert!(curve < 0.01 && line > 0.06, "{curve} vs {line}");
        // At the samples it is the samples.
        assert_eq!(hermite(0.1, 0.4, -0.3, 0.9, 0.0), 0.4);
        assert!((hermite(0.1, 0.4, -0.3, 0.9, 1.0) + 0.3).abs() < 1e-6);
    }

    fn rises(out: &[f32]) -> usize {
        let left: Vec<f32> = out.iter().step_by(2).copied().collect();
        left.windows(2)
            .filter(|w| w[0] < 0.0 && w[1] >= 0.0)
            .count()
    }

    #[test]
    fn a_voice_pitched_up_sounds_higher_and_glides_when_moved() {
        let tone = Sound::Tone {
            wave: Wave::Sine,
            from: 440.0,
            to: 440.0,
            seconds: 1.0,
        };
        let (_, out) = render(
            Cue {
                pitch: 1.5,
                ..Cue::new(tone, Bus::SFX)
            },
            0.5,
        );
        // 660 Hz for half a second, less the master bus's latency.
        assert!((327..=331).contains(&rises(&out)), "{}", rises(&out));
        // A clip moved to a lower pitch plays slower.
        let mut synth = Synth::new(48000.0);
        synth.play(&Cue {
            key: 7,
            ..Cue::new(tone, Bus::SFX)
        });
        synth.mix(&MixCue::Place {
            key: 7,
            gain: 1.0,
            pan: 0.0,
            muffle: 0.0,
            pitch: 0.5,
            send: 0.0,
        });
        let mut out = vec![0.0; 24000 * 2];
        synth.render(&mut out, 2);
        let n = rises(&out[4800 * 2..]);
        assert!((87..=89).contains(&n), "{n} cycles in 0.4 s at 220 Hz");
    }

    #[test]
    fn a_room_rings_on_after_what_sent_to_it_ends() {
        let click = Cue {
            send: 1.0,
            ..Cue::new(Sound::Sfx(Sfx::Click), Bus::SFX)
        };
        let tail = |wet: f32| {
            let mut synth = Synth::new(48000.0);
            synth.mix(&MixCue::Reverb { wet, seconds: 1.5 });
            synth.play(&click);
            let mut out = vec![0.0; 4800 * 2];
            synth.render(&mut out, 2);
            assert_eq!(synth.voices(), 0, "the click is over");
            // A quarter of a second after it.
            let mut later = vec![0.0; 12000 * 2];
            synth.render(&mut later, 2);
            energy(later.iter().copied())
        };
        assert_eq!(tail(0.0), 0.0, "no room, no tail");
        let ring = tail(0.5);
        assert!(ring > 1e-4, "the room rings: {ring}");
        // Long after, the tail has died and the mixer is idle again.
        let mut synth = Synth::new(48000.0);
        synth.mix(&MixCue::Reverb {
            wet: 0.5,
            seconds: 0.2,
        });
        synth.play(&click);
        let mut out = vec![0.0; 48000 * 2];
        synth.render(&mut out, 2);
        assert!(synth.silent());
    }

    #[test]
    fn a_streamed_clip_sounds_as_its_decoded_one_does() {
        use super::super::clip::{decode_wav, encode_wav_ima, encode_wav16};
        let hum: Vec<f32> = (0..11025)
            .map(|i| (i as f32 * 220.0 / 22050.0 * core::f32::consts::TAU).sin() * 0.5)
            .collect();
        let play = |bytes: &[u8]| {
            let clip = decode_wav(bytes).expect("a clip");
            let mut synth = Synth::new(48000.0);
            synth.set_bank(Arc::new(ClipBank::new([(5, clip)])));
            synth.play(&Cue::new(
                Sound::Clip {
                    id: 5,
                    looped: true,
                    fade: 0.0,
                },
                Bus::SFX,
            ));
            // A second and a half: past its end and round again.
            let mut out = vec![0.0; 72000 * 2];
            synth.render(&mut out, 2);
            out
        };
        let streamed = play(&encode_wav_ima(22050, 1, &hum, 512));
        let decoded = play(&encode_wav16(22050, 1, &hum));
        let worst = streamed
            .iter()
            .zip(&decoded)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0f32, f32::max);
        assert!(worst < 0.03, "off by {worst}");
        assert!(energy(streamed.iter().copied()) > 1000.0);
    }

    fn looped(id: u64, key: u32, gain: f32, bus: Bus) -> Cue {
        Cue {
            key,
            gain,
            ..Cue::new(
                Sound::Clip {
                    id,
                    looped: true,
                    fade: 0.0,
                },
                bus,
            )
        }
    }

    fn frames(synth: &mut Synth, n: usize) -> Vec<f32> {
        let mut out = vec![0.0; n * 2];
        synth.render(&mut out, 2);
        out
    }

    #[test]
    fn the_quietest_voice_yields_its_place_within_three_milliseconds() {
        let mut synth = clip_synth(vec![0.5; 48000], 48000.0);
        synth.mix(&MixCue::Voices { count: 2 });
        synth.play(&looped(7, 1, 1.0, Bus::SFX));
        synth.play(&looped(7, 2, 0.1, Bus::SFX));
        frames(&mut synth, 480);
        synth.play(&looped(7, 3, 0.5, Bus::SFX));
        // The quiet loop gives way, parked to come back; the loud plays on.
        assert_eq!(
            (synth.voices_of(1), synth.voices_of(2), synth.voices_of(3)),
            (1, 0, 1)
        );
        assert_eq!((synth.voices(), synth.parked()), (2, 1));
        let fading = |s: &Synth| s.voices.iter().filter(|v| v.active).count();
        assert_eq!(fading(&synth), 3, "it fades, not cut");
        frames(&mut synth, (YIELD * 48000.0) as usize + 1);
        assert_eq!(fading(&synth), 2, "gone within its fade");
        // Room again, it resumes.
        synth.mix(&MixCue::Stop {
            key: 3,
            seconds: 0.0,
        });
        frames(&mut synth, 16);
        assert_eq!((synth.voices_of(2), synth.parked()), (1, 0));
    }

    #[test]
    fn a_pool_holds_its_bus_to_its_voices() {
        let mut synth = clip_synth(vec![0.5; 48000], 48000.0);
        synth.mix(&MixCue::Pool {
            bus: Bus::SFX,
            voices: 2,
        });
        for key in 1..=4 {
            synth.play(&looped(7, key, 0.2 * key as f32, Bus::SFX));
            frames(&mut synth, 64);
        }
        synth.play(&looped(7, 9, 0.1, Bus::MUSIC));
        // The two loudest of the bus, and the music beside them.
        assert_eq!(synth.voices(), 3);
        assert_eq!((synth.voices_of(3), synth.voices_of(4)), (1, 1));
        assert_eq!(synth.voices_of(9), 1);
        // Lifting the limit lets the parked ones back.
        synth.mix(&MixCue::Pool {
            bus: Bus::SFX,
            voices: 0,
        });
        frames(&mut synth, 16);
        assert_eq!(synth.voices(), 5);
    }

    #[test]
    fn a_placed_voice_is_heard_through_the_head_and_moves() {
        let tone = Sound::Tone {
            wave: Wave::Sine,
            from: 3000.0,
            to: 3000.0,
            seconds: 2.0,
        };
        let place = |x: f32| Placement {
            dir: [x, 0.0, 0.3],
            ..Placement::ahead(2.0)
        };
        let mut synth = Synth::new(48000.0);
        synth.play(&Cue {
            key: 4,
            place: Some(place(1.0)),
            ..Cue::new(tone, Bus::SFX)
        });
        let ears = |out: &[f32]| {
            (
                energy(out.iter().step_by(2).copied()),
                energy(out.iter().skip(1).step_by(2).copied()),
            )
        };
        let (l, r) = ears(&frames(&mut synth, 4800));
        assert!(r > l * 4.0, "{l} {r}");
        synth.mix(&MixCue::Move {
            key: 4,
            place: place(-1.0),
            gain: 1.0,
            pitch: 1.0,
            send: 0.0,
        });
        let (l, r) = ears(&frames(&mut synth, 4800)[4800..]);
        assert!(l > r * 4.0, "{l} {r}");
        // Far off it is quieter by the distance.
        let far = Placement {
            distance: 20.0,
            ..place(-1.0)
        };
        synth.mix(&MixCue::Move {
            key: 4,
            place: far,
            gain: 1.0,
            pitch: 1.0,
            send: 0.0,
        });
        let (l2, _) = ears(&frames(&mut synth, 4800)[4800..]);
        assert!(l2 < l * 0.05, "{l2} vs {l}");
    }

    #[test]
    fn a_vehicle_sounds_as_it_is_driven_until_stopped() {
        let mut synth = Synth::new(48000.0);
        synth.play(&Cue {
            key: 5,
            ..Cue::new(
                Sound::Vehicle {
                    engine: EnginePreset::V8CrossPlane,
                    seed: 1,
                },
                Bus::SFX,
            )
        });
        assert_eq!((synth.vehicles(), synth.voices()), (1, 1));
        let level = |synth: &mut Synth, rpm: f32| {
            synth.mix(&MixCue::Vehicle {
                key: 5,
                input: VehicleInput {
                    rpm,
                    throttle: 0.7,
                    load: 0.6,
                    gear: 2,
                    speed: 15.0,
                    ..VehicleInput::default()
                },
            });
            let out = frames(synth, 24000);
            energy(out[12000..].iter().copied())
        };
        let idle = level(&mut synth, 900.0);
        let revved = level(&mut synth, 5000.0);
        assert!(idle > 1.0 && revved > idle, "{idle} {revved}");
        synth.mix(&MixCue::Thump {
            key: 5,
            strength: 1.0,
        });
        synth.mix(&MixCue::Stop {
            key: 5,
            seconds: 0.0,
        });
        assert_eq!((synth.vehicles(), synth.voices()), (0, 0));
    }

    #[test]
    fn the_master_bus_keeps_a_loud_mix_under_its_ceiling() {
        let mut synth = clip_synth(vec![0.9; 48000], 48000.0);
        synth.mix(&MixCue::Voices { count: 64 });
        for key in 1..=40 {
            synth.play(&looped(7, key, 1.0, Bus::SFX));
            synth.play(&Cue::new(Sound::Sfx(Sfx::Explode), Bus::SFX));
        }
        let ceiling = 10.0f32.powf(Dynamics::default().ceiling / 20.0);
        let out = frames(&mut synth, 48000);
        let peak = out.iter().fold(0.0f32, |m, s| m.max(s.abs()));
        assert!(peak <= ceiling && peak > ceiling * 0.9, "{peak}");
        assert!(synth.load().reduction > 10.0, "{:?}", synth.load());
    }

    #[test]
    fn each_render_is_timed_against_its_budget() {
        let mut synth = Synth::new(48000.0);
        let meter = synth.meter();
        synth.mix(&MixCue::Budget {
            share: 0.5,
            shed: false,
        });
        synth.play(&Cue::new(Sound::Sfx(Sfx::Coin), Bus::SFX));
        frames(&mut synth, 480);
        let load = synth.load();
        assert_eq!(load.renders, 1);
        assert_eq!(load.budget_nanos, 5_000_000);
        if cfg!(not(target_arch = "wasm32")) {
            assert!(load.nanos > 0 && load.load > 0.0, "{load:?}");
        }
        assert_eq!(meter.load(), load);
        // Asked to shed, a mixer over its budget yields its quietest voice:
        // all the voices it may have sounding, so even an optimized build's
        // render takes longer than the least share of its frames' time.
        synth.mix(&MixCue::Budget {
            share: 1.0e-9,
            shed: true,
        });
        synth.mix(&MixCue::Voices {
            count: MAX_VOICES as u16,
        });
        for _ in 0..MAX_VOICES {
            synth.play(&Cue::new(Sound::Sfx(Sfx::Coin), Bus::SFX));
        }
        let before = synth.voices();
        frames(&mut synth, 48);
        assert!(
            synth.load().overruns > 0 && synth.voices() < before,
            "{:?}, {} voices of {before}",
            synth.load(),
            synth.voices()
        );
    }

    #[test]
    fn a_compressed_clip_streams_as_its_decoded_one_sounds() {
        use super::super::clip::decode_sound_after;
        let bytes = include_bytes!("../../tests/sounds/codec/vorbis_stereo.ogg");
        let play = |clip: super::super::clip::Clip| {
            let mut synth = Synth::new(48000.0);
            synth.set_bank(Arc::new(ClipBank::new([(5, clip)])));
            synth.play(&looped(5, 1, 1.0, Bus::SFX));
            // Past its end and round again, pitched up so it reads ahead.
            synth.mix(&MixCue::Place {
                key: 1,
                gain: 1.0,
                pan: 0.2,
                muffle: 0.0,
                pitch: 1.7,
                send: 0.0,
            });
            frames(&mut synth, 30000)
        };
        let whole = play(decode_sound_after(bytes, f32::INFINITY).unwrap());
        let streamed = play(decode_sound_after(bytes, 0.0).unwrap());
        assert_eq!(whole, streamed);
        assert!(energy(whole.iter().copied()) > 10.0);
    }

    #[test]
    fn the_music_changes_section_on_the_bar_it_was_asked_for() {
        use crate::audio::realtime_queue;
        use crate::kit::music::{MusicCue, MusicEvent, Quantize, Score, Section, Stem};
        // Two sections of two bars at 120 bpm: a bar is 96000 frames.
        let mut bank = ClipBank::new([
            (
                1,
                super::super::clip::Clip::new(48000.0, 1, vec![0.25; 480_000]).unwrap(),
            ),
            (
                2,
                super::super::clip::Clip::new(48000.0, 1, vec![0.5; 480_000]).unwrap(),
            ),
        ]);
        bank.insert_score(
            9,
            Score::new(
                120.0,
                vec![
                    Section::new(2, vec![Stem::new(1)]),
                    Section::new(2, vec![Stem::new(2)]),
                ],
            ),
        );
        let mut synth = Synth::new(48000.0);
        synth.set_bank(Arc::new(bank));
        let (events, heard) = realtime_queue(256);
        synth.set_music_events(events);
        synth.mix(&MixCue::Music(MusicCue::Play {
            score: 9,
            section: 0,
            fade: 0.0,
        }));
        let mut out = frames(&mut synth, 30_000);
        synth.mix(&MixCue::Music(MusicCue::Goto {
            section: 1,
            at: Quantize::Bar,
        }));
        out.extend(frames(&mut synth, 170_000));
        let lat = synth.latency();
        let left = |f: usize| out[2 * (f + lat)];
        assert!((left(95_990) - 0.25).abs() < 1e-4, "{}", left(95_990));
        assert!((left(96_000 + 960) - 0.5).abs() < 1e-4, "{}", left(96_960));
        let mut got = Vec::new();
        while let Some(e) = heard.pop() {
            got.push(e);
        }
        let at = |event| got.iter().find(|t| t.event == event).map(|t| t.frame);
        assert_eq!(at(MusicEvent::Section { section: 0 }), Some(0));
        assert_eq!(
            at(MusicEvent::Beat {
                section: 0,
                bar: 0,
                beat: 3
            }),
            Some(72_000)
        );
        assert_eq!(at(MusicEvent::Section { section: 1 }), Some(96_000));
        assert_eq!(at(MusicEvent::Bar { section: 1, bar: 1 }), Some(192_000));
        assert_eq!(
            at(MusicEvent::Bar { section: 0, bar: 1 }),
            None,
            "left at the bar"
        );
    }
}
