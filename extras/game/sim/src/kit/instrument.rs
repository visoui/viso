//! Instruments played by note: subtractive [`Patch`]es and [`SoundFont`]
//! presets on sixteen channels, through a chorus, a delay and a compressor,
//! on the mixer's music bus.
//!
//! An [`Ensemble`] holds a fixed pool of voices made once; a note on takes
//! a free voice, or the quietest released one, or the oldest; a note off
//! lets its voice release. A patch voice is two band-limited oscillators
//! mixed, a state-variable filter whose cutoff its own envelope and an LFO
//! move, and an amplitude envelope; a sound-font voice reads its sample at
//! the pitch the note asks, looped as the zone says, through the zone's
//! volume envelope, attenuation and pan. Nothing allocates and nothing locks
//! on the audio thread: what the channels play is chosen by [`Program`]
//! among the [`Instruments`] given when the mixer was set up.
//!
//! [`SoundFont`]: super::soundfont::SoundFont

use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::f32::consts::{PI, TAU};

use super::dynamics::{Compressor, Dynamics};
use super::soundfont::{SoundFont, Zone};

/// The channels an ensemble plays, as MIDI has.
pub const CHANNELS: usize = 16;
/// The voices an ensemble sounds at once.
pub const ENSEMBLE_VOICES: usize = 64;
/// The longest delay, in seconds.
pub const MAX_DELAY: f32 = 2.0;

/// An oscillator's shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    Sine,
    Triangle,
    /// Band-limited.
    Saw,
    /// Band-limited, of the oscillator's pulse width.
    Square,
    Noise,
}

/// One oscillator of a [`Patch`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Oscillator {
    pub shape: Shape,
    /// Its share of the voice, in `[0, 1]`; 0 is off.
    pub level: f32,
    /// Its pitch from the note's, in semitones and cents.
    pub semitones: f32,
    pub cents: f32,
    /// A square's high share of each cycle, in `(0, 1)`.
    pub pulse_width: f32,
}

impl Oscillator {
    /// A `shape` at the note's pitch and full level.
    pub const fn new(shape: Shape) -> Self {
        Oscillator {
            shape,
            level: 1.0,
            semitones: 0.0,
            cents: 0.0,
            pulse_width: 0.5,
        }
    }

    /// None: silent.
    pub const OFF: Oscillator = Oscillator {
        shape: Shape::Sine,
        level: 0.0,
        semitones: 0.0,
        cents: 0.0,
        pulse_width: 0.5,
    };
}

/// An attack, decay, sustain, release envelope: seconds, and the sustain's
/// level in `[0, 1]`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Envelope {
    pub attack: f32,
    pub decay: f32,
    pub sustain: f32,
    pub release: f32,
}

impl Envelope {
    pub const fn new(attack: f32, decay: f32, sustain: f32, release: f32) -> Self {
        Envelope {
            attack,
            decay,
            sustain,
            release,
        }
    }
}

/// What a filter passes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilterMode {
    LowPass,
    HighPass,
    BandPass,
}

/// A patch's filter: its cutoff and resonance, and how far its envelope
/// and the note's pitch move the cutoff.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Filter {
    pub mode: FilterMode,
    /// Hertz.
    pub cutoff: f32,
    /// In `[0, 1)`; near 1 rings.
    pub resonance: f32,
    /// Octaves the filter envelope at its peak raises the cutoff.
    pub envelope: f32,
    /// How much the cutoff follows the note: 1 keeps the same harmonics
    /// open at every pitch.
    pub key_track: f32,
}

/// A low-frequency oscillator, a sine, moving a voice's pitch and cutoff.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Lfo {
    /// Hertz.
    pub rate: f32,
    /// Vibrato depth, in cents.
    pub pitch: f32,
    /// Cutoff depth, in octaves.
    pub cutoff: f32,
}

/// A subtractive synthesizer voice's setting.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Patch {
    pub oscillators: [Oscillator; 2],
    pub amp: Envelope,
    pub filter: Filter,
    pub filter_envelope: Envelope,
    pub lfo: Lfo,
    /// The voice's level, in `[0, 1]`.
    pub gain: f32,
}

impl Patch {
    /// Two detuned saws through a slow, soft filter: a pad.
    pub const fn pad() -> Patch {
        Patch {
            oscillators: [
                Oscillator {
                    cents: -7.0,
                    ..Oscillator::new(Shape::Saw)
                },
                Oscillator {
                    cents: 7.0,
                    ..Oscillator::new(Shape::Saw)
                },
            ],
            amp: Envelope::new(0.6, 0.4, 0.8, 1.2),
            filter: Filter {
                mode: FilterMode::LowPass,
                cutoff: 900.0,
                resonance: 0.2,
                envelope: 1.5,
                key_track: 0.5,
            },
            filter_envelope: Envelope::new(0.8, 1.0, 0.4, 1.0),
            lfo: Lfo {
                rate: 5.0,
                pitch: 4.0,
                cutoff: 0.0,
            },
            gain: 0.35,
        }
    }

    /// A square an octave over a saw, bright and quick: a lead.
    pub const fn lead() -> Patch {
        Patch {
            oscillators: [
                Oscillator::new(Shape::Saw),
                Oscillator {
                    semitones: 12.0,
                    level: 0.5,
                    ..Oscillator::new(Shape::Square)
                },
            ],
            amp: Envelope::new(0.005, 0.2, 0.7, 0.15),
            filter: Filter {
                mode: FilterMode::LowPass,
                cutoff: 2400.0,
                resonance: 0.35,
                envelope: 1.0,
                key_track: 1.0,
            },
            filter_envelope: Envelope::new(0.002, 0.3, 0.3, 0.2),
            lfo: Lfo {
                rate: 5.5,
                pitch: 8.0,
                cutoff: 0.0,
            },
            gain: 0.3,
        }
    }

    /// A square and a sine an octave down through a resonant low pass: a
    /// bass.
    pub const fn bass() -> Patch {
        Patch {
            oscillators: [
                Oscillator {
                    pulse_width: 0.35,
                    ..Oscillator::new(Shape::Square)
                },
                Oscillator {
                    semitones: -12.0,
                    level: 0.6,
                    ..Oscillator::new(Shape::Sine)
                },
            ],
            amp: Envelope::new(0.003, 0.25, 0.6, 0.08),
            filter: Filter {
                mode: FilterMode::LowPass,
                cutoff: 300.0,
                resonance: 0.55,
                envelope: 2.5,
                key_track: 0.3,
            },
            filter_envelope: Envelope::new(0.001, 0.18, 0.0, 0.1),
            lfo: Lfo {
                rate: 0.0,
                pitch: 0.0,
                cutoff: 0.0,
            },
            gain: 0.4,
        }
    }

    /// A triangle that decays to nothing: a pluck.
    pub const fn pluck() -> Patch {
        Patch {
            oscillators: [Oscillator::new(Shape::Triangle), Oscillator::OFF],
            amp: Envelope::new(0.001, 0.6, 0.0, 0.2),
            filter: Filter {
                mode: FilterMode::LowPass,
                cutoff: 1800.0,
                resonance: 0.1,
                envelope: 1.5,
                key_track: 1.0,
            },
            filter_envelope: Envelope::new(0.001, 0.25, 0.0, 0.2),
            lfo: Lfo {
                rate: 0.0,
                pitch: 0.0,
                cutoff: 0.0,
            },
            gain: 0.45,
        }
    }
}

/// What a channel plays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Program {
    /// The patch of that index among the instruments'.
    Patch(u16),
    /// The preset `bank`:`preset` of the sound font of that index.
    Font { font: u16, bank: u16, preset: u16 },
}

/// The patches and sound fonts an ensemble's channels choose among, set
/// up off the audio thread.
#[derive(Debug, Default)]
pub struct Instruments {
    pub patches: Vec<Patch>,
    pub fonts: Vec<Arc<SoundFont>>,
}

/// A note to sound, stop, or change on a channel.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum NoteCue {
    /// `key` (MIDI number, 60 middle C) at `velocity` in `[0, 1]`; 0 is a
    /// note off.
    On {
        channel: u8,
        key: u8,
        velocity: f32,
    },
    Off {
        channel: u8,
        key: u8,
    },
    /// Every note of the channel released.
    AllOff {
        channel: u8,
    },
    /// The channel plays `program` from its next note.
    Program {
        channel: u8,
        program: Program,
    },
    /// The channel's level, in `[0, 1]`, and its pan, in `[-1, 1]`.
    Channel {
        channel: u8,
        volume: f32,
        pan: f32,
    },
    /// The channel's pitch bend, in semitones.
    Bend {
        channel: u8,
        semitones: f32,
    },
    /// The channel's held notes ring on after their note off while held.
    Sustain {
        channel: u8,
        held: bool,
    },
    /// The effects every channel passes.
    Effects(Effects),
}

/// A chorus: two taps of a short delay swept by sines, left and right in
/// opposite phase.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Chorus {
    /// Its share of the output, in `[0, 1]`; 0 is off.
    pub wet: f32,
    /// Hertz.
    pub rate: f32,
    /// Milliseconds the delay sweeps either side of its middle.
    pub depth: f32,
}

/// An echo: the signal again after `time`, fed back at `feedback`, and
/// crossing sides each repeat when `ping_pong`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Delay {
    pub wet: f32,
    /// Seconds, at most [`MAX_DELAY`].
    pub time: f32,
    /// In `[0, 0.95]`.
    pub feedback: f32,
    pub ping_pong: bool,
}

/// The effects an ensemble passes, in this order.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Effects {
    pub chorus: Chorus,
    pub delay: Delay,
    /// The compressor last; `None` passes.
    pub compressor: Option<Dynamics>,
}

impl Default for Effects {
    fn default() -> Self {
        Effects {
            chorus: Chorus {
                wet: 0.0,
                rate: 0.8,
                depth: 3.0,
            },
            delay: Delay {
                wet: 0.0,
                time: 0.375,
                feedback: 0.35,
                ping_pong: true,
            },
            compressor: None,
        }
    }
}

/// Where an envelope is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    Attack,
    Decay,
    Sustain,
    Release,
    Done,
}

/// An envelope's run.
#[derive(Debug, Clone, Copy)]
struct Run {
    stage: Stage,
    level: f32,
    /// The level the release starts from.
    from: f32,
    t: f32,
}

impl Run {
    const IDLE: Run = Run {
        stage: Stage::Done,
        level: 0.0,
        from: 0.0,
        t: 0.0,
    };

    fn start() -> Run {
        Run {
            stage: Stage::Attack,
            level: 0.0,
            from: 0.0,
            t: 0.0,
        }
    }

    fn release(&mut self) {
        if self.stage != Stage::Done && self.stage != Stage::Release {
            self.from = self.level;
            self.stage = Stage::Release;
            self.t = 0.0;
        }
    }

    /// The level after `dt` seconds of `e`.
    fn next(&mut self, e: &Envelope, dt: f32) -> f32 {
        self.t += dt;
        match self.stage {
            Stage::Attack => {
                self.level = if e.attack > 0.0 {
                    (self.t / e.attack).min(1.0)
                } else {
                    1.0
                };
                if self.level >= 1.0 {
                    self.stage = Stage::Decay;
                    self.t = 0.0;
                }
            }
            Stage::Decay => {
                let u = if e.decay > 0.0 {
                    (self.t / e.decay).min(1.0)
                } else {
                    1.0
                };
                // Exponential-like: the square of what is left.
                let left = (1.0 - u) * (1.0 - u);
                self.level = e.sustain + (1.0 - e.sustain) * left;
                if u >= 1.0 {
                    self.stage = Stage::Sustain;
                }
            }
            Stage::Sustain => self.level = e.sustain,
            Stage::Release => {
                let u = if e.release > 0.0 {
                    (self.t / e.release).min(1.0)
                } else {
                    1.0
                };
                self.level = self.from * (1.0 - u) * (1.0 - u);
                if u >= 1.0 {
                    self.stage = Stage::Done;
                    self.level = 0.0;
                }
            }
            Stage::Done => self.level = 0.0,
        }
        self.level
    }
}

/// A state-variable filter (the trapezoidal form): stable however fast
/// its cutoff moves.
#[derive(Debug, Clone, Copy, Default)]
struct Svf {
    ic1: f32,
    ic2: f32,
}

impl Svf {
    fn next(&mut self, x: f32, mode: FilterMode, cutoff: f32, resonance: f32, rate: f32) -> f32 {
        let fc = cutoff.clamp(20.0, rate * 0.45);
        let g = (PI * fc / rate).tan();
        let k = 2.0 - 2.0 * resonance.clamp(0.0, 0.98);
        let a1 = 1.0 / (1.0 + g * (g + k));
        let a2 = g * a1;
        let a3 = g * a2;
        let v3 = x - self.ic2;
        let v1 = a1 * self.ic1 + a2 * v3;
        let v2 = self.ic2 + a2 * self.ic1 + a3 * v3;
        self.ic1 = 2.0 * v1 - self.ic1;
        self.ic2 = 2.0 * v2 - self.ic2;
        match mode {
            FilterMode::LowPass => v2,
            FilterMode::BandPass => v1,
            FilterMode::HighPass => x - k * v1 - v2,
        }
    }
}

/// The PolyBLEP residual at phase `t` for a step of `dt` a sample.
fn blep(t: f32, dt: f32) -> f32 {
    if t < dt {
        let t = t / dt;
        t + t - t * t - 1.0
    } else if t > 1.0 - dt {
        let t = (t - 1.0) / dt;
        t * t + t + t + 1.0
    } else {
        0.0
    }
}

/// What a voice reads its sound from.
#[derive(Debug, Clone, Copy)]
enum Source {
    Patch(Patch),
    /// A sound font's zone: the font's index among the instruments, and
    /// where in its sample the voice is, in frames.
    Font {
        font: u16,
        zone: Zone,
        at: f64,
    },
}

#[derive(Debug, Clone, Copy)]
struct Voice {
    active: bool,
    channel: u8,
    key: u8,
    velocity: f32,
    /// Released by its note off while the channel's pedal held it.
    held: bool,
    source: Source,
    /// Hertz of the note before bend.
    pitch: f32,
    phases: [f32; 2],
    amp: Run,
    filter_env: Run,
    svf: Svf,
    lfo: f32,
    noise: u32,
    /// The order it started in, to take the oldest.
    born: u64,
}

impl Voice {
    const IDLE: Voice = Voice {
        active: false,
        channel: 0,
        key: 0,
        velocity: 0.0,
        held: false,
        source: Source::Patch(Patch::pluck()),
        pitch: 0.0,
        phases: [0.0; 2],
        amp: Run::IDLE,
        filter_env: Run::IDLE,
        svf: Svf { ic1: 0.0, ic2: 0.0 },
        lfo: 0.0,
        noise: 0x1234_5678,
        born: 0,
    };

    fn releasing(&self) -> bool {
        self.amp.stage == Stage::Release
    }
}

#[derive(Debug, Clone, Copy)]
struct Channel {
    program: Program,
    volume: f32,
    pan: f32,
    bend: f32,
    sustain: bool,
}

/// The note's frequency for MIDI key `key`.
pub fn key_hz(key: f32) -> f32 {
    440.0 * ((key - 69.0) / 12.0).exp2()
}

/// Sixteen channels of instruments and their effects. See the
/// [module docs](self).
pub struct Ensemble {
    rate: f32,
    instruments: Arc<Instruments>,
    channels: [Channel; CHANNELS],
    voices: Box<[Voice; ENSEMBLE_VOICES]>,
    born: u64,
    effects: Effects,
    chorus_buf: Box<[[f32; 2]]>,
    chorus_at: usize,
    chorus_phase: f32,
    delay_buf: Box<[[f32; 2]]>,
    delay_at: usize,
    compressor: Option<Compressor>,
}

impl core::fmt::Debug for Ensemble {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Ensemble")
            .field("rate", &self.rate)
            .field("sounding", &self.sounding())
            .field("effects", &self.effects)
            .finish_non_exhaustive()
    }
}

impl Ensemble {
    /// A silent ensemble at `rate` hertz, every channel on `Patch(0)` (or
    /// a pluck while there is none).
    pub fn new(rate: f32) -> Ensemble {
        let channel = Channel {
            program: Program::Patch(0),
            volume: 1.0,
            pan: 0.0,
            bend: 0.0,
            sustain: false,
        };
        let chorus = ((0.05 * rate) as usize).max(2);
        let delay = ((MAX_DELAY * rate) as usize + 2).max(2);
        Ensemble {
            rate,
            instruments: Arc::new(Instruments::default()),
            channels: [channel; CHANNELS],
            voices: Box::new([Voice::IDLE; ENSEMBLE_VOICES]),
            born: 0,
            effects: Effects::default(),
            chorus_buf: alloc::vec![[0.0; 2]; chorus].into_boxed_slice(),
            chorus_at: 0,
            chorus_phase: 0.0,
            delay_buf: alloc::vec![[0.0; 2]; delay].into_boxed_slice(),
            delay_at: 0,
            compressor: None,
        }
    }

    /// Plays from `instruments` from now on: off the audio thread, or
    /// swapped in whole on it.
    pub fn set_instruments(&mut self, instruments: Arc<Instruments>) {
        self.instruments = instruments;
    }

    /// Whether any voice sounds, or an effect rings on.
    pub fn playing(&self) -> bool {
        self.voices.iter().any(|v| v.active)
            || (self.effects.delay.wet > 0.0 && self.effects.delay.feedback > 0.0)
    }

    /// The voices sounding now.
    pub fn sounding(&self) -> usize {
        self.voices.iter().filter(|v| v.active).count()
    }

    pub fn apply(&mut self, cue: &NoteCue) {
        let ch = |c: u8| usize::from(c) % CHANNELS;
        match *cue {
            NoteCue::On {
                channel,
                key,
                velocity,
            } if velocity > 0.0 => self.note_on(ch(channel), key, velocity.min(1.0)),
            NoteCue::On { channel, key, .. } | NoteCue::Off { channel, key } => {
                self.note_off(ch(channel), key)
            }
            NoteCue::AllOff { channel } => {
                let c = ch(channel) as u8;
                for v in self
                    .voices
                    .iter_mut()
                    .filter(|v| v.active && v.channel == c)
                {
                    v.held = false;
                    v.amp.release();
                    v.filter_env.release();
                }
            }
            NoteCue::Program { channel, program } => self.channels[ch(channel)].program = program,
            NoteCue::Channel {
                channel,
                volume,
                pan,
            } => {
                let c = &mut self.channels[ch(channel)];
                c.volume = volume.clamp(0.0, 1.0);
                c.pan = pan.clamp(-1.0, 1.0);
            }
            NoteCue::Bend { channel, semitones } => {
                self.channels[ch(channel)].bend = semitones.clamp(-24.0, 24.0)
            }
            NoteCue::Sustain { channel, held } => {
                let c = ch(channel);
                self.channels[c].sustain = held;
                if !held {
                    for v in self
                        .voices
                        .iter_mut()
                        .filter(|v| v.active && v.held && usize::from(v.channel) == c)
                    {
                        v.held = false;
                        v.amp.release();
                        v.filter_env.release();
                    }
                }
            }
            NoteCue::Effects(e) => self.set_effects(e),
        }
    }

    fn set_effects(&mut self, e: Effects) {
        if e.compressor != self.effects.compressor {
            self.compressor = e.compressor.map(|d| Compressor::new(&d, self.rate));
        }
        let mut e = e;
        e.delay.time = e.delay.time.clamp(0.001, MAX_DELAY);
        e.delay.feedback = e.delay.feedback.clamp(0.0, 0.95);
        self.effects = e;
    }

    /// A voice to take: a free one, else the quietest releasing, else the
    /// oldest.
    fn free_voice(&self) -> usize {
        if let Some(i) = self.voices.iter().position(|v| !v.active) {
            return i;
        }
        let quietest = self
            .voices
            .iter()
            .enumerate()
            .filter(|(_, v)| v.releasing())
            .min_by(|a, b| a.1.amp.level.total_cmp(&b.1.amp.level))
            .map(|(i, _)| i);
        quietest.unwrap_or_else(|| {
            self.voices
                .iter()
                .enumerate()
                .min_by_key(|(_, v)| v.born)
                .map_or(0, |(i, _)| i)
        })
    }

    fn note_on(&mut self, channel: usize, key: u8, velocity: f32) {
        let source = match self.channels[channel].program {
            Program::Patch(i) => Source::Patch(
                self.instruments
                    .patches
                    .get(usize::from(i))
                    .copied()
                    .unwrap_or(Patch::pluck()),
            ),
            Program::Font { font, bank, preset } => {
                let Some(sf) = self.instruments.fonts.get(usize::from(font)) else {
                    return;
                };
                // A preset may layer several zones: each takes a voice.
                let vel = (velocity * 127.0).round() as u8;
                let mut zones = [None; 4];
                for (slot, zone) in zones.iter_mut().zip(sf.zones(bank, preset, key, vel)) {
                    *slot = Some(zone);
                }
                for zone in zones.into_iter().flatten() {
                    self.start(
                        channel,
                        key,
                        velocity,
                        Source::Font {
                            font,
                            zone,
                            at: f64::from(zone.start),
                        },
                    );
                }
                return;
            }
        };
        self.start(channel, key, velocity, source);
    }

    fn start(&mut self, channel: usize, key: u8, velocity: f32, source: Source) {
        let i = self.free_voice();
        self.born += 1;
        let seed = (self.born as u32).wrapping_mul(0x9E37_79B9) | 1;
        self.voices[i] = Voice {
            active: true,
            channel: channel as u8,
            key,
            velocity,
            held: false,
            source,
            pitch: key_hz(f32::from(key)),
            phases: [0.0; 2],
            amp: Run::start(),
            filter_env: Run::start(),
            svf: Svf::default(),
            lfo: 0.0,
            noise: seed,
            born: self.born,
        };
    }

    fn note_off(&mut self, channel: usize, key: u8) {
        let sustain = self.channels[channel].sustain;
        for v in self
            .voices
            .iter_mut()
            .filter(|v| v.active && usize::from(v.channel) == channel && v.key == key)
        {
            if v.releasing() {
                continue;
            }
            if sustain {
                v.held = true;
            } else {
                v.amp.release();
                v.filter_env.release();
            }
        }
    }

    /// Adds the next `left.len()` frames into `left` and `right`.
    pub fn render(&mut self, left: &mut [f32], right: &mut [f32]) {
        let n = left.len().min(right.len());
        let dt = 1.0 / self.rate;
        let instruments = Arc::clone(&self.instruments);
        for f in 0..n {
            let (mut l, mut r) = (0.0f32, 0.0f32);
            for v in self.voices.iter_mut().filter(|v| v.active) {
                let c = self.channels[usize::from(v.channel)];
                let bend = (c.bend / 12.0).exp2();
                let (x, pan, done) = match v.source {
                    Source::Patch(p) => patch_sample(v, &p, bend, self.rate, dt),
                    Source::Font {
                        font,
                        ref mut zone,
                        ref mut at,
                    } => match instruments.fonts.get(usize::from(font)) {
                        Some(sf) => {
                            font_sample(sf, zone, at, v.key, &mut v.amp, bend, self.rate, dt)
                        }
                        None => (0.0, 0.0, true),
                    },
                };
                if done {
                    v.active = false;
                    continue;
                }
                let x = x * v.velocity * c.volume;
                let p = (pan + c.pan).clamp(-1.0, 1.0);
                let angle = (p + 1.0) * PI * 0.25;
                l += x * angle.cos();
                r += x * angle.sin();
            }
            let (l, r) = self.effect(l, r);
            left[f] += l;
            right[f] += r;
        }
    }

    /// One frame through the chorus, the delay and the compressor.
    fn effect(&mut self, l: f32, r: f32) -> (f32, f32) {
        let e = self.effects;
        let (mut l, mut r) = (l, r);
        if e.chorus.wet > 0.0 {
            let len = self.chorus_buf.len();
            self.chorus_buf[self.chorus_at] = [l, r];
            self.chorus_phase = (self.chorus_phase + e.chorus.rate / self.rate).fract();
            let middle = 0.012 * self.rate;
            let depth = (e.chorus.depth * 0.001 * self.rate).min(middle - 1.0);
            let tap = |phase: f32, side: usize, buf: &[[f32; 2]], at: usize| {
                let d = middle + depth * (phase * TAU).sin();
                let back = d.floor() as usize;
                let u = d - back as f32;
                let a = buf[(at + len - back % len) % len][side];
                let b = buf[(at + len - (back + 1) % len) % len][side];
                a + (b - a) * u
            };
            let wl = tap(self.chorus_phase, 0, &self.chorus_buf, self.chorus_at);
            let wr = tap(self.chorus_phase + 0.5, 1, &self.chorus_buf, self.chorus_at);
            self.chorus_at = (self.chorus_at + 1) % len;
            l += (wl - l) * e.chorus.wet;
            r += (wr - r) * e.chorus.wet;
        }
        if e.delay.wet > 0.0 {
            let len = self.delay_buf.len();
            let back = ((e.delay.time * self.rate) as usize).clamp(1, len - 1);
            let [dl, dr] = self.delay_buf[(self.delay_at + len - back) % len];
            let fb = e.delay.feedback;
            self.delay_buf[self.delay_at] = if e.delay.ping_pong {
                [(l + r) * 0.5 + dr * fb, dl * fb]
            } else {
                [l + dl * fb, r + dr * fb]
            };
            self.delay_at = (self.delay_at + 1) % len;
            l += dl * e.delay.wet;
            r += dr * e.delay.wet;
        }
        if let Some(c) = &mut self.compressor {
            (l, r) = c.next(l, r);
        }
        (l, r)
    }
}

/// A patch voice's next sample and pan, and whether it has ended.
fn patch_sample(v: &mut Voice, p: &Patch, bend: f32, rate: f32, dt: f32) -> (f32, f32, bool) {
    let amp = v.amp.next(&p.amp, dt);
    if v.amp.stage == Stage::Done {
        return (0.0, 0.0, true);
    }
    let fenv = v.filter_env.next(&p.filter_envelope, dt);
    v.lfo = (v.lfo + p.lfo.rate * dt).fract();
    let wobble = (v.lfo * TAU).sin();
    let vibrato = (p.lfo.pitch * wobble / 1200.0).exp2();
    let mut x = 0.0;
    for (o, phase) in p.oscillators.iter().zip(v.phases.iter_mut()) {
        if o.level <= 0.0 {
            continue;
        }
        let hz = v.pitch * bend * vibrato * ((o.semitones + o.cents / 100.0) / 12.0).exp2();
        let step = (hz / rate).min(0.5);
        let t = *phase;
        let s = match o.shape {
            Shape::Sine => (t * TAU).sin(),
            Shape::Triangle => 1.0 - 4.0 * (t - 0.5).abs(),
            Shape::Saw => 2.0 * t - 1.0 - blep(t, step),
            Shape::Square => {
                let w = o.pulse_width.clamp(0.05, 0.95);
                let mut s = if t < w { 1.0 } else { -1.0 };
                s += blep(t, step);
                s -= blep((t + 1.0 - w).fract(), step);
                s
            }
            Shape::Noise => {
                v.noise ^= v.noise << 13;
                v.noise ^= v.noise >> 17;
                v.noise ^= v.noise << 5;
                (v.noise as f32 / u32::MAX as f32) * 2.0 - 1.0
            }
        };
        *phase = (t + step).fract();
        x += s * o.level;
    }
    let f = &p.filter;
    let track = ((v.pitch / 261.63).log2() * f.key_track).exp2();
    let cutoff = f.cutoff * track * (f.envelope * fenv + p.lfo.cutoff * wobble).exp2();
    let y = v.svf.next(x, f.mode, cutoff, f.resonance, rate);
    (y * amp * p.gain, 0.0, false)
}

/// A sound-font voice's next sample and pan, and whether it has ended.
#[allow(clippy::too_many_arguments)]
fn font_sample(
    sf: &SoundFont,
    zone: &mut Zone,
    at: &mut f64,
    key: u8,
    amp: &mut Run,
    bend: f32,
    rate: f32,
    dt: f32,
) -> (f32, f32, bool) {
    let level = amp.next(&zone.envelope, dt);
    if amp.stage == Stage::Done {
        return (0.0, 0.0, true);
    }
    let samples = sf.samples();
    let Some(x) = zone.read(samples, *at) else {
        return (0.0, 0.0, true);
    };
    let ratio = zone.ratio(key, rate) * f64::from(bend);
    *at += ratio;
    if zone.looping(amp.stage == Stage::Release) && *at >= f64::from(zone.loop_end) {
        let len = f64::from(zone.loop_end - zone.loop_start).max(1.0);
        *at -= len;
    }
    (x * level * zone.gain, zone.pan, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn peak(e: &mut Ensemble, frames: usize) -> f32 {
        let mut l = alloc::vec![0.0; frames];
        let mut r = alloc::vec![0.0; frames];
        e.render(&mut l, &mut r);
        l.iter().chain(&r).fold(0.0f32, |m, x| m.max(x.abs()))
    }

    #[test]
    fn a_note_sounds_until_released_then_fades_to_silence() {
        let mut e = Ensemble::new(48000.0);
        e.set_instruments(Arc::new(Instruments {
            patches: alloc::vec![Patch::lead()],
            fonts: Vec::new(),
        }));
        e.apply(&NoteCue::On {
            channel: 0,
            key: 60,
            velocity: 1.0,
        });
        assert!(peak(&mut e, 4800) > 0.05, "a held note sounds");
        assert_eq!(e.sounding(), 1);
        e.apply(&NoteCue::Off {
            channel: 0,
            key: 60,
        });
        peak(&mut e, 48000);
        assert_eq!(e.sounding(), 0, "the release ends the voice");
        assert!(peak(&mut e, 480) < 1e-6);
    }

    #[test]
    fn the_sustain_pedal_holds_a_released_note() {
        let mut e = Ensemble::new(48000.0);
        e.apply(&NoteCue::Sustain {
            channel: 1,
            held: true,
        });
        e.apply(&NoteCue::Program {
            channel: 1,
            program: Program::Patch(7),
        });
        e.apply(&NoteCue::On {
            channel: 1,
            key: 64,
            velocity: 0.8,
        });
        e.apply(&NoteCue::Off {
            channel: 1,
            key: 64,
        });
        peak(&mut e, 4800);
        assert_eq!(e.sounding(), 1, "held by the pedal");
        e.apply(&NoteCue::Sustain {
            channel: 1,
            held: false,
        });
        peak(&mut e, 48000);
        assert_eq!(e.sounding(), 0);
    }

    #[test]
    fn a_full_pool_takes_the_oldest_voice() {
        let mut e = Ensemble::new(48000.0);
        for k in 0..(ENSEMBLE_VOICES as u8 + 4) {
            e.apply(&NoteCue::On {
                channel: 0,
                key: 20 + k,
                velocity: 0.5,
            });
        }
        assert_eq!(e.sounding(), ENSEMBLE_VOICES);
        assert!(!e.voices.iter().any(|v| v.key == 20), "the first went");
    }

    #[test]
    fn a_low_pass_quiets_highs_more_than_lows() {
        let rate = 48000.0;
        let tone = |hz: f32| {
            let mut f = Svf::default();
            let mut energy = 0.0;
            for i in 0..4800 {
                let x = (i as f32 * hz / rate * TAU).sin();
                let y = f.next(x, FilterMode::LowPass, 500.0, 0.0, rate);
                if i > 2400 {
                    energy += y * y;
                }
            }
            energy
        };
        assert!(tone(100.0) > tone(5000.0) * 20.0);
    }

    #[test]
    fn the_delay_echoes_after_its_time() {
        let mut e = Ensemble::new(1000.0);
        let fx = Effects {
            delay: Delay {
                wet: 1.0,
                time: 0.1,
                feedback: 0.0,
                ping_pong: false,
            },
            ..Effects::default()
        };
        e.apply(&NoteCue::Effects(fx));
        let mut out = [(0.0, 0.0); 200];
        for (i, o) in out.iter_mut().enumerate() {
            *o = e.effect(if i == 0 { 1.0 } else { 0.0 }, 0.0);
        }
        assert_eq!(out[0].0, 1.0);
        assert!(out[100].0 > 0.99, "the echo lands 100 frames later");
        assert!(out[50].0.abs() < 1e-6);
    }
}
