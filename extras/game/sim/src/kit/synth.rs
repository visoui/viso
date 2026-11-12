//! Synthesized and sampled sound: the [`Sfx`] bank, plain tones and the
//! package's WAV clips, rendered by a small mixer.
//!
//! A game's sound commands land on the [`Stage`] as [`Cue`]s and
//! [`MixCue`]s; the host drains them to a [`Synth`] on its audio thread,
//! which renders them into the output buffer. The synthesizer is
//! realtime-safe: a fixed set of voices, no allocation, no lock, no host
//! call. Square and saw waves are band-limited (PolyBLEP), so a high note does
//! not alias into a buzz; every synthesized voice has a short attack and a
//! squared decay. Clips play from a [`ClipBank`] at their own rate, resampled
//! linearly, once or looped. Each voice is on a [`Bus`] whose volume, and the
//! master's, scale it; a voice started with a key can be moved — its gain,
//! pan and muffling glide to the new ones over a few milliseconds — and
//! stopped with a fade. A muffled voice passes a one-pole low-pass, as a far
//! sound loses its highs; a voice's pitch scales its rate, as a sound
//! coming nearer or going away shifts (Doppler). Each voice sends a share
//! of itself to a room's reverb, combs and all-passes over buffers set
//! aside when the mixer is made, off until a room is set. The mix is
//! soft-clipped.
//!
//! [`Stage`]: super::Stage

use alloc::sync::Arc;

use super::clip::{ClipBank, Cursor};
use super::{Bus, MAX_BUSES, Sfx, Wave};
#[cfg(not(feature = "std"))]
use viso_behavior::FloatMath as _;

/// The most voices a mixer can be set to sound at once
/// ([`MixCue::Voices`]).
pub const MAX_VOICES: usize = 256;
/// The voices sounding at once until set otherwise; another steals the one
/// nearest its end.
pub const DEFAULT_VOICES: usize = 32;
/// The looped voices a full mixer keeps aside to resume: a looped sound
/// another took the voice of sounds again once one is free.
const PARKED: usize = 32;
/// Seconds a voice takes to reach full level.
const ATTACK: f32 = 0.004;
/// Seconds a moved voice's gains take to glide most of the way.
const GLIDE: f32 = 0.02;
/// The buses, the master first.
const BUSES: usize = MAX_BUSES;
/// No clip.
const NO_CLIP: u32 = u32::MAX;

/// A sound to start.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Cue {
    pub sound: Sound,
    /// In `[0, 1]`.
    pub gain: f32,
    /// In `[-1, 1]`, left to right.
    pub pan: f32,
    /// The bus whose volume it plays at.
    pub bus: Bus,
    /// What a [`MixCue`] names it by later; 0 for none.
    pub key: u32,
    /// How much of its highs distance takes, in `[0, 1]`.
    pub muffle: f32,
    /// What its rate is scaled by, in `[0.25, 4]`: 1 as it was made.
    pub pitch: f32,
    /// The share of it sent to the reverb, in `[0, 1]`.
    pub send: f32,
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
    /// The voices of `key` fade out over `seconds`.
    Stop { key: u32, seconds: f32 },
    /// `bus` plays at `gain` of its sounds' own, in `[0, 1]`.
    Volume { bus: Bus, gain: f32 },
    /// The room the sends ring in: its return at `wet`, in `[0, 1]` (0 for
    /// none), dying away by 60 dB over `seconds`, in `[0.1, 10]`.
    Reverb { wet: f32, seconds: f32 },
    /// At most `count` voices sound at once, from 1 to [`MAX_VOICES`].
    Voices { count: u16 },
}

/// What crosses to the audio thread: a sound to start or a change.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum AudioCue {
    Play(Cue),
    Mix(MixCue),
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
            note(Noise, 600.0, 600.0, 0.10, 0.12, 0.0),
        ],
        Sfx::Grab => notes![note(Sine, 320.0, 180.0, 0.12, 0.25, 0.0)],
        Sfx::Angry => notes![note(Square, 150.0, 90.0, 0.25, 0.22, 0.0)],
        Sfx::Calm => notes![note(Sine, 390.0, 520.0, 0.20, 0.20, 0.0)],
        Sfx::Rescue => jingle!(Triangle, 0.09, 0.22; E5, G5),
        Sfx::Shove => notes![note(Noise, 200.0, 200.0, 0.06, 0.30, 0.0)],
        Sfx::Board => notes![note(Sine, 220.0, 330.0, 0.11, 0.22, 0.0)],
        Sfx::Coin => jingle!(Triangle, 0.07, 0.20; B5, E6),
        Sfx::Hurt => notes![note(Saw, 300.0, 120.0, 0.15, 0.22, 0.0)],
        Sfx::Win => jingle!(Triangle, 0.10, 0.22; C5, E5, G5, C6),
        Sfx::Lose => jingle!(Square, 0.14, 0.20; E4, C4, A3),
        Sfx::Powerup => jingle!(Square, 0.06, 0.16; C5, E5, G5, C6, E6),
        Sfx::Explode => notes![
            note(Noise, 200.0, 200.0, 0.50, 0.35, 0.0),
            note(Saw, 120.0, 40.0, 0.40, 0.25, 0.0),
        ],
        Sfx::Click => notes![note(Sine, 1400.0, 1400.0, 0.03, 0.18, 0.0)],
        Sfx::Step => notes![note(Noise, 300.0, 300.0, 0.04, 0.12, 0.0)],
        Sfx::Squeak => notes![note(Sine, 900.0, 1400.0, 0.08, 0.18, 0.0)],
        Sfx::Roar => notes![
            note(Saw, 220.0, 60.0, 0.5, 0.28, 0.0),
            note(Noise, 300.0, 300.0, 0.35, 0.14, 0.0),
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
    active: false,
};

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

/// A realtime mixer of synthesized and sampled voices.
#[derive(Debug, Clone)]
pub struct Synth {
    rate: f32,
    /// Room for the most voices, made once; the first `limit` sound.
    voices: alloc::boxed::Box<[Voice; MAX_VOICES]>,
    limit: usize,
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
}

impl Synth {
    /// A silent synthesizer rendering at `sample_rate` hertz, with no clip.
    pub fn new(sample_rate: f32) -> Synth {
        let rate = if sample_rate.is_finite() {
            sample_rate.max(8000.0)
        } else {
            48000.0
        };
        Synth {
            rate,
            voices: alloc::boxed::Box::new([SILENT; MAX_VOICES]),
            limit: DEFAULT_VOICES,
            parked: [(SILENT, 0); PARKED],
            parked_len: 0,
            frames: 0,
            bank: Arc::new(ClipBank::default()),
            volumes: [1.0; BUSES],
            mix: [1.0; BUSES],
            glide: 1.0 - (-1.0 / (GLIDE * rate)).exp(),
            reverb: Reverb::new(rate),
        }
    }

    /// Plays clips from `bank` from now on; the clips sounding stop. The
    /// bank it held is let go of, never freed here while the game keeps it.
    pub fn set_bank(&mut self, bank: Arc<ClipBank>) {
        for v in self.voices.iter_mut() {
            if v.clip != NO_CLIP {
                v.active = false;
            }
        }
        self.parked_len = 0;
        self.bank = bank;
    }

    /// Takes `cue`: starts a sound or changes what sounds.
    pub fn apply(&mut self, cue: &AudioCue) {
        match cue {
            AudioCue::Play(cue) => self.play(cue),
            AudioCue::Mix(mix) => self.mix(mix),
        }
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
                if key == 0 {
                    return;
                }
                let (l, r) = gains(gain, pan);
                let pass = pass_of(muffle, self.rate);
                let (pitch, send) = (pitch_of(pitch), unit(send));
                let parked = self.parked[..self.parked_len].iter_mut().map(|p| &mut p.0);
                for v in self
                    .voices
                    .iter_mut()
                    .chain(parked)
                    .filter(|v| v.active && v.key == key)
                {
                    v.to_left = l * v.level;
                    v.to_right = r * v.level;
                    v.to_pass = pass;
                    v.to_pitch = pitch;
                    v.to_send = send;
                }
            }
            MixCue::Stop { key, seconds } => {
                let seconds = if seconds.is_finite() {
                    seconds.clamp(0.0, 10.0)
                } else {
                    0.0
                };
                if key != 0 {
                    self.unpark(|v| v.key == key);
                }
                for v in self
                    .voices
                    .iter_mut()
                    .filter(|v| v.active && v.key == key && key != 0)
                {
                    if seconds <= 0.0 {
                        v.active = false;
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
                // The voices past the new count are taken as a full mixer
                // takes one: a looped one parked to resume.
                for i in self.limit..MAX_VOICES {
                    if self.voices[i].active {
                        let v = self.voices[i];
                        self.voices[i].active = false;
                        self.park(v);
                    }
                }
            }
        }
    }

    /// Keeps the looped `v`, whose voice another takes, to resume once one
    /// is free; the oldest parked goes when there is no room.
    fn park(&mut self, v: Voice) {
        if !(v.looped && v.clip != NO_CLIP) {
            return;
        }
        if self.parked_len == PARKED {
            self.parked.copy_within(1.., 0);
            self.parked_len -= 1;
        }
        self.parked[self.parked_len] = (v, self.frames);
        self.parked_len += 1;
    }

    /// Drops the parked voices `drop` picks.
    fn unpark(&mut self, drop: impl Fn(&Voice) -> bool) {
        let mut kept = 0;
        for i in 0..self.parked_len {
            if !drop(&self.parked[i].0) {
                self.parked[kept] = self.parked[i];
                kept += 1;
            }
        }
        self.parked_len = kept;
    }

    /// Sounds the parked voices again, newest first, while voices are free:
    /// each where it would be had it sounded on, rising again from silence.
    fn resume(&mut self) {
        while self.parked_len > 0 {
            let Some(slot) = self.voices[..self.limit].iter().position(|v| !v.active) else {
                return;
            };
            self.parked_len -= 1;
            let (mut v, since) = self.parked[self.parked_len];
            if let Some(clip) = self.bank.at(v.clip) {
                let frames = clip.frames().max(1) as f64;
                let gone = (self.frames - since) as f64 * v.step * f64::from(v.pitch);
                v.at = (v.at + gone) % frames;
            }
            v.t = 0.0;
            v.fade_in = v.fade_in.max(ATTACK);
            v.cursor = Cursor::START;
            self.voices[slot] = v;
        }
    }

    /// Starts `cue`.
    pub fn play(&mut self, cue: &Cue) {
        let (left, right) = gains(cue.gain, cue.pan);
        let pass = pass_of(cue.muffle, self.rate);
        let (pitch, send) = (pitch_of(cue.pitch), unit(cue.send));
        let (bus, key) = (cue.bus.0, cue.key);
        let finite = |v: f32, low: f32, high: f32| {
            if v.is_finite() {
                v.clamp(low, high)
            } else {
                low
            }
        };
        if let Sound::Clip { id, looped, fade } = cue.sound {
            let Some(index) = self.bank.find(id) else {
                return;
            };
            let Some(clip) = self.bank.at(index) else {
                return;
            };
            let step = f64::from(clip.rate()) / f64::from(self.rate);
            let slot = self.free_voice();
            let taken = self.voices[slot];
            if taken.active {
                self.park(taken);
            }
            self.voices[slot] = Voice {
                left,
                right,
                to_left: left,
                to_right: right,
                clip: index,
                at: 0.0,
                step,
                looped,
                fade_in: finite(fade, 0.0, 10.0),
                bus,
                key,
                pass,
                to_pass: pass,
                pitch,
                to_pitch: pitch,
                send,
                to_send: send,
                active: true,
                ..SILENT
            };
            return;
        }
        let mut start = |n: &Note| {
            let slot = self.free_voice();
            let taken = self.voices[slot];
            if taken.active {
                self.park(taken);
            }
            let level = finite(n.gain, 0.0, 1.0);
            self.voices[slot] = Voice {
                wave: n.wave,
                from: finite(n.from, 20.0, 8000.0),
                to: finite(n.to, 20.0, 8000.0),
                length: finite(n.seconds, 0.01, 3.0),
                left: left * level,
                right: right * level,
                to_left: left * level,
                to_right: right * level,
                delay: finite(n.delay, 0.0, 3.0),
                noise: 0x02f6_e2b1 ^ slot as u32,
                bus,
                key,
                level,
                pass,
                to_pass: pass,
                pitch,
                to_pitch: pitch,
                send,
                to_send: send,
                active: true,
                ..SILENT
            };
        };
        match cue.sound {
            Sound::Sfx(sfx) => bank(sfx).iter().for_each(start),
            Sound::Tone {
                wave,
                from,
                to,
                seconds,
            } => start(&note(wave, from, to, seconds, 1.0, 0.0)),
            Sound::Clip { .. } => {}
        }
    }

    /// Adds every sounding voice to `out`, interleaved frames of `channels`
    /// samples: left then right, and the mono mix when `channels` is 1;
    /// channels past the second are left alone.
    pub fn render(&mut self, out: &mut [f32], channels: usize) {
        self.resume();
        if let Some(frames) = out.len().checked_div(channels) {
            self.frames += frames as u64;
        }
        if channels == 0 || self.silent() {
            self.mix = self.volumes;
            return;
        }
        for frame in out.chunks_exact_mut(channels) {
            let (l, r) = self.next_frame();
            if channels == 1 {
                frame[0] += soft_clip((l + r) * core::f32::consts::FRAC_1_SQRT_2);
            } else {
                frame[0] += soft_clip(l);
                frame[1] += soft_clip(r);
            }
        }
    }

    /// [`render`](Self::render) into `out` laid out channel-major, as an
    /// audio device's block is: each of `channels` channels' frames in turn.
    pub fn render_planar(&mut self, out: &mut [f32], channels: usize) {
        self.resume();
        if let Some(frames) = out.len().checked_div(channels) {
            self.frames += frames as u64;
        }
        if channels == 0 || self.silent() {
            self.mix = self.volumes;
            return;
        }
        let frames = out.len() / channels;
        for i in 0..frames {
            let (l, r) = self.next_frame();
            if channels == 1 {
                out[i] += soft_clip((l + r) * core::f32::consts::FRAC_1_SQRT_2);
            } else {
                out[i] += soft_clip(l);
                out[frames + i] += soft_clip(r);
            }
        }
    }

    /// Whether nothing sounds: no voice, and no reverb ringing on.
    fn silent(&self) -> bool {
        self.reverb.ringing == 0 && !self.voices[..self.limit].iter().any(|v| v.active)
    }

    /// The next frame of every sounding voice and the reverb, left and
    /// right, before the clip.
    fn next_frame(&mut self) -> (f32, f32) {
        let dt = 1.0 / self.rate;
        let k = self.glide;
        for (m, &v) in self.mix.iter_mut().zip(&self.volumes) {
            *m += (v - *m) * k;
        }
        let mix = self.mix;
        let bank = &*self.bank;
        let (mut l, mut r) = (0.0f32, 0.0f32);
        let mut sent = 0.0f32;
        for v in self.voices[..self.limit].iter_mut().filter(|v| v.active) {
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
                    v.active = false;
                    continue;
                }
            }
            let (sl, sr) = if v.clip != NO_CLIP {
                let Some(clip) = bank.at(v.clip) else {
                    v.active = false;
                    continue;
                };
                let frames = clip.frames();
                if v.at >= frames as f64 {
                    if v.looped && frames > 0 {
                        v.at %= frames as f64;
                    } else {
                        v.active = false;
                        continue;
                    }
                }
                let i = v.at as usize;
                let u = (v.at - i as f64) as f32;
                let [p, a, b, n] = clip.window(&mut v.cursor, i, v.looped);
                v.at += v.step * f64::from(v.pitch);
                let rise = if v.fade_in > 0.0 {
                    (v.t / v.fade_in).min(1.0)
                } else {
                    (v.t / ATTACK).min(1.0)
                };
                v.t += dt;
                let level = level * rise;
                (
                    hermite(p.0, a.0, b.0, n.0, u) * level,
                    hermite(p.1, a.1, b.1, n.1, u) * level,
                )
            } else {
                if v.t >= v.length {
                    v.active = false;
                    continue;
                }
                let u = v.t / v.length;
                let hz = (v.from + (v.to - v.from) * u) * v.pitch;
                let step = (hz * dt).min(0.5);
                let raw = wave(v, step);
                v.phase = (v.phase + step).fract();
                let s = raw * level * (v.t / ATTACK).min(1.0) * (1.0 - u) * (1.0 - u);
                v.t += dt;
                (s, s)
            };
            let (sl, sr) = (sl * v.left, sr * v.right);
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
        (l + rl, r + rr)
    }

    /// The voices sounding or waiting to.
    pub fn voices(&self) -> usize {
        self.voices.iter().filter(|v| v.active).count()
    }

    /// The voices of `key` sounding.
    pub fn voices_of(&self, key: u32) -> usize {
        self.voices
            .iter()
            .filter(|v| v.active && v.key == key && key != 0)
            .count()
    }

    /// The voices parked to resume.
    pub fn parked(&self) -> usize {
        self.parked_len
    }

    /// A silent voice, or the one nearest its end; a looped clip last.
    fn free_voice(&self) -> usize {
        if let Some(i) = self.voices[..self.limit].iter().position(|v| !v.active) {
            return i;
        }
        let bank = &*self.bank;
        let progress = |v: &Voice| {
            if v.delay > 0.0 || v.looped {
                0.0
            } else if v.clip != NO_CLIP {
                let frames = bank.at(v.clip).map_or(1, |c| c.frames().max(1));
                (v.at / frames as f64) as f32
            } else {
                v.t / v.length
            }
        };
        (0..self.limit)
            .max_by(|&a, &b| progress(&self.voices[a]).total_cmp(&progress(&self.voices[b])))
            .unwrap_or(0)
    }
}

/// The curve through `a` at 0 and `b` at 1 at `u`, its slopes there those
/// from `p` before `a` to `b` and from `a` to `n` after `b`: a sampled
/// sound read between its samples, nearer the sound it was sampled from
/// than a straight line, a sine of eight samples a cycle eight times so.
#[inline]
fn hermite(p: f32, a: f32, b: f32, n: f32, u: f32) -> f32 {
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
            (v.noise as f32 / u32::MAX as f32) * 2.0 - 1.0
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

/// A smooth limit of `x` to `(-1, 1)`: linear near 0, a Padé `tanh` beyond.
fn soft_clip(x: f32) -> f32 {
    let x = x.clamp(-3.0, 3.0);
    x * (27.0 + x * x) / (27.0 + 9.0 * x * x)
}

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
        assert!((329..=331).contains(&rises(&out)), "{}", rises(&out));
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
}
