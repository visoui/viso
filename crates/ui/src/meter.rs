//! Meters: a node's drawing of a level, a reading on a dial, a recorded
//! wave, or a voice heard.
//!
//! A meter is a node's content ([`Content::Meter`]) drawn into whatever box
//! layout gives it, so a resize repaints it without rebuilding anything,
//! and a new value repaints its one node. It draws from analytic shapes —
//! quads, capsules and lines — and at most one quad batch, never a texture.
//!
//! - A [level meter](MeterKind::Level) fills along its track as a signal's
//!   level, lit in a calm, a warning and a hot color by zone, continuous or
//!   in segments. It rises at once and falls at its release rate, and keeps a
//!   peak mark that holds for a moment before it falls too, as an audio
//!   meter's ballistics do.
//! - A [needle meter](MeterKind::Needle) turns a needle over a dial of major
//!   and minor ticks and zones, easing to each new reading.
//! - A [waveform](MeterKind::Wave) draws a recording's envelope from
//!   [`WavePeaks`] — a pyramid of the samples' lows and highs, built once —
//!   as rounded bars or as a filled envelope, the part played in its own
//!   color. A paint reads as many buckets as the box has columns, whatever
//!   the recording's length.
//! - A [voice wave](MeterKind::Voice) is a row of rounded bars that swell
//!   with the level of a voice heard and ripple while it speaks, settling to
//!   dots in silence.
//!
//! The meters that move — a level falling, a peak held, a needle easing, a
//! voice rippling — tick with the frame ([`NodeStore::tick_meters`]) and stop
//! once they rest. While motion is reduced a level and a needle land on
//! their values and a voice does not ripple.

use std::f32::consts::TAU;
use std::sync::Arc;
use std::time::Duration;

use viso_render::{
    AnalyticCapsule, AnalyticEllipse, AnalyticLine, Border, LineCap, LineJoin, Path, Point,
    Primitive, Quad, QuadBatch, Rect, Rgba, Stroke,
};

use crate::component::{BuildCx, Handle, LeafStyle, NodeStore};
use crate::content::Content;
use crate::dirty::DirtyClass;
use crate::layout::{Sizing, Vec2};
use crate::node::NodeId;
use crate::spinner::arc;
use crate::style::BoxStyle;
use crate::theme::ColorToken;

/// The colors a meter draws with. Each kind reads the ones it needs: see
/// [`MeterKind`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MeterInk {
    /// What is not lit: a level's empty track, a dial's arc, a wave's part
    /// not yet played.
    pub track: Rgba,
    /// A level in its calm zone, a dial's calm zone, a wave's part played, a
    /// voice's bars.
    pub fill: Rgba,
    /// A level in its warning zone, a dial's warning zone.
    pub warn: Rgba,
    /// A level in its hot zone, a dial's hot zone.
    pub hot: Rgba,
    /// A level's peak mark, a dial's ticks.
    pub mark: Rgba,
    /// A dial's needle and hub.
    pub needle: Rgba,
}

impl MeterInk {
    /// The theme's colors: an outline track, a primary fill, an amber
    /// warning zone, an error-red hot zone, and foreground marks and needle.
    pub const THEME: MeterInk = MeterInk {
        track: ColorToken::Outline.alpha(0.6),
        fill: ColorToken::Primary.rgba(),
        warn: Rgba::new(0.92, 0.62, 0.02, 1.0),
        hot: ColorToken::Error.rgba(),
        mark: ColorToken::Foreground.alpha(0.85),
        needle: ColorToken::Foreground.rgba(),
    };

    /// Each color in order, for the theme to resolve.
    pub(crate) fn each(&mut self) -> [&mut Rgba; 6] {
        [
            &mut self.track,
            &mut self.fill,
            &mut self.warn,
            &mut self.hot,
            &mut self.mark,
            &mut self.needle,
        ]
    }
}

/// A recording's lows and highs, a pyramid of buckets each twice as long as
/// the one below, built once from its samples so a waveform of any length
/// paints by reading about as many buckets as it has columns.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct WavePeaks {
    /// The levels, finest first: each bucket's lowest and highest sample.
    levels: Vec<Box<[[f32; 2]]>>,
    /// How many samples a bucket of the finest level holds.
    base: usize,
    /// How many samples there were.
    len: usize,
}

/// The most buckets the finest level holds: a long recording's finest
/// buckets hold more samples rather than the pyramid growing.
const FINEST: usize = 1 << 16;

impl WavePeaks {
    /// The pyramid of `samples` (each `-1` to `1`).
    pub fn from_samples(samples: &[f32]) -> WavePeaks {
        let len = samples.len();
        let base = len.div_ceil(FINEST).max(1).next_power_of_two();
        let finest: Box<[[f32; 2]]> = samples
            .chunks(base)
            .map(|chunk| {
                chunk
                    .iter()
                    .fold([f32::INFINITY, f32::NEG_INFINITY], |[lo, hi], &s| {
                        let s = if s.is_finite() {
                            s.clamp(-1.0, 1.0)
                        } else {
                            0.0
                        };
                        [lo.min(s), hi.max(s)]
                    })
            })
            .collect();
        let mut levels = vec![finest];
        while levels.last().is_some_and(|l| l.len() > 1) {
            let below = levels.last().expect("a level");
            let next: Box<[[f32; 2]]> = below
                .chunks(2)
                .map(|pair| {
                    pair.iter()
                        .fold([f32::INFINITY, f32::NEG_INFINITY], |[lo, hi], b| {
                            [lo.min(b[0]), hi.max(b[1])]
                        })
                })
                .collect();
            levels.push(next);
        }
        WavePeaks { levels, base, len }
    }

    /// How many samples it was built from.
    pub fn len(&self) -> usize {
        self.len
    }

    /// Whether it was built from no samples.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// The lowest and highest sample of each of `columns` equal stretches of
    /// the recording, into `out` (cleared first). Reads the coarsest level
    /// with at least as many buckets as columns.
    pub fn columns(&self, columns: usize, out: &mut Vec<[f32; 2]>) {
        out.clear();
        if self.is_empty() || columns == 0 {
            return;
        }
        let level = self
            .levels
            .iter()
            .rev()
            .find(|l| l.len() >= columns)
            .unwrap_or(&self.levels[0]);
        let n = level.len();
        out.reserve(columns);
        for c in 0..columns {
            let from = c * n / columns;
            let to = ((c + 1) * n / columns).max(from + 1).min(n);
            let span = &level[from..to];
            let [lo, hi] = span
                .iter()
                .fold([f32::INFINITY, f32::NEG_INFINITY], |[lo, hi], b| {
                    [lo.min(b[0]), hi.max(b[1])]
                });
            out.push([lo, hi]);
        }
    }
}

/// How far apart a waveform's bars `bar` wide and `gap` apart stand.
fn wave_pitch(bar: f32, gap: f32) -> f32 {
    if bar > 0.0 { bar + gap.max(0.0) } else { 1.0 }
}

/// How many bars `bar` wide and `gap` apart a waveform `width` wide draws.
fn wave_columns(width: f32, bar: f32, gap: f32) -> usize {
    (width / wave_pitch(bar, gap)).floor().max(0.0) as usize
}

/// How many of `columns` bars show played when `shown` of it played: those
/// whose middle it passed.
fn lit_columns(shown: f32, columns: usize) -> usize {
    let played = shown * columns as f32;
    ((played - 0.5).ceil().max(0.0) as usize).min(columns)
}

/// What a meter draws, with what only its kind has.
#[derive(Debug, Clone, PartialEq)]
pub enum MeterKind {
    /// A level along a track: from its start edge, or up from its bottom when
    /// `vertical`; in `segments` cells (none: a continuous fill); its warning
    /// zone from `zones[0]` and its hot zone from `zones[1]`; falling at
    /// `release` of its track a second, its peak held `hold` seconds.
    Level {
        vertical: bool,
        segments: u16,
        zones: [f32; 2],
        release: f32,
        hold: f32,
    },
    /// A needle over a dial from `start` to `end` (turns clockwise from
    /// straight up), `ticks` major ticks with `minor` between each two, its
    /// warning and hot zones from `zones[0]` and `zones[1]`.
    Needle {
        start: f32,
        end: f32,
        ticks: u16,
        minor: u16,
        zones: [f32; 2],
    },
    /// A recording's envelope: rounded bars, `bar` wide and `gap` apart (in
    /// points), or with `bar` zero a filled envelope a column a point.
    Wave {
        peaks: Arc<WavePeaks>,
        bar: f32,
        gap: f32,
    },
    /// `bars` rounded bars swelling with a voice's level.
    Voice { bars: u16 },
}

/// What a meter node draws. Construct one with [`Meter::level`],
/// [`Meter::needle`], [`Meter::wave`] or [`Meter::voice`].
#[derive(Debug, Clone, PartialEq)]
pub struct Meter {
    pub kind: MeterKind,
    pub ink: MeterInk,
    /// What it was told: a level, a reading or a voice's level, `0` to `1`;
    /// how much of a wave has played.
    pub value: f32,
    /// What it shows of `value` as it falls or eases.
    pub shown: f32,
    /// A level's peak mark.
    pub peak: f32,
    /// How long the peak has been held (seconds).
    peak_age: f32,
    /// How long a voice has rippled (seconds).
    time: f32,
    /// The size it measures to.
    pub natural: Vec2,
}

/// How quickly a needle eases to a new reading: the time constant
/// (seconds).
const NEEDLE_EASE: f32 = 0.09;
/// How quickly a voice's bars swell (seconds) and settle.
const VOICE_RISE: f32 = 0.05;
const VOICE_FALL: f32 = 0.18;
/// Below this a voice is silent and its bars rest as dots.
const SILENT: f32 = 1e-3;

impl Meter {
    fn of(kind: MeterKind, ink: MeterInk, natural: Vec2, value: f32) -> Meter {
        let value = unit(value);
        let rests = !matches!(kind, MeterKind::Voice { .. });
        Meter {
            kind,
            ink,
            value,
            shown: if rests { value } else { 0.0 },
            peak: value,
            peak_age: 0.0,
            time: 0.0,
            natural,
        }
    }

    /// A horizontal level meter of 24 segments, its warning zone from 70%
    /// and its hot zone from 90%, falling over 1.5 seconds and holding its
    /// peak for one.
    pub fn level(ink: MeterInk, natural: Vec2, value: f32) -> Meter {
        Meter::of(
            MeterKind::Level {
                vertical: false,
                segments: 24,
                zones: [0.7, 0.9],
                release: 1.0 / 1.5,
                hold: 1.0,
            },
            ink,
            natural,
            value,
        )
    }

    /// A needle meter over three quarters of a turn, eleven major ticks and
    /// four minor between each, its warning zone from 70% and hot from 90%.
    pub fn needle(ink: MeterInk, natural: Vec2, value: f32) -> Meter {
        Meter::of(
            MeterKind::Needle {
                start: -0.375,
                end: 0.375,
                ticks: 11,
                minor: 4,
                zones: [0.7, 0.9],
            },
            ink,
            natural,
            value,
        )
    }

    /// A waveform of `peaks` as bars two points wide and two apart, `played`
    /// of it played.
    pub fn wave(ink: MeterInk, natural: Vec2, peaks: Arc<WavePeaks>, played: f32) -> Meter {
        Meter::of(
            MeterKind::Wave {
                peaks,
                bar: 2.0,
                gap: 2.0,
            },
            ink,
            natural,
            played,
        )
    }

    /// A voice wave of `bars` bars, hearing `level`.
    pub fn voice(ink: MeterInk, natural: Vec2, bars: u16, level: f32) -> Meter {
        Meter::of(MeterKind::Voice { bars }, ink, natural, level)
    }

    /// How many of a waveform's bars `width` wide show played; `None` for
    /// another kind.
    fn wave_lit(&self, width: f32) -> Option<usize> {
        match self.kind {
            MeterKind::Wave { bar, gap, .. } => {
                Some(lit_columns(self.shown, wave_columns(width, bar, gap)))
            }
            _ => None,
        }
    }

    /// Whether it moves: a level falling or its peak held, a needle easing,
    /// a voice heard or settling.
    pub fn moving(&self) -> bool {
        match self.kind {
            MeterKind::Level { .. } => self.shown != self.value || self.peak > self.shown,
            MeterKind::Needle { .. } => self.shown != self.value,
            MeterKind::Wave { .. } => false,
            MeterKind::Voice { .. } => self.value > SILENT || self.shown > SILENT,
        }
    }

    /// Takes `value` as told: a level rises to it at once, a peak above the
    /// held one is held anew; everything lands on it when `snap`.
    fn tell(&mut self, value: f32, snap: bool) {
        let value = unit(value);
        self.value = value;
        match self.kind {
            MeterKind::Level { .. } => {
                if value >= self.shown || snap {
                    self.shown = value;
                }
                if value >= self.peak || snap {
                    self.peak = value;
                    self.peak_age = 0.0;
                }
            }
            MeterKind::Needle { .. } | MeterKind::Wave { .. } => {
                if snap || matches!(self.kind, MeterKind::Wave { .. }) {
                    self.shown = value;
                }
            }
            MeterKind::Voice { .. } => {
                if snap {
                    self.shown = value;
                }
            }
        }
    }

    /// Advances its motion by `dt` seconds; still motion when `reduced`.
    fn advance(&mut self, dt: f32, reduced: bool) {
        match self.kind {
            MeterKind::Level { release, hold, .. } => {
                if reduced {
                    self.shown = self.value;
                    self.peak = self.value;
                    return;
                }
                self.shown = (self.shown - release * dt).max(self.value);
                self.peak_age += dt;
                if self.peak_age > hold {
                    self.peak = (self.peak - release * dt).max(self.shown);
                }
            }
            MeterKind::Needle { .. } => {
                let gap = self.value - self.shown;
                self.shown = if reduced || gap.abs() < 5e-4 {
                    self.value
                } else {
                    self.shown + gap * (1.0 - (-dt / NEEDLE_EASE).exp())
                };
            }
            MeterKind::Wave { .. } => self.shown = self.value,
            MeterKind::Voice { .. } => {
                let tau = if self.value > self.shown {
                    VOICE_RISE
                } else {
                    VOICE_FALL
                };
                let gap = self.value - self.shown;
                self.shown = if gap.abs() < SILENT {
                    self.value
                } else {
                    self.shown + gap * (1.0 - (-dt / tau).exp())
                };
                if !reduced {
                    self.time += dt;
                }
            }
        }
    }

    /// Draws it into `rect` (world space), mirrored when `rtl`.
    pub(crate) fn paint(&self, rect: Rect, rtl: bool, out: &mut Vec<Primitive>) {
        if rect.w <= 0.0 || rect.h <= 0.0 {
            return;
        }
        match &self.kind {
            MeterKind::Level {
                vertical,
                segments,
                zones,
                ..
            } => self.paint_level(rect, rtl, *vertical, *segments, *zones, out),
            MeterKind::Needle {
                start,
                end,
                ticks,
                minor,
                zones,
            } => self.paint_needle(rect, rtl, (*start, *end), (*ticks, *minor), *zones, out),
            MeterKind::Wave { peaks, bar, gap } => {
                self.paint_wave(rect, rtl, peaks, (*bar, *gap), out)
            }
            MeterKind::Voice { bars } => self.paint_voice(rect, *bars, out),
        }
    }

    /// The color a level at `at` (`0` to `1` along the track) is lit in.
    fn zone(&self, zones: [f32; 2], at: f32) -> Rgba {
        if at >= zones[1] {
            self.ink.hot
        } else if at >= zones[0] {
            self.ink.warn
        } else {
            self.ink.fill
        }
    }

    fn paint_level(
        &self,
        rect: Rect,
        rtl: bool,
        vertical: bool,
        segments: u16,
        zones: [f32; 2],
        out: &mut Vec<Primitive>,
    ) {
        // The stretch from `a` to `b` along the track, as a rect.
        let along = |a: f32, b: f32| -> Rect {
            if vertical {
                Rect {
                    x: rect.x,
                    y: rect.y + rect.h * (1.0 - b),
                    w: rect.w,
                    h: rect.h * (b - a),
                }
            } else if rtl {
                Rect {
                    x: rect.x + rect.w * (1.0 - b),
                    y: rect.y,
                    w: rect.w * (b - a),
                    h: rect.h,
                }
            } else {
                Rect {
                    x: rect.x + rect.w * a,
                    y: rect.y,
                    w: rect.w * (b - a),
                    h: rect.h,
                }
            }
        };
        let thick = if vertical { rect.w } else { rect.h };
        let length = if vertical { rect.h } else { rect.w };
        let radius = (thick * 0.25).min(3.0);
        if segments == 0 {
            out.push(quad(rect, self.ink.track, radius));
            // Each zone's stretch of the fill in its own color.
            let mut from = 0.0;
            for (to, color) in [
                (zones[0], self.ink.fill),
                (zones[1], self.ink.warn),
                (1.0, self.ink.hot),
            ] {
                let end = self.shown.min(to);
                if end > from {
                    out.push(quad(along(from, end), color, radius));
                }
                from = to.max(from);
            }
        } else {
            let n = f32::from(segments);
            let gap = (length / n * 0.2).clamp(1.0, 3.0) / length;
            let cell = 1.0 / n;
            for i in 0..segments {
                let a = f32::from(i) * cell;
                let lit = self.shown > a + cell * 0.5;
                let color = if lit {
                    self.zone(zones, a)
                } else {
                    self.ink.track
                };
                out.push(quad(along(a, a + cell - gap), color, radius));
            }
        }
        if self.peak > self.shown + 1e-3 && self.peak > 0.0 {
            let w = (2.0 / length).max(0.01);
            let at = self.peak.clamp(w, 1.0);
            out.push(quad(along(at - w, at), self.ink.mark, 0.0));
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_needle(
        &self,
        rect: Rect,
        rtl: bool,
        (start, end): (f32, f32),
        (ticks, minor): (u16, u16),
        zones: [f32; 2],
        out: &mut Vec<Primitive>,
    ) {
        let (start, end) = if rtl { (-end, -start) } else { (start, end) };
        let flip = |f: f32| if rtl { 1.0 - f } else { f };
        // The dial fits the box: its lowest reach sits at the bottom.
        let low = |a: f32| -(a * TAU).cos();
        let below = low(start).max(low(end)).max(0.0);
        let radius = (rect.w * 0.5).min(rect.h / (1.0 + below)) * 0.94;
        let center = Point {
            x: rect.x + rect.w * 0.5,
            y: rect.y + (rect.h - radius * (1.0 + below)) * 0.5 + radius,
        };
        let angle = |f: f32| (start + (end - start) * f) * TAU;
        let at = |a: f32, r: f32| {
            let (sin, cos) = a.sin_cos();
            Point {
                x: center.x + r * sin,
                y: center.y - r * cos,
            }
        };
        let width = (radius * 0.07).max(1.0);
        let band = |from: f32, to: f32, color: Rgba, out: &mut Vec<Primitive>| {
            if to <= from || color.a <= 0.0 {
                return;
            }
            let (a, b) = (angle(flip(from)), angle(flip(to)));
            let (a, b) = if a <= b { (a, b) } else { (b, a) };
            let mut cmds = Vec::with_capacity(8);
            arc(&mut cmds, center, radius - width * 0.5, a, b);
            let mut stroke = Stroke::new(width, color);
            stroke.cap = LineCap::Butt;
            out.push(Primitive::Path(Box::new(Path {
                cmds,
                fill: None,
                stroke: Some(stroke),
                shadow: None,
                paint: Default::default(),
            })));
        };
        band(0.0, zones[0], self.ink.track, out);
        band(zones[0], zones[1], self.ink.warn, out);
        band(zones[1], 1.0, self.ink.hot, out);
        let line = |p0, p1, width, color| {
            Primitive::AnalyticLine(AnalyticLine {
                p0,
                p1,
                width,
                color,
                cap: LineCap::Round,
                join: LineJoin::Round,
                miter_limit: 4.0,
                border: Border::NONE,
            })
        };
        let majors = ticks.max(2) - 1;
        let steps = u32::from(majors) * (u32::from(minor) + 1);
        for i in 0..=steps {
            let major = i % (u32::from(minor) + 1) == 0;
            let a = angle(flip(i as f32 / steps as f32));
            let (r0, w) = if major {
                (radius * 0.74, (radius * 0.025).max(1.0))
            } else {
                (radius * 0.80, (radius * 0.012).max(0.75))
            };
            out.push(line(at(a, r0), at(a, radius * 0.86), w, self.ink.mark));
        }
        let a = angle(flip(self.shown));
        let tip = at(a, radius * 0.9);
        let tail = at(a + TAU * 0.5, radius * 0.12);
        out.push(line(tail, tip, (radius * 0.035).max(1.0), self.ink.needle));
        let hub = radius * 0.08;
        out.push(Primitive::AnalyticEllipse(AnalyticEllipse {
            rect: Rect {
                x: center.x - hub,
                y: center.y - hub,
                w: hub * 2.0,
                h: hub * 2.0,
            },
            color: self.ink.needle,
            border: Border::NONE,
        }));
    }

    fn paint_wave(
        &self,
        rect: Rect,
        rtl: bool,
        peaks: &WavePeaks,
        (bar, gap): (f32, f32),
        out: &mut Vec<Primitive>,
    ) {
        let columns = wave_columns(rect.w, bar, gap);
        let pitch = wave_pitch(bar, gap);
        if columns == 0 || peaks.is_empty() {
            return;
        }
        let mut lows_highs = Vec::new();
        peaks.columns(columns, &mut lows_highs);
        let mid = rect.y + rect.h * 0.5;
        let half = rect.h * 0.5;
        // Columns at or past this one are not yet played.
        let lit = lit_columns(self.shown, columns);
        let quads: Arc<[Quad]> = lows_highs
            .iter()
            .enumerate()
            .map(|(i, &[lo, hi])| {
                let slot = if rtl { columns - 1 - i } else { i };
                let x = rect.x + slot as f32 * pitch;
                let color = if i < lit {
                    self.ink.fill
                } else {
                    self.ink.track
                };
                if bar > 0.0 {
                    // A bar as tall as the column's loudest swing, round.
                    let amp = lo.abs().max(hi.abs());
                    let h = (amp * rect.h).max(bar);
                    Quad {
                        rect: Rect {
                            x,
                            y: mid - h * 0.5,
                            w: bar,
                            h,
                        },
                        color,
                        radius: bar * 0.5,
                        border: Border::NONE,
                    }
                } else {
                    let (top, bottom) = (mid - hi * half, mid - lo * half);
                    Quad {
                        rect: Rect {
                            x,
                            y: top,
                            w: 1.0,
                            h: (bottom - top).max(1.0),
                        },
                        color,
                        radius: 0.0,
                        border: Border::NONE,
                    }
                }
            })
            .collect();
        out.push(Primitive::Quads(QuadBatch::new(quads)));
    }

    fn paint_voice(&self, rect: Rect, bars: u16, out: &mut Vec<Primitive>) {
        let n = bars.max(1);
        let pitch = rect.w / f32::from(n);
        let w = (pitch * 0.6).max(1.0);
        let mid = rect.y + rect.h * 0.5;
        for i in 0..n {
            let u = (f32::from(i) + 0.5) / f32::from(n);
            // Louder toward the middle, each bar on its own phase.
            let shape = 0.35 + 0.65 * (u * std::f32::consts::PI).sin();
            let phase = f32::from(i) * 2.399;
            let ripple = 0.65 + 0.35 * (self.time * (7.0 + f32::from(i % 3)) + phase).sin();
            let h = (self.shown * shape * ripple * rect.h).max(w).min(rect.h);
            let x = rect.x + f32::from(i) * pitch + (pitch - w) * 0.5;
            out.push(Primitive::AnalyticCapsule(AnalyticCapsule {
                rect: Rect {
                    x,
                    y: mid - h * 0.5,
                    w,
                    h,
                },
                color: self.ink.fill,
                border: Border::NONE,
            }));
        }
    }
}

/// `v` held in `0..=1`, a NaN read as `0`.
fn unit(v: f32) -> f32 {
    if v.is_nan() { 0.0 } else { v.clamp(0.0, 1.0) }
}

/// A quad filling `rect` in `color`, rounded `radius`.
fn quad(rect: Rect, color: Rgba, radius: f32) -> Primitive {
    Primitive::Quad(Quad {
        rect,
        color,
        radius: radius.min(rect.w * 0.5).min(rect.h * 0.5).max(0.0),
        border: Border::NONE,
    })
}

/// The meters of a store that move.
#[derive(Debug, Default)]
pub(crate) struct Meters {
    moving: Vec<NodeId>,
}

impl Meters {
    pub(crate) fn clear(&mut self) {
        self.moving.clear();
    }

    /// Forgets the meter of the slot `index`, freed or reused.
    pub(crate) fn forget(&mut self, index: u32) {
        if !self.moving.is_empty() {
            self.moving.retain(|id| id.index() != index);
        }
    }
}

impl BuildCx<'_> {
    /// A meter leaf asking `size` of its parent; see [`NodeStore::set_meter`].
    pub fn meter(&mut self, size: Sizing, meter: Meter) -> Handle {
        let handle = self.leaf(LeafStyle {
            size,
            style: BoxStyle::NONE,
        });
        self.store.set_meter(handle.id(), meter);
        handle
    }
}

impl NodeStore {
    /// Node `id`'s meter, if it draws one.
    pub fn meter(&self, id: NodeId) -> Option<&Meter> {
        match self.content_payload(id) {
            Some(Content::Meter(meter)) => Some(meter),
            _ => None,
        }
    }

    fn meter_mut(&mut self, id: NodeId) -> Option<&mut Meter> {
        if !self.arena().is_live(id) {
            return None;
        }
        match self.content_payload_mut(id) {
            Some(Content::Meter(meter)) => Some(meter),
            _ => None,
        }
    }

    /// Make node `id` draw `meter`. One that draws a meter of the same kind
    /// already keeps what it shows and moves on from there toward the new
    /// value.
    pub fn set_meter(&mut self, id: NodeId, meter: Meter) {
        if !self.arena().is_live(id) {
            return;
        }
        let mut meter = meter;
        {
            let [a, b, c, d, e, f] = meter.ink.each();
            self.theme_part(id, [a, b, c, d, e, f]);
        }
        let snap = self.reduced_motion();
        let next = match self.meter(id) {
            Some(was)
                if std::mem::discriminant(&was.kind) == std::mem::discriminant(&meter.kind) =>
            {
                let mut next = Meter {
                    shown: was.shown,
                    peak: was.peak,
                    peak_age: was.peak_age,
                    time: was.time,
                    ..meter
                };
                let value = next.value;
                next.tell(value, snap);
                if next == *was {
                    return;
                }
                if next.natural != was.natural {
                    self.mark_dirty(id, DirtyClass::MEASURE);
                }
                next
            }
            _ => {
                self.mark_dirty(id, DirtyClass::MEASURE);
                meter
            }
        };
        self.place_meter(id, next);
    }

    /// Tell meter `id` its new value — a level, a reading or a voice's level,
    /// `0` to `1`; how much of a wave has played — repainting it, a wave
    /// only when a bar changes color. A node with no meter is left be.
    pub fn set_meter_value(&mut self, id: NodeId, value: f32) {
        let snap = self.reduced_motion();
        let width = self.bounds(id).w;
        let Some(meter) = self.meter_mut(id) else {
            return;
        };
        let was = (meter.value, meter.shown, meter.peak);
        let lit = meter.wave_lit(width);
        meter.tell(value, snap);
        if (meter.value, meter.shown, meter.peak) == was {
            return;
        }
        // A waveform whose bars all keep their color draws as it did.
        if lit.is_some() && meter.wave_lit(width) == lit {
            return;
        }
        let moving = meter.moving();
        self.mark_dirty(id, DirtyClass::PAINT);
        self.track_meter(id, moving);
    }

    fn place_meter(&mut self, id: NodeId, meter: Meter) {
        let moving = meter.moving();
        self.set_content_payload(id, Content::Meter(Box::new(meter)));
        self.mark_dirty(id, DirtyClass::PAINT);
        self.track_meter(id, moving);
    }

    fn track_meter(&mut self, id: NodeId, moving: bool) {
        let list = &mut self.meters.moving;
        match (moving, list.contains(&id)) {
            (true, false) => list.push(id),
            (false, true) => list.retain(|&m| m != id),
            _ => {}
        }
    }

    /// Whether a meter that shows moves: the frame loop beats while one
    /// does.
    #[inline]
    pub fn is_metering(&self) -> bool {
        self.meters.moving.iter().any(|&id| self.in_view(id))
    }

    /// Advance every moving meter by a frame of `delta`, repainting it; one
    /// that comes to rest stops.
    pub fn tick_meters(&mut self, delta: Duration) {
        let dt = delta.as_secs_f32().min(0.1);
        let reduced = self.reduced_motion();
        let mut i = self.meters.moving.len();
        while i > 0 {
            i -= 1;
            let id = self.meters.moving[i];
            if !self.in_view(id) {
                if self.meter(id).is_none() {
                    self.meters.moving.swap_remove(i);
                }
                continue;
            }
            let Some(meter) = self.meter_mut(id) else {
                self.meters.moving.swap_remove(i);
                continue;
            };
            meter.advance(dt, reduced);
            let settled = !meter.moving();
            self.mark_dirty(id, DirtyClass::PAINT);
            if settled {
                self.meters.moving.swap_remove(i);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::Length;

    const INK: MeterInk = MeterInk {
        track: Rgba::new(0.1, 0.1, 0.1, 1.0),
        fill: Rgba::new(0.0, 1.0, 0.0, 1.0),
        warn: Rgba::new(1.0, 1.0, 0.0, 1.0),
        hot: Rgba::new(1.0, 0.0, 0.0, 1.0),
        mark: Rgba::new(1.0, 1.0, 1.0, 1.0),
        needle: Rgba::new(0.9, 0.2, 0.2, 1.0),
    };

    fn one(meter: Meter) -> (NodeStore, NodeId) {
        let mut store = NodeStore::new();
        let id = {
            let mut cx = BuildCx::new(&mut store);
            let size = Sizing {
                width: Length::Fixed(200.0),
                height: Length::Fixed(20.0),
            };
            cx.meter(size, meter).id()
        };
        (store, id)
    }

    const FRAME: Duration = Duration::from_millis(100);

    #[test]
    fn a_level_rises_at_once_falls_at_its_release_and_holds_its_peak() {
        let (mut store, id) = one(Meter::level(INK, Vec2::new(200.0, 8.0), 0.0));
        assert!(!store.is_metering(), "a level at rest beats nothing");
        store.set_meter_value(id, 0.9);
        assert_eq!(store.meter(id).unwrap().shown, 0.9, "it rises at once");
        store.set_meter_value(id, 0.2);
        assert!(store.is_metering());
        store.tick_meters(FRAME);
        let m = store.meter(id).unwrap();
        assert!((m.shown - (0.9 - 0.1 / 1.5)).abs() < 1e-4, "{}", m.shown);
        assert_eq!(m.peak, 0.9, "the peak holds");
        for _ in 0..30 {
            store.tick_meters(FRAME);
        }
        let m = store.meter(id).unwrap();
        assert_eq!((m.shown, m.peak), (0.2, 0.2), "it falls to rest");
        assert!(!store.is_metering());
    }

    #[test]
    fn a_segmented_level_lights_its_cells_by_zone_and_marks_its_peak() {
        let mut m = Meter::level(INK, Vec2::new(100.0, 8.0), 0.0);
        m.tell(0.95, false);
        m.tell(0.5, false);
        m.shown = 0.95;
        let mut out = Vec::new();
        m.paint(Rect::new(0.0, 0.0, 240.0, 8.0), false, &mut out);
        let colors: Vec<Rgba> = out
            .iter()
            .filter_map(|p| match p {
                Primitive::Quad(q) => Some(q.color),
                _ => None,
            })
            .collect();
        assert_eq!(
            colors.len(),
            24,
            "one quad a cell; the peak sits on the fill"
        );
        assert_eq!(colors[0], INK.fill);
        assert_eq!(colors[17], INK.warn);
        assert_eq!(colors[22], INK.hot);
        assert_eq!(colors[23], INK.track, "the last cell's middle is past 95%");
        m.shown = 0.3;
        out.clear();
        m.paint(Rect::new(0.0, 0.0, 240.0, 8.0), false, &mut out);
        assert_eq!(out.len(), 25, "and a peak mark above the fill");
    }

    #[test]
    fn a_needle_eases_to_its_reading_and_lands_under_reduced_motion() {
        let (mut store, id) = one(Meter::needle(INK, Vec2::new(120.0, 90.0), 0.0));
        store.set_meter_value(id, 1.0);
        store.tick_meters(Duration::from_millis(16));
        let shown = store.meter(id).unwrap().shown;
        assert!(shown > 0.0 && shown < 1.0, "{shown}");
        store.set_reduced_motion(true);
        store.set_meter_value(id, 0.25);
        assert_eq!(store.meter(id).unwrap().shown, 0.25);
    }

    #[test]
    fn a_needle_draws_its_zones_ticks_needle_and_hub_inside_its_box() {
        let m = Meter::needle(INK, Vec2::new(120.0, 90.0), 0.5);
        let mut out = Vec::new();
        let rect = Rect::new(10.0, 10.0, 120.0, 90.0);
        m.paint(rect, false, &mut out);
        let lines = out
            .iter()
            .filter(|p| matches!(p, Primitive::AnalyticLine(_)))
            .count();
        assert_eq!(lines, 10 * 5 + 1 + 1, "51 ticks and the needle");
        assert!(matches!(out.last(), Some(Primitive::AnalyticEllipse(_))));
        // Half way the needle points straight up.
        let needle = out
            .iter()
            .rev()
            .find_map(|p| match p {
                Primitive::AnalyticLine(l) => Some(*l),
                _ => None,
            })
            .unwrap();
        assert!((needle.p1.x - needle.p0.x).abs() < 1e-3);
        assert!(needle.p1.y < needle.p0.y);
        for p in &out {
            if let Primitive::AnalyticLine(l) = p {
                for q in [l.p0, l.p1] {
                    assert!(q.x >= rect.x && q.x <= rect.x + rect.w, "{q:?}");
                    assert!(q.y >= rect.y && q.y <= rect.y + rect.h, "{q:?}");
                }
            }
        }
    }

    #[test]
    fn peaks_read_as_many_buckets_as_columns_whatever_the_length() {
        let samples: Vec<f32> = (0..1_000_000)
            .map(|i| ((i as f32) * 0.001).sin() * if i < 500_000 { 0.5 } else { 1.0 })
            .collect();
        let peaks = WavePeaks::from_samples(&samples);
        assert_eq!(peaks.len(), 1_000_000);
        let mut cols = Vec::new();
        peaks.columns(100, &mut cols);
        assert_eq!(cols.len(), 100);
        assert!(cols[10][1] <= 0.5 + 1e-6 && cols[10][1] > 0.49);
        assert!(cols[90][1] > 0.99 && cols[90][0] < -0.99);
        let short = WavePeaks::from_samples(&[0.25, -0.5, 1.0]);
        short.columns(6, &mut cols);
        assert_eq!(cols.len(), 6, "fewer samples than columns spread out");
        assert_eq!(cols[5], [1.0, 1.0]);
    }

    #[test]
    fn a_wave_draws_one_batch_its_played_part_lit() {
        let peaks = Arc::new(WavePeaks::from_samples(&[0.5; 400]));
        let m = Meter::wave(INK, Vec2::new(100.0, 24.0), peaks, 0.5);
        let mut out = Vec::new();
        m.paint(Rect::new(0.0, 0.0, 100.0, 24.0), false, &mut out);
        let [Primitive::Quads(batch)] = out.as_slice() else {
            panic!("one batch: {out:?}");
        };
        assert_eq!(batch.quads.len(), 25);
        assert_eq!(batch.quads[0].color, INK.fill);
        assert_eq!(batch.quads[24].color, INK.track);
        assert!((batch.quads[0].rect.h - 12.0).abs() < 1e-4);
    }

    #[test]
    fn a_wave_repaints_only_as_a_bar_changes_color() {
        let peaks = Arc::new(WavePeaks::from_samples(&[0.5; 400]));
        let (mut store, id) = one(Meter::wave(INK, Vec2::new(200.0, 20.0), peaks, 0.0));
        let mut scratch = Vec::new();
        store.layout(id, Rect::new(0.0, 0.0, 200.0, 20.0), &mut scratch);
        store.clear_dirty();
        // 200 wide: 50 bars, each 1/50 of it.
        store.set_meter_value(id, 0.001);
        assert!(
            !store.dirty(id).contains(DirtyClass::PAINT),
            "no bar lit yet"
        );
        assert_eq!(store.meter(id).unwrap().value, 0.001, "it holds the value");
        store.set_meter_value(id, 0.011);
        assert!(
            store.dirty(id).contains(DirtyClass::PAINT),
            "the first bar lit"
        );
        store.clear_dirty();
        store.set_meter_value(id, 0.02);
        assert!(!store.dirty(id).contains(DirtyClass::PAINT));
        store.set_meter_value(id, 0.0);
        assert!(store.dirty(id).contains(DirtyClass::PAINT), "back to none");
    }

    #[test]
    fn a_voice_swells_while_heard_and_rests_in_silence() {
        let (mut store, id) = one(Meter::voice(INK, Vec2::new(60.0, 24.0), 5, 0.0));
        assert!(!store.is_metering());
        store.set_meter_value(id, 0.8);
        assert!(store.is_metering());
        for _ in 0..10 {
            store.tick_meters(Duration::from_millis(16));
        }
        assert!(store.meter(id).unwrap().shown > 0.7);
        store.set_meter_value(id, 0.0);
        for _ in 0..200 {
            store.tick_meters(Duration::from_millis(16));
        }
        assert!(!store.is_metering(), "it settles");
        let mut out = Vec::new();
        store
            .meter(id)
            .unwrap()
            .paint(Rect::new(0.0, 0.0, 60.0, 24.0), false, &mut out);
        assert_eq!(out.len(), 5);
        for p in out {
            let Primitive::AnalyticCapsule(c) = p else {
                panic!()
            };
            assert_eq!(c.rect.w, c.rect.h, "silent bars are dots");
        }
    }
}
