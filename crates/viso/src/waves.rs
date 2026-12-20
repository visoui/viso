//! The standard `Waveform` and `VoiceWave` widgets a `.vs` view names: the
//! [`Waveform`](viso_widgets::Waveform) and
//! [`VoiceWave`](viso_widgets::VoiceWave) meters, built in Rust for the
//! view.
//!
//! A waveform draws the envelope of its `samples`, the part `played` lit; a
//! seekable one is a slider, a press, a drag or a key seeking to the point
//! it names, reported as `played_changed`. A voice wave's bars swell with
//! the `level` it hears. Each holds what changes often — how much has
//! played, the level — in a float cell its meter follows, so a new value
//! repaints its one node with no rebuild; new samples or a new look build
//! it again.

use std::sync::Arc;

use viso_behavior::Value;
use viso_ui::{
    BuildCx, Component, MeterInk, NodeId, Rgba, Sizing, StateId, StateValue, StructureCx, WavePeaks,
};
use viso_view::{RustWidget, WidgetEvents, WidgetImpl};
use viso_widgets::{voice_wave, waveform};

use crate::rebuild::{build_again, retext};

/// The standard `Waveform` widget's implementation.
pub(crate) const WAVEFORM: WidgetImpl = WidgetImpl {
    name: "Waveform",
    new: || Box::<Wave>::default(),
};

/// The standard `VoiceWave` widget's implementation.
pub(crate) const VOICE_WAVE: WidgetImpl = WidgetImpl {
    name: "VoiceWave",
    new: || Box::<Voice>::default(),
};

/// A waveform's own properties' places, as the schema declares them.
const SAMPLES: usize = 0;
const PLAYED: usize = 1;
const SEEKABLE: usize = 2;
const BAR: usize = 3;
const GAP: usize = 4;
const WAVE_TINT: usize = 5;
const WAVE_LABEL: usize = 6;

/// A waveform's own events' places.
const PLAYED_CHANGED: usize = 0;

/// A voice wave's own properties' places.
const LEVEL: usize = 0;
const BARS: usize = 1;
const VOICE_TINT: usize = 2;
const VOICE_LABEL: usize = 3;

/// A `Color` value as a color, `None` for none.
fn tint(value: &Value) -> Option<Rgba> {
    value.as_int().map(Rgba::from_packed)
}

/// An `F32` value `0` to `1`.
fn fraction(value: &Value) -> f32 {
    value.as_float().map_or(0.0, |v| v.clamp(0.0, 1.0) as f32)
}

/// Writes `value` to `cell`, if built.
fn show(cx: &mut StructureCx<'_>, cell: Option<StateId>, value: f32) {
    if let Some(cell) = cell {
        cx.states.set(cell, StateValue::Float(value));
    }
}

/// One waveform a view shows.
struct Wave {
    peaks: Arc<WavePeaks>,
    played: f32,
    seekable: bool,
    bars: (f32, f32),
    tint: Option<Rgba>,
    label: Option<String>,
    cell: Option<StateId>,
    node: Option<NodeId>,
    events: Option<WidgetEvents>,
    /// Whether a property the last round gave builds it again.
    stale: bool,
}

impl Default for Wave {
    fn default() -> Self {
        Wave {
            peaks: Arc::new(WavePeaks::from_samples(&[])),
            played: 0.0,
            seekable: false,
            bars: (2.0, 2.0),
            tint: None,
            label: None,
            cell: None,
            node: None,
            events: None,
            stale: false,
        }
    }
}

impl Wave {
    fn make(&mut self, cx: &mut BuildCx<'_>) {
        let cell = cx.state(StateValue::Float(self.played));
        let mut ink = MeterInk::THEME;
        ink.fill = self.tint.unwrap_or(ink.fill);
        let mut wave = waveform(Arc::clone(&self.peaks))
            .played(self.played)
            .bars(self.bars.0, self.bars.1)
            .ink(ink)
            .size(Sizing::fill())
            .bind(cell);
        if let Some(label) = &self.label {
            wave = wave.label(label.as_str());
        }
        if self.seekable {
            let events = self.events.clone();
            wave = wave.on_seek(move |ev, at| {
                if let Some(events) = events.as_ref().filter(|e| e.handles(PLAYED_CHANGED)) {
                    events.fire(ev, PLAYED_CHANGED, Value::Float(f64::from(at)));
                }
            });
        }
        wave.build(cx);
        self.cell = Some(cell);
    }
}

impl RustWidget for Wave {
    fn build(&mut self, cx: &mut BuildCx<'_>, node: NodeId, events: &WidgetEvents) {
        self.node = Some(node);
        self.events = Some(events.clone());
        self.make(cx);
    }

    fn set(&mut self, cx: &mut StructureCx<'_>, property: usize, value: &Value) {
        let dp = |v: &Value| v.as_float().map_or(0.0, |v| v.max(0.0) as f32);
        let again = match property {
            SAMPLES => {
                let samples: Vec<f32> = match value {
                    Value::List(items) => items
                        .iter()
                        .filter_map(Value::as_float)
                        .map(|v| v as f32)
                        .collect(),
                    _ => Vec::new(),
                };
                self.peaks = Arc::new(WavePeaks::from_samples(&samples));
                true
            }
            PLAYED => {
                self.played = fraction(value);
                show(cx, self.cell, self.played);
                false
            }
            SEEKABLE => {
                let on = value.as_int().is_some_and(|n| n != 0);
                on != std::mem::replace(&mut self.seekable, on)
            }
            BAR => dp(value) != std::mem::replace(&mut self.bars.0, dp(value)),
            GAP => dp(value) != std::mem::replace(&mut self.bars.1, dp(value)),
            WAVE_TINT => tint(value) != std::mem::replace(&mut self.tint, tint(value)),
            WAVE_LABEL => retext(&mut self.label, value),
            _ => false,
        };
        self.stale |= again;
    }

    fn settled(&mut self, cx: &mut StructureCx<'_>) {
        if std::mem::take(&mut self.stale)
            && let Some(node) = self.node
        {
            build_again(cx, node, |cx| self.make(cx));
        }
    }
}

/// One voice wave a view shows.
#[derive(Default)]
struct Voice {
    level: f32,
    bars: Option<u16>,
    tint: Option<Rgba>,
    label: Option<String>,
    cell: Option<StateId>,
    node: Option<NodeId>,
    /// Whether a property the last round gave builds it again.
    stale: bool,
}

impl Voice {
    fn make(&mut self, cx: &mut BuildCx<'_>) {
        let cell = cx.state(StateValue::Float(self.level));
        let mut wave = voice_wave(self.level)
            .bars(self.bars.unwrap_or(5))
            .bind(cell);
        if let Some(tint) = self.tint {
            wave = wave.color(tint);
        }
        if let Some(label) = &self.label {
            wave = wave.label(label.as_str());
        }
        wave.build(cx);
        self.cell = Some(cell);
    }
}

impl RustWidget for Voice {
    fn build(&mut self, cx: &mut BuildCx<'_>, node: NodeId, _: &WidgetEvents) {
        self.node = Some(node);
        self.make(cx);
    }

    fn set(&mut self, cx: &mut StructureCx<'_>, property: usize, value: &Value) {
        let again = match property {
            LEVEL => {
                self.level = fraction(value);
                show(cx, self.cell, self.level);
                false
            }
            BARS => {
                let bars = value.as_int().map(|n| n.clamp(1, 64) as u16);
                bars != std::mem::replace(&mut self.bars, bars)
            }
            VOICE_TINT => tint(value) != std::mem::replace(&mut self.tint, tint(value)),
            VOICE_LABEL => retext(&mut self.label, value),
            _ => false,
        };
        self.stale |= again;
    }

    fn settled(&mut self, cx: &mut StructureCx<'_>) {
        if std::mem::take(&mut self.stale)
            && let Some(node) = self.node
        {
            build_again(cx, node, |cx| self.make(cx));
        }
    }
}
