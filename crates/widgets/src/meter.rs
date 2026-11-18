//! Meters — [`LevelMeter`], [`NeedleMeter`], [`Waveform`] and [`VoiceWave`].
//!
//! Each is one leaf drawing [`viso_ui::meter`] content into its box: a
//! level along a track with audio ballistics and a held peak, a needle over
//! a dial of ticks and zones, a recording's envelope with the part played
//! lit, or a row of bars swelling with a voice heard. Each shows a fixed
//! value, or the one a float state cell holds ([`bind`](LevelMeter::bind)):
//! writing the cell — sixty times a second if need be — repaints its one
//! node and updates what it reports, with no rebuild.
//!
//! The level and the needle report their reading and range as a
//! [`Role::ProgressIndicator`]; the voice wave is an image named by its
//! label. A waveform given [`Waveform::on_seek`] is a slider: a press or a
//! drag on it seeks to the point under the pointer, following it 1:1,
//! Left and Right step by a twentieth, Page Up and Page Down by a fifth,
//! Home and End go to the ends.
//!
//! ```
//! use std::sync::Arc;
//! use viso_widgets::{level_meter, needle_meter, voice_wave, waveform};
//! use viso_ui::{BuildCx, Component, NodeStore, WavePeaks};
//!
//! let mut store = NodeStore::new();
//! let mut cx = BuildCx::new(&mut store);
//! level_meter(0.6).label("Input").build(&mut cx);
//! needle_meter(72.0).range(0.0, 120.0).label("Speed").build(&mut cx);
//! let peaks = Arc::new(WavePeaks::from_samples(&[0.1, -0.4, 0.8, -0.2]));
//! waveform(peaks).played(0.25).label("Message").build(&mut cx);
//! voice_wave(0.0).label("Listening").build(&mut cx);
//! ```

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use viso_ui::meter::{Meter, MeterInk, MeterKind, WavePeaks};
use viso_ui::{
    BuildCx, ColorToken, Component, EventCx, Handle, Key, Length, NodeStore, PointerButtons,
    PointerPhase, Rgba, Role, SemanticState, Semantics, Sizing, StateId, StateValue, Vec2,
};

/// The colors meters take with no others given: the theme's.
pub const METER_INK: MeterInk = MeterInk {
    track: ColorToken::Outline.alpha(0.6),
    fill: ColorToken::Primary.rgba(),
    warn: Rgba::new(0.92, 0.62, 0.02, 1.0),
    hot: ColorToken::Error.rgba(),
    mark: ColorToken::Foreground.alpha(0.85),
    needle: ColorToken::Foreground.rgba(),
};

/// A float cell's number; `None` for any other value.
fn read(value: Option<StateValue>) -> Option<f32> {
    match value {
        Some(StateValue::Float(v)) if !v.is_nan() => Some(v),
        _ => None,
    }
}

/// What a meter reports of a value it is told.
type Report = Rc<dyn Fn(f32) -> SemanticState>;

/// What a meter draws of a value it is told: its `0..1` fraction.
type Fraction = Rc<dyn Fn(f32) -> f32>;

/// Builds the leaf drawing `meter`, names it, reports `report` of `value`,
/// and keeps it showing the value `cell` holds through `fraction`.
fn build_meter(
    cx: &mut BuildCx<'_>,
    (size, meter, value): (Sizing, Meter, f32),
    semantics: Semantics,
    report: Option<Report>,
    bound: Option<(StateId, Fraction)>,
) -> Handle {
    let handle = cx.meter(size, meter);
    let id = handle.id();
    cx.semantics(handle, semantics);
    if let Some(report) = &report {
        cx.semantic_state(handle, report(value));
    }
    if let Some((cell, fraction)) = bound {
        let show = move |store: &mut NodeStore, raw: Option<f32>| {
            let Some(raw) = raw else { return };
            store.set_meter_value(id, fraction(raw));
            if let Some(report) = &report {
                store.set_semantic_state(id, report(raw));
            }
        };
        cx.structure(|s| {
            show(s.store, read(s.states.get(cell)));
            s.store.add_structure_hook([cell], move |s, _| {
                show(s.store, read(s.states.get(cell)));
            });
        });
    }
    handle
}

/// `value`'s fraction of `min..=max`, held in it.
fn fraction_of(value: f32, min: f32, max: f32) -> f32 {
    if max > min {
        ((value - min) / (max - min)).clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// A signal's level along a track, lit by zone, rising at once and falling
/// at its release, its peak held. Construct one with [`level_meter`].
/// Invalidation: a bound cell's change marks the meter `PAINT` and its
/// semantics.
pub struct LevelMeter {
    value: f32,
    min: f32,
    max: f32,
    vertical: bool,
    segments: u16,
    zones: [f32; 2],
    release: f32,
    hold: f32,
    ink: MeterInk,
    label: Option<String>,
    size: Option<Sizing>,
    cell: Option<StateId>,
}

/// A horizontal level meter of 24 segments at `value` (`0` to `1` unless
/// [`range`](LevelMeter::range) says otherwise).
pub fn level_meter(value: f32) -> LevelMeter {
    LevelMeter {
        value,
        min: 0.0,
        max: 1.0,
        vertical: false,
        segments: 24,
        zones: [0.7, 0.9],
        release: 1.0 / 1.5,
        hold: 1.0,
        ink: METER_INK,
        label: None,
        size: None,
        cell: None,
    }
}

impl LevelMeter {
    /// Read its values within `min..=max`: a level in dB from -60 to 0, say.
    pub fn range(mut self, min: f32, max: f32) -> Self {
        self.min = min;
        self.max = max;
        self
    }

    /// Fill up from its bottom rather than from its start edge.
    pub fn vertical(mut self) -> Self {
        self.vertical = true;
        self
    }

    /// Draw it in `segments` cells, or with none as a continuous fill.
    pub fn segments(mut self, segments: u16) -> Self {
        self.segments = segments;
        self
    }

    /// Start its warning zone at `warn` and its hot zone at `hot`, fractions
    /// of its track.
    pub fn zones(mut self, warn: f32, hot: f32) -> Self {
        self.zones = [warn.clamp(0.0, 1.0), hot.clamp(warn, 1.0)];
        self
    }

    /// Fall the whole track over `seconds`, and hold a peak `hold` seconds.
    pub fn ballistics(mut self, seconds: f32, hold: f32) -> Self {
        self.release = 1.0 / seconds.max(1e-3);
        self.hold = hold.max(0.0);
        self
    }

    /// Draw it in `ink`.
    pub fn ink(mut self, ink: MeterInk) -> Self {
        self.ink = ink;
        self
    }

    /// Name it for assistive technology.
    pub fn label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Set its own size request within its parent (defaults to 160 by 8, or
    /// 8 by 120 upright).
    pub fn size(mut self, size: Sizing) -> Self {
        self.size = Some(size);
        self
    }

    /// Show the level float cell `cell` holds, following it as it changes.
    pub fn bind(mut self, cell: StateId) -> Self {
        self.cell = Some(cell);
        self
    }

    fn natural(&self) -> Vec2 {
        if self.vertical {
            Vec2::new(8.0, 120.0)
        } else {
            Vec2::new(160.0, 8.0)
        }
    }
}

impl Component for LevelMeter {
    fn build(&self, cx: &mut BuildCx<'_>) {
        let (min, max) = (self.min, self.max);
        let mut meter = Meter::level(self.ink, self.natural(), fraction_of(self.value, min, max));
        meter.kind = MeterKind::Level {
            vertical: self.vertical,
            segments: self.segments,
            zones: self.zones,
            release: self.release,
            hold: self.hold,
        };
        let size = self.size.unwrap_or(Sizing {
            width: Length::Fit,
            height: Length::Fit,
        });
        let semantics = Semantics {
            label: self.label.clone(),
            ..Semantics::role(Role::ProgressIndicator)
        };
        let bound = self.cell.map(|c| (c, ranged(min, max)));
        build_meter(
            cx,
            (size, meter, self.value),
            semantics,
            Some(reading(min, max)),
            bound,
        );
    }
}

/// What a meter over `min..=max` reports of a value.
fn reading(min: f32, max: f32) -> Report {
    Rc::new(move |v: f32| {
        SemanticState::number(
            f64::from(v.clamp(min.min(max), max.max(min))),
            f64::from(min),
            f64::from(max),
        )
    })
}

/// A value's fraction of `min..=max`.
fn ranged(min: f32, max: f32) -> Fraction {
    Rc::new(move |v| fraction_of(v, min, max))
}

/// A needle over a dial of ticks and zones, easing to each reading.
/// Construct one with [`needle_meter`]. Invalidation: a bound cell's change
/// marks the meter `PAINT` and its semantics.
pub struct NeedleMeter {
    value: f32,
    min: f32,
    max: f32,
    sweep: (f32, f32),
    ticks: u16,
    minor: u16,
    zones: [f32; 2],
    ink: MeterInk,
    label: Option<String>,
    size: Sizing,
    cell: Option<StateId>,
}

/// A needle meter reading `value` of `0..=100`, over three quarters of a
/// turn.
pub fn needle_meter(value: f32) -> NeedleMeter {
    NeedleMeter {
        value,
        min: 0.0,
        max: 100.0,
        sweep: (-0.375, 0.375),
        ticks: 11,
        minor: 4,
        zones: [0.7, 0.9],
        ink: METER_INK,
        label: None,
        size: Sizing {
            width: Length::Fit,
            height: Length::Fit,
        },
        cell: None,
    }
}

impl NeedleMeter {
    /// Read its values within `min..=max`.
    pub fn range(mut self, min: f32, max: f32) -> Self {
        self.min = min;
        self.max = max;
        self
    }

    /// Sweep its dial from `start` to `end`, turns clockwise from straight
    /// up: `-0.25..0.25` is a half dial.
    pub fn sweep(mut self, start: f32, end: f32) -> Self {
        self.sweep = (start, end.max(start + 0.01));
        self
    }

    /// Mark it with `major` ticks (ends included) and `minor` between each
    /// two.
    pub fn ticks(mut self, major: u16, minor: u16) -> Self {
        self.ticks = major.max(2);
        self.minor = minor;
        self
    }

    /// Start its warning zone at `warn` and its hot zone at `hot`, fractions
    /// of its dial.
    pub fn zones(mut self, warn: f32, hot: f32) -> Self {
        self.zones = [warn.clamp(0.0, 1.0), hot.clamp(warn, 1.0)];
        self
    }

    /// Draw it in `ink`.
    pub fn ink(mut self, ink: MeterInk) -> Self {
        self.ink = ink;
        self
    }

    /// Name it for assistive technology.
    pub fn label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Set its own size request within its parent (defaults to `Fit`: 120
    /// by 96).
    pub fn size(mut self, size: Sizing) -> Self {
        self.size = size;
        self
    }

    /// Show the reading float cell `cell` holds, following it as it changes.
    pub fn bind(mut self, cell: StateId) -> Self {
        self.cell = Some(cell);
        self
    }
}

impl Component for NeedleMeter {
    fn build(&self, cx: &mut BuildCx<'_>) {
        let (min, max) = (self.min, self.max);
        let mut meter = Meter::needle(
            self.ink,
            Vec2::new(120.0, 96.0),
            fraction_of(self.value, min, max),
        );
        meter.kind = MeterKind::Needle {
            start: self.sweep.0,
            end: self.sweep.1,
            ticks: self.ticks,
            minor: self.minor,
            zones: self.zones,
        };
        let semantics = Semantics {
            label: self.label.clone(),
            ..Semantics::role(Role::ProgressIndicator)
        };
        let bound = self.cell.map(|c| (c, ranged(min, max)));
        build_meter(
            cx,
            (self.size, meter, self.value),
            semantics,
            Some(reading(min, max)),
            bound,
        );
    }
}

/// A shared seek callback, fired with the fraction sought.
type SharedSeek = Rc<RefCell<Option<Box<dyn FnMut(&mut EventCx<'_>, f32)>>>>;

/// A recording's envelope, the part played lit; a slider seeking through it
/// when it has [`on_seek`](Self::on_seek). Construct one with [`waveform`].
/// Invalidation: a bound cell's change marks the wave `PAINT` and its
/// semantics.
pub struct Waveform {
    peaks: Arc<WavePeaks>,
    played: f32,
    bar: f32,
    gap: f32,
    ink: MeterInk,
    label: Option<String>,
    size: Sizing,
    cell: Option<StateId>,
    on_seek: SharedSeek,
}

/// A waveform of `peaks`, drawn as bars two points wide and two apart,
/// nothing of it played.
pub fn waveform(peaks: Arc<WavePeaks>) -> Waveform {
    Waveform {
        peaks,
        played: 0.0,
        bar: 2.0,
        gap: 2.0,
        ink: METER_INK,
        label: None,
        size: Sizing {
            width: Length::Fill { weight: 1.0 },
            height: Length::Fixed(32.0),
        },
        cell: None,
        on_seek: Rc::new(RefCell::new(None)),
    }
}

impl Waveform {
    /// Show `played` (`0` to `1`) of it played.
    pub fn played(mut self, played: f32) -> Self {
        self.played = played;
        self
    }

    /// Draw it as bars `bar` wide and `gap` apart, or with `bar` zero as a
    /// filled envelope a column a point.
    pub fn bars(mut self, bar: f32, gap: f32) -> Self {
        self.bar = bar.max(0.0);
        self.gap = gap.max(0.0);
        self
    }

    /// Draw it in `ink`: the part played in `fill`, the rest in `track`.
    pub fn ink(mut self, ink: MeterInk) -> Self {
        self.ink = ink;
        self
    }

    /// Name it for assistive technology.
    pub fn label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Set its own size request within its parent (defaults to the width
    /// it is given, 32 tall).
    pub fn size(mut self, size: Sizing) -> Self {
        self.size = size;
        self
    }

    /// Show how much has played from float cell `cell`, and write what a
    /// seek seeks to there.
    pub fn bind(mut self, cell: StateId) -> Self {
        self.cell = Some(cell);
        self
    }

    /// Seek with the pointer and the keyboard, calling `handler` with the
    /// fraction sought.
    pub fn on_seek(self, handler: impl FnMut(&mut EventCx<'_>, f32) + 'static) -> Self {
        *self.on_seek.borrow_mut() = Some(Box::new(handler));
        self
    }
}

/// What a waveform reports of `played`.
fn wave_state(played: f32) -> SemanticState {
    SemanticState::number(f64::from(played.clamp(0.0, 1.0)), 0.0, 1.0)
}

impl Component for Waveform {
    fn build(&self, cx: &mut BuildCx<'_>) {
        let mut meter = Meter::wave(
            self.ink,
            Vec2::new(160.0, 32.0),
            Arc::clone(&self.peaks),
            self.played,
        );
        meter.kind = MeterKind::Wave {
            peaks: Arc::clone(&self.peaks),
            bar: self.bar,
            gap: self.gap,
        };
        let seeks = self.on_seek.borrow().is_some();
        let role = if seeks { Role::Slider } else { Role::Image };
        let semantics = Semantics {
            label: self.label.clone(),
            ..Semantics::role(role)
        };
        let report: Report = Rc::new(wave_state);
        let bound = self.cell.map(|c| (c, ranged(0.0, 1.0)));
        let played = self.played.clamp(0.0, 1.0);
        let handle = build_meter(
            cx,
            (self.size, meter, played),
            semantics,
            Some(report),
            bound,
        );
        if !seeks {
            return;
        }
        let id = handle.id();
        cx.focusable(handle, true);
        let cell = self.cell;
        let shown = Rc::new(std::cell::Cell::new(played));
        let seek = {
            let on_seek = Rc::clone(&self.on_seek);
            let shown = Rc::clone(&shown);
            move |ev: &mut EventCx<'_>, to: f32| {
                let to = to.clamp(0.0, 1.0);
                shown.set(to);
                if let Some(cell) = cell {
                    ev.set(cell, StateValue::Float(to));
                }
                if let Some(f) = on_seek.borrow_mut().as_mut() {
                    f(ev, to);
                }
            }
        };
        let pointer_seek = seek.clone();
        cx.on_pointer(handle, move |ev| {
            let Some(p) = ev.pointer().copied() else {
                return;
            };
            let Some(rect) = ev.rect() else { return };
            let at = |ev: &EventCx<'_>| {
                let x = ev.local(p.x, p.y).x / rect.w.max(1.0);
                if ev.reads_rtl() { 1.0 - x } else { x }
            };
            match p.phase {
                PointerPhase::Down if p.buttons.contains(PointerButtons::PRIMARY) => {
                    ev.capture_pointer(id);
                    ev.request_focus(id);
                    let to = at(ev);
                    pointer_seek(ev, to);
                    ev.stop_propagation();
                }
                PointerPhase::Move if p.buttons.contains(PointerButtons::PRIMARY) => {
                    let to = at(ev);
                    pointer_seek(ev, to);
                }
                _ if p.released(PointerButtons::PRIMARY) => ev.release_pointer(),
                _ => {}
            }
        });
        cx.on_key(handle, move |ev| {
            let Some(key) = ev.key().copied() else {
                return;
            };
            if !key.pressed {
                return;
            }
            let now = cell
                .and_then(|c| read(ev.get(c)))
                .unwrap_or_else(|| shown.get());
            let step = |k: Key| match k {
                Key::Right | Key::Up => Some(now + 0.05),
                Key::Left | Key::Down => Some(now - 0.05),
                Key::PageUp => Some(now + 0.2),
                Key::PageDown => Some(now - 0.2),
                Key::Home => Some(0.0),
                Key::End => Some(1.0),
                _ => None,
            };
            let rtl = ev.reads_rtl();
            let key_dir = match key.key {
                Key::Right if rtl => Key::Left,
                Key::Left if rtl => Key::Right,
                k => k,
            };
            if let Some(to) = step(key_dir) {
                ev.stop_propagation();
                seek(ev, to);
            }
        });
    }
}

/// Bars swelling with a voice heard, rippling while it speaks. Construct
/// one with [`voice_wave`]. Invalidation: a bound cell's change marks the
/// wave `PAINT`.
pub struct VoiceWave {
    level: f32,
    bars: u16,
    ink: MeterInk,
    label: Option<String>,
    size: Sizing,
    cell: Option<StateId>,
}

/// A voice wave of five bars hearing `level` (`0` to `1`).
pub fn voice_wave(level: f32) -> VoiceWave {
    VoiceWave {
        level,
        bars: 5,
        ink: METER_INK,
        label: None,
        size: Sizing {
            width: Length::Fit,
            height: Length::Fit,
        },
        cell: None,
    }
}

impl VoiceWave {
    /// Draw `bars` bars.
    pub fn bars(mut self, bars: u16) -> Self {
        self.bars = bars.max(1);
        self
    }

    /// Draw its bars in `color`.
    pub fn color(mut self, color: Rgba) -> Self {
        self.ink.fill = color;
        self
    }

    /// Name it for assistive technology.
    pub fn label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Set its own size request within its parent (defaults to `Fit`: a
    /// bar a 12-point column, 28 tall).
    pub fn size(mut self, size: Sizing) -> Self {
        self.size = size;
        self
    }

    /// Hear the level float cell `cell` holds, following it as it changes.
    pub fn bind(mut self, cell: StateId) -> Self {
        self.cell = Some(cell);
        self
    }
}

impl Component for VoiceWave {
    fn build(&self, cx: &mut BuildCx<'_>) {
        let natural = Vec2::new(12.0 * f32::from(self.bars), 28.0);
        let meter = Meter::voice(self.ink, natural, self.bars, self.level);
        let semantics = Semantics {
            label: self.label.clone(),
            ..Semantics::role(Role::Image)
        };
        let bound = self.cell.map(|c| (c, ranged(0.0, 1.0)));
        build_meter(cx, (self.size, meter, self.level), semantics, None, bound);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use viso_ui::{
        BindingTable, EffectStore, KeyEvent, Modifiers, NodeId, SemanticProjector, StateStore,
        TextEdits, VirtualLists, run_structure_hooks,
    };

    struct Rx {
        store: NodeStore,
        states: StateStore,
        bindings: BindingTable,
        lists: VirtualLists,
        text_edits: TextEdits,
        projectors: SemanticProjector,
    }

    impl Rx {
        fn new() -> Self {
            Rx {
                store: NodeStore::new(),
                states: StateStore::new(),
                bindings: BindingTable::new(),
                lists: VirtualLists::new(),
                text_edits: TextEdits::new(),
                projectors: SemanticProjector::new(),
            }
        }

        fn build(&mut self, make: impl FnOnce(&mut BuildCx<'_>) -> Box<dyn Component>) -> NodeId {
            let mut cx = BuildCx::with_reactive(
                &mut self.store,
                &mut self.states,
                &mut self.bindings,
                &mut self.lists,
                &mut self.text_edits,
                &mut self.projectors,
            );
            let c = make(&mut cx);
            c.build(&mut cx);
            cx.root().expect("a root")
        }

        fn flush(&mut self, changed: StateId) {
            run_structure_hooks(
                &mut self.store,
                &mut self.states,
                &mut self.bindings,
                &mut EffectStore::new(),
                &mut self.lists,
                &[changed],
            );
        }

        fn key(&mut self, id: NodeId, key: Key) {
            let ev = KeyEvent {
                key,
                logical: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::default(),
            };
            let mut handler = self.store.take_key_handler(id).expect("key handler");
            {
                let mut cx = EventCx::__new_key(&mut self.states, &self.bindings, &ev);
                handler(&mut cx);
            }
            self.store.restore_key_handler(id, handler);
        }
    }

    #[test]
    fn a_bound_level_follows_its_cell_and_reports_its_reading() {
        let mut rx = Rx::new();
        let mut cell = None;
        let id = rx.build(|cx| {
            let c = cx.state(StateValue::Float(-60.0));
            cell = Some(c);
            Box::new(level_meter(-60.0).range(-60.0, 0.0).label("Input").bind(c))
        });
        let cell = cell.unwrap();
        let semantics = rx.store.semantics(id).unwrap();
        assert_eq!(semantics.role, Role::ProgressIndicator);
        assert_eq!(semantics.label.as_deref(), Some("Input"));
        rx.states.set(cell, StateValue::Float(-6.0));
        rx.flush(cell);
        let m = rx.store.meter(id).unwrap();
        assert!((m.shown - 0.9).abs() < 1e-5, "{}", m.shown);
        assert_eq!(
            rx.store.semantic_state(id),
            Some(SemanticState::number(-6.0, -60.0, 0.0))
        );
        rx.states.set(cell, StateValue::Float(-30.0));
        rx.flush(cell);
        assert!(rx.store.is_metering(), "it falls");
        rx.store.tick_meters(Duration::from_millis(50));
        let m = rx.store.meter(id).unwrap();
        assert!(m.shown < 0.9 && m.shown > 0.5);
    }

    #[test]
    fn a_needle_reads_its_range_and_a_voice_is_an_image() {
        let mut rx = Rx::new();
        let id = rx.build(|_| Box::new(needle_meter(60.0).range(0.0, 120.0).label("Speed")));
        assert_eq!(rx.store.meter(id).unwrap().value, 0.5);
        assert_eq!(
            rx.store.semantic_state(id),
            Some(SemanticState::number(60.0, 0.0, 120.0))
        );
        let mut rx = Rx::new();
        let id = rx.build(|_| Box::new(voice_wave(0.4).bars(7).label("Listening")));
        assert_eq!(rx.store.semantics(id).unwrap().role, Role::Image);
        assert!(matches!(
            rx.store.meter(id).unwrap().kind,
            MeterKind::Voice { bars: 7 }
        ));
        assert!(!rx.store.focusable(id));
    }

    #[test]
    fn a_seekable_wave_is_a_slider_the_keys_step() {
        let seen = Rc::new(std::cell::Cell::new(f32::NAN));
        let s = seen.clone();
        let mut rx = Rx::new();
        let mut cell = None;
        let peaks = Arc::new(WavePeaks::from_samples(&[0.5; 64]));
        let id = rx.build(|cx| {
            let c = cx.state(StateValue::Float(0.5));
            cell = Some(c);
            Box::new(
                waveform(peaks)
                    .label("Message")
                    .bind(c)
                    .on_seek(move |_, to| s.set(to)),
            )
        });
        assert!(rx.store.focusable(id));
        assert_eq!(rx.store.semantics(id).unwrap().role, Role::Slider);
        rx.key(id, Key::Right);
        assert!((seen.get() - 0.55).abs() < 1e-5);
        rx.key(id, Key::Home);
        assert_eq!(seen.get(), 0.0);
        let cell = cell.unwrap();
        rx.states.set(cell, StateValue::Float(0.0));
        rx.flush(cell);
        assert_eq!(rx.store.meter(id).unwrap().shown, 0.0);
        assert_eq!(rx.store.semantic_state(id), Some(wave_state(0.0)));
    }
}
