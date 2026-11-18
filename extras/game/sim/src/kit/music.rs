//! Adaptive music: a [`Score`] of sections, each a set of stems — clips of
//! the bank laid in parallel and started together — played on the music
//! bus by the mixer's [`MusicPlayer`].
//!
//! The score's clock is its frames: a beat lasts `60 / bpm` seconds, a bar
//! `beats_per_bar` beats, a section a whole number of bars. The game moves
//! the music with [`MusicCue`]s: `Goto` changes section at the next beat, bar
//! or section end ([`Quantize`]), so a change always lands in time; a section
//! that ends goes on as its [`Next`] says. `Intensity` layers the stems: each
//! comes in as the intensity crosses its `enter` and is full by its `full`,
//! so one parameter thickens the arrangement. `Fade` glides the whole score
//! to a gain (`fade_to`), `Stop` fades it out and ends it. Every beat, bar,
//! section start and marker the score passes comes back as a
//! [`MusicEvent`] stamped with the frame it fell on, through a queue the
//! audio thread never blocks on.
//!
//! The [`Conductor`] is that clock alone, so a test (or a server without an
//! audio device) drives it frame by frame and sees the same events at the
//! same frames as a device would: the music is deterministic under a
//! virtual clock.

use alloc::vec::Vec;

use super::clip::{ClipBank, Cursor};
use crate::audio::RealtimeSender;

/// The most stems a section has; more are not played.
pub const MAX_STEMS: usize = 8;

/// When a change of section takes effect.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Quantize {
    /// At once.
    Now,
    /// At the next beat.
    Beat,
    /// At the next bar.
    Bar,
    /// When the section ends.
    End,
}

/// What follows a section that plays to its end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Next {
    /// It plays again.
    Loop,
    /// The section of that index.
    Goto(u16),
    /// The music ends.
    End,
}

/// A clip of the bank a section plays, from its start, and the intensity
/// it comes in at.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Stem {
    /// The resource id of its clip in the bank.
    pub clip: u64,
    /// Its own gain, in `[0, 1]`.
    pub gain: f32,
    /// The intensity it starts to sound at, and the one it is full at.
    pub enter: f32,
    pub full: f32,
}

impl Stem {
    /// Clip `clip`, always sounding.
    pub const fn new(clip: u64) -> Stem {
        Stem {
            clip,
            gain: 1.0,
            enter: 0.0,
            full: 0.0,
        }
    }

    /// Its share at intensity `level`, smoothly from `enter` to `full`.
    pub fn layer(&self, level: f32) -> f32 {
        let span = self.full - self.enter;
        let t = if span > 1.0e-6 {
            ((level - self.enter) / span).clamp(0.0, 1.0)
        } else if level >= self.enter {
            1.0
        } else {
            0.0
        };
        t * t * (3.0 - 2.0 * t) * self.gain.clamp(0.0, 1.0)
    }
}

/// A marker in a section: `id` comes back as a [`MusicEvent::Cue`] when
/// the section reaches `beat`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Marker {
    pub beat: u32,
    pub id: u32,
}

/// A stretch of the score.
#[derive(Debug, Clone, PartialEq)]
pub struct Section {
    pub bars: u32,
    pub stems: Vec<Stem>,
    pub markers: Vec<Marker>,
    pub next: Next,
}

impl Section {
    /// `bars` bars of `stems`, looping.
    pub fn new(bars: u32, stems: Vec<Stem>) -> Section {
        Section {
            bars,
            stems,
            markers: Vec::new(),
            next: Next::Loop,
        }
    }
}

/// A piece of music in sections.
#[derive(Debug, Clone, PartialEq)]
pub struct Score {
    pub bpm: f32,
    pub beats_per_bar: u32,
    pub sections: Vec<Section>,
    /// Seconds the stems of a section left fade out over.
    pub crossfade: f32,
}

impl Score {
    /// A score at `bpm` in four.
    pub fn new(bpm: f32, sections: Vec<Section>) -> Score {
        Score {
            bpm,
            beats_per_bar: 4,
            sections,
            crossfade: 0.01,
        }
    }
}

/// A change to the music.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum MusicCue {
    /// Plays the bank's score `score` from section `section`, rising from
    /// silence over `fade` seconds, in place of what plays.
    Play { score: u64, section: u16, fade: f32 },
    /// Goes to section `section` at `at`.
    Goto { section: u16, at: Quantize },
    /// Glides the intensity to `level`, in `[0, 1]`, over `seconds`.
    Intensity { level: f32, seconds: f32 },
    /// Glides the music's gain to `gain`, in `[0, 1]`, over `seconds`.
    Fade { gain: f32, seconds: f32 },
    /// Fades the music out over `seconds` and ends it.
    Stop { seconds: f32 },
}

/// Something the music did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MusicEvent {
    /// A section started.
    Section { section: u16 },
    /// A bar of the section started, from 0.
    Bar { section: u16, bar: u32 },
    /// A beat started: its bar in the section and its beat in the bar.
    Beat { section: u16, bar: u32, beat: u32 },
    /// A marker's beat came.
    Cue { section: u16, id: u32 },
    /// The music ended.
    Ended,
}

/// A [`MusicEvent`] and the mixer frame it fell on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timed {
    pub frame: u64,
    pub event: MusicEvent,
}

/// The score's clock: where it is in its section, and the change waiting
/// for its moment.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Conductor {
    rate: f64,
    section: u16,
    /// Frames since the section began, and the beat of it next to start.
    at: u64,
    beat: u32,
    pending: Option<(u16, Quantize)>,
    ended: bool,
    /// Whether its first section's start was told.
    told: bool,
}

impl Conductor {
    /// At the start of section `section`, at `rate` frames a second.
    pub fn new(rate: f32, section: u16) -> Conductor {
        Conductor {
            rate: f64::from(rate.max(1.0)),
            section,
            at: 0,
            beat: 0,
            pending: None,
            ended: false,
            told: false,
        }
    }

    pub fn section(&self) -> u16 {
        self.section
    }

    /// Frames since the section began.
    pub fn frame(&self) -> u64 {
        self.at
    }

    pub fn ended(&self) -> bool {
        self.ended
    }

    /// Goes to `section` at `at`; a later call replaces it.
    pub fn goto(&mut self, section: u16, at: Quantize) {
        self.pending = Some((section, at));
    }

    /// The frame of the section beat `beat` starts at.
    fn beat_frame(&self, score: &Score, beat: u32) -> u64 {
        let bpm = if score.bpm.is_finite() {
            score.bpm.clamp(1.0, 1000.0)
        } else {
            120.0
        };
        let per_beat = (60.0 / f64::from(bpm) * self.rate).max(1.0);
        (f64::from(beat) * per_beat).round() as u64
    }

    /// The beats of the section, at least one.
    fn beats(score: &Score, section: u16) -> u32 {
        score.sections.get(usize::from(section)).map_or(1, |s| {
            s.bars.max(1).saturating_mul(score.beats_per_bar.max(1))
        })
    }

    /// Frames from now to the next beat's start, at most `frames`; 0 when
    /// one starts now.
    pub fn until_beat(&self, score: &Score, frames: u64) -> u64 {
        if self.ended {
            return frames;
        }
        if matches!(self.pending, Some((_, Quantize::Now))) {
            return 0;
        }
        self.beat_frame(score, self.beat)
            .saturating_sub(self.at)
            .min(frames)
    }

    /// Moves `frames` on, no beat's start among them but the first.
    pub fn run(&mut self, frames: u64) {
        if !self.ended {
            self.at += frames;
        }
    }

    /// The beat starting now, or the change asked `Now`: its events
    /// through `emit`, a change of section first when its moment came.
    /// Whether the section changed (or began again).
    pub fn on_beat(&mut self, score: &Score, mut emit: impl FnMut(MusicEvent)) -> bool {
        if self.ended {
            return false;
        }
        let beats = Self::beats(score, self.section);
        let per_bar = score.beats_per_bar.max(1);
        let end = self.beat >= beats;
        let due = match self.pending {
            Some((_, Quantize::Now)) => true,
            Some((_, Quantize::Beat)) => self.beat > 0 || end,
            Some((_, Quantize::Bar)) => (self.beat > 0 && self.beat.is_multiple_of(per_bar)) || end,
            Some((_, Quantize::End)) | None => end,
        };
        let mut changed = false;
        if !self.told {
            self.told = true;
            if !due {
                emit(MusicEvent::Section {
                    section: self.section,
                });
            }
        }
        if due {
            let next = match self.pending.take() {
                Some((section, _)) => Some(section),
                None => match score
                    .sections
                    .get(usize::from(self.section))
                    .map(|s| s.next)
                {
                    Some(Next::Loop) => Some(self.section),
                    Some(Next::Goto(section)) => Some(section),
                    Some(Next::End) | None => None,
                },
            };
            match next.filter(|&s| usize::from(s) < score.sections.len()) {
                Some(section) => {
                    self.section = section;
                    self.at = 0;
                    self.beat = 0;
                    changed = true;
                    emit(MusicEvent::Section { section });
                }
                None => {
                    self.ended = true;
                    emit(MusicEvent::Ended);
                    return false;
                }
            }
        }
        if self.at >= self.beat_frame(score, self.beat) {
            let (section, beat) = (self.section, self.beat);
            let (bar, in_bar) = (beat / per_bar, beat % per_bar);
            if in_bar == 0 {
                emit(MusicEvent::Bar { section, bar });
            }
            emit(MusicEvent::Beat {
                section,
                bar,
                beat: in_bar,
            });
            if let Some(s) = score.sections.get(usize::from(section)) {
                for m in s.markers.iter().filter(|m| m.beat == beat) {
                    emit(MusicEvent::Cue { section, id: m.id });
                }
            }
            self.beat += 1;
        }
        changed
    }
}

/// A stem sounding: its clip's index in the bank, where it reads it, and
/// its gain and what that glides to.
#[derive(Debug, Clone, Copy)]
struct StemVoice {
    clip: u32,
    cursor: Cursor,
    /// Mixer frames it has played.
    played: u64,
    /// The clip frames a mixer frame moves.
    step: f64,
    gain: f32,
    /// What it glides to while it plays, and the gain lost a frame once it
    /// was left.
    stem: Stem,
    leaving: f32,
    active: bool,
}

const SILENT_STEM: StemVoice = StemVoice {
    clip: u32::MAX,
    cursor: Cursor::START,
    played: 0,
    step: 1.0,
    gain: 0.0,
    stem: Stem::new(0),
    leaving: 0.0,
    active: false,
};

/// The music the mixer plays: a score of the bank, its stems and its
/// fades.
#[derive(Debug)]
pub struct MusicPlayer {
    rate: f32,
    score: Option<u64>,
    conductor: Conductor,
    /// The stems of the section, then those of the one left fading out.
    stems: [StemVoice; 2 * MAX_STEMS],
    /// The intensity, its target and its step a frame.
    level: f32,
    to_level: f32,
    level_step: f32,
    /// The music's gain, its target and its step a frame; ends at 0 when
    /// stopping.
    gain: f32,
    to_gain: f32,
    gain_step: f32,
    stopping: bool,
    /// Whether the end was told, and the section's stems started.
    told: bool,
    begun: bool,
    /// The mixer frame of the next frame rendered.
    clock: u64,
    events: Option<RealtimeSender<Timed>>,
    dropped: u64,
}

impl MusicPlayer {
    /// Silent, at `rate` hertz.
    pub fn new(rate: f32) -> MusicPlayer {
        MusicPlayer {
            rate,
            score: None,
            conductor: Conductor::new(rate, 0),
            stems: [SILENT_STEM; 2 * MAX_STEMS],
            level: 0.0,
            to_level: 0.0,
            level_step: 0.0,
            gain: 0.0,
            to_gain: 0.0,
            gain_step: 0.0,
            stopping: false,
            told: false,
            begun: false,
            clock: 0,
            events: None,
            dropped: 0,
        }
    }

    /// Sends what the music does through `events` from now on.
    pub fn set_events(&mut self, events: RealtimeSender<Timed>) {
        self.events = Some(events);
    }

    /// The events the full queue dropped.
    pub fn dropped(&self) -> u64 {
        self.dropped
    }

    /// Whether a score plays.
    pub fn playing(&self) -> bool {
        self.score.is_some()
    }

    /// Where the music is: its section and the frames into it.
    pub fn position(&self) -> Option<(u16, u64)> {
        self.score
            .map(|_| (self.conductor.section(), self.conductor.frame()))
    }

    /// The intensity now.
    pub fn intensity(&self) -> f32 {
        self.level
    }

    /// Lets go of the decoders its stems hold in `bank`, which is going.
    pub fn release(&mut self, bank: &ClipBank) {
        for s in &mut self.stems {
            if let Some(clip) = bank.at(s.clip) {
                clip.release(&mut s.cursor);
            }
            s.active = false;
        }
    }

    /// Lets go of what its stems hold of `old`, a bank going, to start them
    /// again in the next one where they are.
    pub fn rebind(&mut self, old: &ClipBank) {
        self.release(old);
        self.begun = false;
    }

    /// Takes `cue`.
    pub fn apply(&mut self, cue: &MusicCue, bank: &ClipBank) {
        // The step a frame that covers `distance` in `seconds`.
        let glide = |distance: f32, seconds: f32, rate: f32| {
            let frames = if seconds.is_finite() {
                seconds.clamp(0.0, 60.0) * rate
            } else {
                0.0
            };
            (distance.abs() / frames.max(1.0)).max(1.0e-7)
        };
        match *cue {
            MusicCue::Play {
                score,
                section,
                fade,
            } => {
                if bank.score(score).is_none() {
                    return;
                }
                self.release(bank);
                self.score = Some(score);
                self.conductor = Conductor::new(self.rate, section);
                self.stopping = false;
                self.told = false;
                self.begun = false;
                self.gain = 0.0;
                self.to_gain = 1.0;
                self.gain_step = glide(1.0, fade, self.rate);
                if fade <= 0.0 || !fade.is_finite() {
                    self.gain = 1.0;
                }
            }
            MusicCue::Goto { section, at } => self.conductor.goto(section, at),
            MusicCue::Intensity { level, seconds } => {
                self.to_level = if level.is_finite() {
                    level.clamp(0.0, 1.0)
                } else {
                    0.0
                };
                self.level_step = glide(self.to_level - self.level, seconds, self.rate);
            }
            MusicCue::Fade { gain, seconds } => {
                self.to_gain = if gain.is_finite() {
                    gain.clamp(0.0, 1.0)
                } else {
                    1.0
                };
                self.gain_step = glide(self.to_gain - self.gain, seconds, self.rate);
            }
            MusicCue::Stop { seconds } => {
                self.to_gain = 0.0;
                self.gain_step = glide(self.gain, seconds, self.rate);
                self.stopping = true;
            }
        }
    }

    fn emit(&mut self, frame: u64, event: MusicEvent) {
        let sent = self
            .events
            .as_ref()
            .is_some_and(|q| q.push(Timed { frame, event }));
        if !sent && self.events.is_some() {
            self.dropped += 1;
        }
    }

    /// Leaves the stems sounding to fade over the score's crossfade, and
    /// starts those of the conductor's section unless it ended.
    fn start_section(&mut self, score: &Score, bank: &ClipBank) {
        let leave = 1.0 / (score.crossfade.clamp(0.0005, 10.0) * self.rate);
        let (now, left) = self.stems.split_at_mut(MAX_STEMS);
        for (old, new) in left.iter_mut().zip(now.iter_mut()) {
            if old.active
                && let Some(clip) = bank.at(old.clip)
            {
                clip.release(&mut old.cursor);
            }
            *old = *new;
            old.leaving = leave;
            new.active = false;
            new.cursor = Cursor::START;
        }
        if self.conductor.ended() {
            return;
        }
        let Some(section) = score.sections.get(usize::from(self.conductor.section())) else {
            return;
        };
        for (voice, stem) in self.stems[..MAX_STEMS].iter_mut().zip(&section.stems) {
            let Some(index) = bank.find(stem.clip) else {
                continue;
            };
            let Some(clip) = bank.at(index) else {
                continue;
            };
            *voice = StemVoice {
                clip: index,
                cursor: Cursor::START,
                played: self.conductor.frame(),
                step: f64::from(clip.rate()) / f64::from(self.rate),
                gain: stem.layer(self.level),
                stem: *stem,
                leaving: 0.0,
                active: true,
            };
        }
    }

    /// Adds the next `left.len()` frames of the music into `left` and
    /// `right`, its events sent as their frames come.
    pub fn render(&mut self, bank: &ClipBank, left: &mut [f32], right: &mut [f32]) {
        let frames = left.len().min(right.len());
        let Some(score) = self.score.and_then(|id| bank.score(id)) else {
            self.clock += frames as u64;
            return;
        };
        if !self.begun {
            self.begun = true;
            self.start_section(score, bank);
        }
        let mut done = 0;
        while done < frames {
            let run = self.conductor.until_beat(score, (frames - done) as u64) as usize;
            if run == 0 {
                let clock = self.clock;
                let mut events = [MusicEvent::Ended; 32];
                let mut n = 0;
                let changed = self.conductor.on_beat(score, |e| {
                    if n < events.len() {
                        events[n] = e;
                        n += 1;
                    }
                });
                for &e in &events[..n] {
                    self.emit(clock, e);
                }
                if self.conductor.ended() {
                    self.told = true;
                    self.stopping = true;
                    self.to_gain = 0.0;
                    self.start_section(score, bank);
                } else if changed {
                    self.start_section(score, bank);
                }
                continue;
            }
            self.mix(
                bank,
                &mut left[done..done + run],
                &mut right[done..done + run],
            );
            self.conductor.run(run as u64);
            done += run;
            let silent = self.stems.iter().all(|s| !s.active);
            if self.stopping && (self.gain <= 0.0 || (self.conductor.ended() && silent)) {
                self.release(bank);
                self.score = None;
                if !self.told {
                    self.emit(self.clock, MusicEvent::Ended);
                }
                self.clock += (frames - done) as u64;
                return;
            }
        }
    }

    /// Mixes `left.len()` frames of the stems, the clock moving on.
    fn mix(&mut self, bank: &ClipBank, left: &mut [f32], right: &mut [f32]) {
        for (l, r) in left.iter_mut().zip(right.iter_mut()) {
            self.level += (self.to_level - self.level).clamp(-self.level_step, self.level_step);
            self.gain += (self.to_gain - self.gain).clamp(-self.gain_step, self.gain_step);
            let (mut sl, mut sr) = (0.0f32, 0.0f32);
            for v in self.stems.iter_mut().filter(|v| v.active) {
                let Some(clip) = bank.at(v.clip) else {
                    v.active = false;
                    continue;
                };
                if v.leaving > 0.0 {
                    v.gain -= v.leaving;
                    if v.gain <= 0.0 {
                        clip.release(&mut v.cursor);
                        v.active = false;
                        continue;
                    }
                } else {
                    let to = v.stem.layer(self.level);
                    v.gain += (to - v.gain) * 0.002;
                }
                let x = v.played as f64 * v.step;
                v.played += 1;
                let index = x as usize;
                if index >= clip.frames() {
                    continue;
                }
                let u = (x - index as f64) as f32;
                let [p, a, b, n] = clip.window(&mut v.cursor, index, false);
                sl += super::synth::hermite(p.0, a.0, b.0, n.0, u) * v.gain;
                sr += super::synth::hermite(p.1, a.1, b.1, n.1, u) * v.gain;
            }
            *l += sl * self.gain;
            *r += sr * self.gain;
        }
        self.clock += left.len() as u64;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::realtime_queue;
    use crate::kit::clip::Clip;
    use alloc::vec;

    const RATE: f32 = 48_000.0;

    /// Three sections at 120 bpm in four: a beat is 24000 frames, a bar
    /// 96000; the second goes to the third, which ends the score.
    fn score() -> Score {
        let mut second = Section::new(1, Vec::new());
        second.next = Next::Goto(2);
        second.markers.push(Marker { beat: 2, id: 77 });
        let mut third = Section::new(1, Vec::new());
        third.next = Next::End;
        Score::new(120.0, vec![Section::new(2, Vec::new()), second, third])
    }

    /// The events of `frames` frames from section 0, run in blocks of
    /// `block`, `cue` taken at frame `when`.
    fn conduct(frames: u64, block: u64, when: u64, mut cue: Option<(u16, Quantize)>) -> Vec<Timed> {
        let score = score();
        let mut c = Conductor::new(RATE, 0);
        let mut events = Vec::new();
        let mut clock = 0u64;
        while clock < frames && !c.ended() {
            if clock == when
                && let Some((s, q)) = cue.take()
            {
                c.goto(s, q);
            }
            let limit =
                block
                    .min(frames - clock)
                    .min(if clock < when { when - clock } else { u64::MAX });
            let run = c.until_beat(&score, limit);
            if run == 0 {
                c.on_beat(&score, |event| {
                    events.push(Timed {
                        frame: clock,
                        event,
                    })
                });
                continue;
            }
            c.run(run);
            clock += run;
        }
        events
    }

    fn frame_of(events: &[Timed], event: MusicEvent) -> Option<u64> {
        events.iter().find(|t| t.event == event).map(|t| t.frame)
    }

    #[test]
    fn the_clock_is_the_same_however_it_is_stepped() {
        let one = conduct(600_000, 1, u64::MAX, None);
        for block in [7, 256, 4096, 1 << 20] {
            assert_eq!(
                conduct(600_000, block, u64::MAX, None),
                one,
                "blocks of {block}"
            );
        }
        // Two bars of the first, looping, then on.
        assert_eq!(frame_of(&one, MusicEvent::Section { section: 0 }), Some(0));
        let beats: Vec<u64> = one
            .iter()
            .filter(|t| matches!(t.event, MusicEvent::Beat { .. }))
            .map(|t| t.frame)
            .take(10)
            .collect();
        assert_eq!(beats, (0..10).map(|b| b * 24_000).collect::<Vec<_>>());
        let sections: Vec<(u64, MusicEvent)> = one
            .iter()
            .filter(|t| matches!(t.event, MusicEvent::Section { .. }))
            .map(|t| (t.frame, t.event))
            .collect();
        assert_eq!(sections[1], (192_000, MusicEvent::Section { section: 0 }));
    }

    #[test]
    fn a_change_lands_on_its_beat_bar_or_end() {
        let to = MusicEvent::Section { section: 1 };
        // Asked a little after the second beat.
        let when = 30_000;
        let at = |q| frame_of(&conduct(400_000, 512, when, Some((1, q))), to);
        assert_eq!(at(Quantize::Now), Some(when));
        assert_eq!(at(Quantize::Beat), Some(48_000));
        assert_eq!(at(Quantize::Bar), Some(96_000));
        assert_eq!(at(Quantize::End), Some(192_000));
        // On the second section: its marker, then the third, then the end.
        let events = conduct(1_000_000, 512, when, Some((1, Quantize::Bar)));
        assert_eq!(
            frame_of(&events, MusicEvent::Cue { section: 1, id: 77 }),
            Some(96_000 + 48_000)
        );
        assert_eq!(
            frame_of(&events, MusicEvent::Section { section: 2 }),
            Some(192_000)
        );
        assert_eq!(frame_of(&events, MusicEvent::Ended), Some(288_000));
        assert_eq!(events.last().map(|t| t.event), Some(MusicEvent::Ended));
        // A section that does not exist ends the score when it was due.
        let events = conduct(200_000, 512, when, Some((9, Quantize::Bar)));
        assert_eq!(frame_of(&events, MusicEvent::Ended), Some(96_000));
    }

    fn bank() -> ClipBank {
        let dc = |v: f32| Clip::new(RATE, 1, vec![v; 400_000]).unwrap();
        let mut bank = ClipBank::new([(1, dc(0.1)), (2, dc(0.2))]);
        let layered = Section::new(
            4,
            vec![
                Stem::new(1),
                Stem {
                    enter: 0.5,
                    full: 1.0,
                    ..Stem::new(2)
                },
            ],
        );
        bank.insert_score(5, Score::new(120.0, vec![layered]));
        bank
    }

    fn play(player: &mut MusicPlayer, bank: &ClipBank, frames: usize) -> Vec<f32> {
        let (mut l, mut r) = (vec![0.0; frames], vec![0.0; frames]);
        player.render(bank, &mut l, &mut r);
        assert_eq!(l, r);
        l
    }

    #[test]
    fn intensity_layers_the_stems_and_fades_move_the_whole() {
        let bank = bank();
        let mut player = MusicPlayer::new(RATE);
        player.apply(
            &MusicCue::Play {
                score: 5,
                section: 0,
                fade: 0.0,
            },
            &bank,
        );
        let out = play(&mut player, &bank, 4800);
        assert!((out[4799] - 0.1).abs() < 1e-4, "{}", out[4799]);
        // Half way up: the second stem is half in, smoothly.
        player.apply(
            &MusicCue::Intensity {
                level: 0.75,
                seconds: 0.0,
            },
            &bank,
        );
        let out = play(&mut player, &bank, 9600);
        assert!((out[9599] - 0.2).abs() < 1e-3, "{}", out[9599]);
        player.apply(
            &MusicCue::Intensity {
                level: 1.0,
                seconds: 0.1,
            },
            &bank,
        );
        let out = play(&mut player, &bank, 9600);
        assert!((out[9599] - 0.3).abs() < 1e-3, "{}", out[9599]);
        // Faded to half over a tenth of a second, linearly.
        player.apply(
            &MusicCue::Fade {
                gain: 0.5,
                seconds: 0.1,
            },
            &bank,
        );
        let out = play(&mut player, &bank, 9600);
        assert!((out[2400] - 0.3 * 0.75).abs() < 2e-3, "{}", out[2400]);
        assert!((out[9599] - 0.15).abs() < 1e-3, "{}", out[9599]);
        // Stopped, it fades out and ends, and says so.
        let (events, heard) = realtime_queue(64);
        player.set_events(events);
        player.apply(&MusicCue::Stop { seconds: 0.05 }, &bank);
        let out = play(&mut player, &bank, 4800);
        assert!(!player.playing() && out[4799] == 0.0);
        let mut last = None;
        while let Some(t) = heard.pop() {
            last = Some(t.event);
        }
        assert_eq!(last, Some(MusicEvent::Ended));
    }
}
