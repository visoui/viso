//! Game input per tick: the [`InputLatch`] that turns device events into
//! action edges through a package's bindings, and the frozen `InputSnapshot`
//! each tick reads.
//!
//! An action's `pressed`/`released` edge belongs to the first tick that runs
//! after it and is seen by that tick only: a frame that runs no tick keeps it
//! for the next, a frame that runs several delivers it once. `held` and the
//! move and analog axes hold one value for every tick of a frame. A snapshot
//! keeps only action and axis values, never raw keys, so a recorded input tape
//! does not depend on the bindings.
//!
//! An analog axis travels as an `i16`, its value times 32767: a tick reads
//! the same value on every peer and every replay.

use alloc::boxed::Box;
use alloc::vec;
use core::cell::Cell;

use viso_behavior::input::{
    Action, InputAxis, InputBindings, InputSchema, Key, PadButton, PadStick, TouchButton, set_bit,
};
use viso_behavior::native::{NativeFunction, NativeObject, Obj};

use super::tape::TapeChange;

/// A set of action bits.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct Bits(Box<[u64]>);

impl Bits {
    fn new(len: usize) -> Bits {
        Bits(vec![0; len.div_ceil(64)].into())
    }

    fn set(&mut self, i: u32) {
        let i = i as usize;
        if let Some(w) = self.0.get_mut(i / 64) {
            *w |= 1 << (i % 64);
        }
    }

    fn clear(&mut self) {
        self.0.fill(0);
    }

    fn put(&mut self, i: u32, on: bool) {
        let i = i as usize;
        if let Some(w) = self.0.get_mut(i / 64) {
            set_bit(w, (i % 64) as u32, on);
        }
    }
}

/// The device state the host reports and the action edges it implies since
/// the last tick.
#[derive(Debug, Clone)]
pub(crate) struct InputLatch {
    bindings: InputBindings,
    keys: u64,
    pads: u32,
    touches: u8,
    sticks: [(f64, f64); 2],
    /// The host's analog axes past the look stick's two, by
    /// [`InputAxis::analog`] less 2.
    axes: [f64; InputAxis::ANALOG - 2],
    held: Bits,
    scratch: Bits,
    pressed: Bits,
    released: Bits,
    /// The move vector a tape set, once a tape feeds the latch: device state
    /// then moves nothing.
    fed: Option<(f64, f64)>,
    /// The analog axes a tape set, read while `fed` is set.
    fed_analog: [i16; InputAxis::ANALOG],
}

impl InputLatch {
    /// A latch over `schema`, nothing held.
    pub(crate) fn new(schema: &InputSchema) -> InputLatch {
        let len = schema.actions.len();
        InputLatch {
            bindings: schema.bindings.clone(),
            keys: 0,
            pads: 0,
            touches: 0,
            sticks: [(0.0, 0.0); 2],
            axes: [0.0; InputAxis::ANALOG - 2],
            held: Bits::new(len),
            scratch: Bits::new(len),
            pressed: Bits::new(len),
            released: Bits::new(len),
            fed: None,
            fed_analog: [0; InputAxis::ANALOG],
        }
    }

    /// Applies a tape's change, its action an index of this latch's schema;
    /// from then on the tape alone moves the latch.
    pub(crate) fn apply(&mut self, change: TapeChange) {
        let moved = self.fed.unwrap_or_default();
        self.fed = Some(moved);
        match change {
            TapeChange::Press(a) => {
                self.held.put(a, true);
                self.pressed.set(a);
            }
            TapeChange::Release(a) => {
                self.held.put(a, false);
                self.released.set(a);
            }
            TapeChange::Set(a, on) => self.held.put(a, on),
            TapeChange::Move(x, y) => self.fed = Some((x, y)),
            TapeChange::Analog(axis, value) => {
                if let Some(v) = self.fed_analog.get_mut(usize::from(axis)) {
                    *v = value;
                }
            }
        }
    }

    /// Whether the bindings use `key`.
    pub(crate) fn binds_key(&self, key: Key) -> bool {
        self.bindings.binds_key(key)
    }

    pub(crate) fn key(&mut self, key: Key, down: bool) {
        set_bit(&mut self.keys, key as u32, down);
        self.update();
    }

    pub(crate) fn pad(&mut self, button: PadButton, down: bool) {
        set_bit(&mut self.pads, button as u32, down);
        self.update();
    }

    pub(crate) fn pads(&mut self, held: u32) {
        let held = held & ((1 << PadButton::VARIANTS.len()) - 1);
        if held != self.pads {
            self.pads = held;
            self.update();
        }
    }

    pub(crate) fn touch(&mut self, button: TouchButton, down: bool) {
        set_bit(&mut self.touches, button as u32, down);
        self.update();
    }

    pub(crate) fn stick(&mut self, stick: PadStick, x: f64, y: f64) {
        let finite = |v: f64| {
            if v.is_finite() {
                v.clamp(-1.0, 1.0)
            } else {
                0.0
            }
        };
        self.sticks[stick as usize] = (finite(x), finite(y));
    }

    /// Sets analog axis `axis` past the look stick, held to `-1..=1`; the
    /// move and look axes come from the keys and sticks.
    pub(crate) fn axis(&mut self, axis: InputAxis, value: f64) {
        let Some(i) = axis.analog().and_then(|i| i.checked_sub(2)) else {
            return;
        };
        self.axes[i] = if value.is_finite() {
            value.clamp(-1.0, 1.0)
        } else {
            0.0
        };
    }

    /// Maps the same device state through `schema` from now on: what is down
    /// is held under the new map, without an edge.
    pub(crate) fn remap(&mut self, schema: &InputSchema) {
        let held = (self.keys, self.pads, self.touches, self.sticks, self.axes);
        *self = InputLatch::new(schema);
        (self.keys, self.pads, self.touches, self.sticks, self.axes) = held;
        self.update();
        self.pressed.clear();
    }

    /// Releases every key, button and stick, as when the game loses focus.
    pub(crate) fn release_all(&mut self) {
        self.keys = 0;
        self.pads = 0;
        self.touches = 0;
        self.sticks = [(0.0, 0.0); 2];
        self.axes = [0.0; InputAxis::ANALOG - 2];
        self.update();
    }

    /// Recomputes which actions are held, latching each change as an edge;
    /// nothing while a tape feeds the latch.
    fn update(&mut self) {
        if self.fed.is_some() {
            return;
        }
        let next = &mut self.scratch;
        next.clear();
        let b = &self.bindings;
        let keys = b.keys.iter().filter(|k| self.keys >> k.0 as u32 & 1 == 1);
        let pads = b.pads.iter().filter(|p| self.pads >> p.0 as u32 & 1 == 1);
        let touches = b
            .touches
            .iter()
            .filter(|t| self.touches >> t.0 as u32 & 1 == 1);
        keys.map(|k| k.1)
            .chain(pads.map(|p| p.1))
            .chain(touches.map(|t| t.1))
            .for_each(|a| next.set(a.0));
        for (i, (new, old)) in next.0.iter().zip(self.held.0.iter_mut()).enumerate() {
            self.pressed.0[i] |= new & !*old;
            self.released.0[i] |= *old & !new;
            *old = *new;
        }
    }

    /// The move vector: the keys plus the stick past its dead zone, no longer
    /// than 1.
    fn move_axes(&self) -> (f64, f64) {
        if let Some(fed) = self.fed {
            return fed;
        }
        let Some(source) = self.bindings.move_axes else {
            return (0.0, 0.0);
        };
        let key = |k: Key| f64::from(u8::from(self.keys >> k as u32 & 1 == 1));
        let keys = source.keys;
        let (kx, ky) = (
            key(keys.right) - key(keys.left),
            key(keys.up) - key(keys.down),
        );
        let (sx, sy) = self.past_dead_zone(source.stick);
        let (x, y) = (kx + sx, ky + sy);
        let length = libm::hypot(x, y);
        if length > 1.0 {
            (x / length, y / length)
        } else {
            (x, y)
        }
    }

    /// Stick `stick` past the bindings' dead zone, rescaled to reach 1.
    fn past_dead_zone(&self, stick: PadStick) -> (f64, f64) {
        let (sx, sy) = self.sticks[stick as usize];
        let dead = self.bindings.dead_zone;
        let length = libm::hypot(sx, sy);
        let scale = if length <= dead {
            0.0
        } else {
            ((length - dead) / (1.0 - dead)).min(1.0) / length
        };
        (sx * scale, sy * scale)
    }

    /// The analog axes as a tick reads them: the right stick past the dead
    /// zone, then the host's axes.
    fn analog(&self) -> [i16; InputAxis::ANALOG] {
        if self.fed.is_some() {
            return self.fed_analog;
        }
        let (lx, ly) = self.past_dead_zone(PadStick::Right);
        let mut out = [0; InputAxis::ANALOG];
        out[0] = quantize(lx);
        out[1] = quantize(ly);
        for (o, &v) in out[2..].iter_mut().zip(&self.axes) {
            *o = quantize(v);
        }
        out
    }

    /// Freezes the state into `snapshot` for one tick, handing it the edges
    /// latched since the last.
    pub(crate) fn deliver(&mut self, snapshot: &InputSnapshot) {
        let words = snapshot
            .held
            .iter()
            .zip(&snapshot.pressed)
            .zip(&snapshot.released);
        for (i, ((held, pressed), released)) in words.enumerate() {
            held.set(self.held.0[i]);
            pressed.set(self.pressed.0[i]);
            released.set(self.released.0[i]);
        }
        let (x, y) = self.move_axes();
        snapshot.axes.x.set(x);
        snapshot.axes.y.set(y);
        for (cell, v) in snapshot.analog.iter().zip(self.analog()) {
            cell.set(v);
        }
        self.pressed.clear();
        self.released.clear();
    }
}

impl InputLatch {
    /// The state frozen for one tick as one player's [`TickInput`] (the
    /// first 64 actions), handing it the edges latched since the last.
    pub(crate) fn take(&mut self) -> TickInput {
        let word = |b: &Bits| b.0.first().copied().unwrap_or(0);
        let (x, y) = self.move_axes();
        let input = TickInput {
            held: word(&self.held),
            pressed: word(&self.pressed),
            released: word(&self.released),
            axes: [x.to_bits(), y.to_bits()],
            analog: self.analog(),
        };
        self.pressed.clear();
        self.released.clear();
        input
    }
}

/// One player's input in one tick, as a rollback session exchanges it: the
/// actions held, pressed and released, one bit per action of the package's
/// input schema (at most 64), the move vector by its bits, and the analog
/// axes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct TickInput {
    /// The actions held.
    pub held: u64,
    /// The actions that went down since the previous tick.
    pub pressed: u64,
    /// The actions that went up since the previous tick.
    pub released: u64,
    /// The move vector's x and y, by their bits.
    pub axes: [u64; 2],
    /// The analog axes by [`InputAxis::analog`], each its value times 32767.
    pub analog: [i16; InputAxis::ANALOG],
}

impl TickInput {
    /// The move vector.
    pub fn move_axes(&self) -> (f64, f64) {
        (f64::from_bits(self.axes[0]), f64::from_bits(self.axes[1]))
    }

    /// The value of `axis`.
    pub fn axis(&self, axis: InputAxis) -> f64 {
        axis_value(self.move_axes(), &self.analog, axis)
    }

    /// The analog axes packed four to a word, as the wire carries them.
    pub fn analog_words(&self) -> [u64; InputAxis::ANALOG / 4] {
        let mut words = [0; InputAxis::ANALOG / 4];
        for (i, &v) in self.analog.iter().enumerate() {
            words[i / 4] |= u64::from(v as u16) << (i % 4 * 16);
        }
        words
    }

    /// Sets the analog axes from [`TickInput::analog_words`].
    pub fn set_analog_words(&mut self, words: [u64; InputAxis::ANALOG / 4]) {
        for (i, v) in self.analog.iter_mut().enumerate() {
            *v = (words[i / 4] >> (i % 4 * 16)) as u16 as i16;
        }
    }

    /// Whether `action`, one of the first 64, is held.
    pub fn held(&self, action: Action) -> bool {
        action.0 < 64 && self.held >> action.0 & 1 == 1
    }

    /// Whether `action`, one of the first 64, went down since the previous
    /// tick.
    pub fn pressed(&self, action: Action) -> bool {
        action.0 < 64 && self.pressed >> action.0 & 1 == 1
    }

    /// Whether `action`, one of the first 64, went up since the previous
    /// tick.
    pub fn released(&self, action: Action) -> bool {
        action.0 < 64 && self.released >> action.0 & 1 == 1
    }

    /// What the next tick most likely sees: the same actions held and the
    /// same axes, without edges.
    pub fn held_on(self) -> TickInput {
        TickInput {
            pressed: 0,
            released: 0,
            ..self
        }
    }
}

/// The input one tick sees, behind a borrowed `viso::game::InputSnapshot`
/// handle.
#[derive(Debug)]
pub struct InputSnapshot {
    held: Box<[Cell<u64>]>,
    pressed: Box<[Cell<u64>]>,
    released: Box<[Cell<u64>]>,
    axes: Obj<MoveAxes>,
    analog: [Cell<i16>; InputAxis::ANALOG],
}

impl InputSnapshot {
    /// A snapshot of `actions` actions, nothing held.
    pub(crate) fn new(actions: usize) -> InputSnapshot {
        let words = || (0..actions.div_ceil(64)).map(|_| Cell::new(0)).collect();
        InputSnapshot {
            held: words(),
            pressed: words(),
            released: words(),
            axes: Obj::new(MoveAxes::default()),
            analog: Default::default(),
        }
    }

    fn bit(words: &[Cell<u64>], action: Action) -> bool {
        let i = action.0 as usize;
        words
            .get(i / 64)
            .is_some_and(|w| w.get() >> (i % 64) & 1 == 1)
    }

    /// Whether `action` is held.
    pub fn held(&self, action: Action) -> bool {
        Self::bit(&self.held, action)
    }

    /// Whether `action` went down since the previous tick.
    pub fn pressed(&self, action: Action) -> bool {
        Self::bit(&self.pressed, action)
    }

    /// Whether `action` went up since the previous tick.
    pub fn released(&self, action: Action) -> bool {
        Self::bit(&self.released, action)
    }

    /// The move vector.
    pub fn move_axes(&self) -> (f64, f64) {
        (self.axes.x.get(), self.axes.y.get())
    }

    /// The analog axes by [`InputAxis::analog`], each its value times 32767.
    pub fn analog(&self) -> [i16; InputAxis::ANALOG] {
        self.analog.each_ref().map(Cell::get)
    }

    /// The value of `axis`.
    pub fn axis(&self, axis: InputAxis) -> f64 {
        axis_value(self.move_axes(), &self.analog(), axis)
    }

    /// Sets it to what `other`, a snapshot of as many actions, holds.
    pub(crate) fn copy_from(&self, other: &InputSnapshot) {
        for (to, from) in [
            (&self.held, &other.held),
            (&self.pressed, &other.pressed),
            (&self.released, &other.released),
        ] {
            for (t, f) in to.iter().zip(from.iter()) {
                t.set(f.get());
            }
        }
        self.axes.x.set(other.axes.x.get());
        self.axes.y.set(other.axes.y.get());
        for (to, from) in self.analog.iter().zip(&other.analog) {
            to.set(from.get());
        }
    }

    /// Sets it to `input`: the first 64 actions, nothing beyond.
    pub(crate) fn set(&self, input: &TickInput) {
        let words = [input.held, input.pressed, input.released];
        for (bits, word) in [&self.held, &self.pressed, &self.released]
            .into_iter()
            .zip(words)
        {
            for (i, w) in bits.iter().enumerate() {
                w.set(if i == 0 { word } else { 0 });
            }
        }
        let (x, y) = bounded(input.move_axes());
        self.axes.x.set(x);
        self.axes.y.set(y);
        for (to, &from) in self.analog.iter().zip(&input.analog) {
            to.set(from);
        }
    }

    /// What it holds, as one player's [`TickInput`] (the first 64 actions).
    pub fn read(&self) -> TickInput {
        let word = |bits: &[Cell<u64>]| bits.first().map_or(0, Cell::get);
        let (x, y) = self.move_axes();
        TickInput {
            held: word(&self.held),
            pressed: word(&self.pressed),
            released: word(&self.released),
            axes: [x.to_bits(), y.to_bits()],
            analog: self.analog(),
        }
    }
}

/// An analog value as a tick carries it: its value times 32767, a value that
/// is not finite 0.
pub(crate) fn quantize(v: f64) -> i16 {
    if v.is_finite() {
        libm::round(v.clamp(-1.0, 1.0) * 32767.0) as i16
    } else {
        0
    }
}

/// The value of an analog axis carried as `v`.
pub(crate) fn dequantize(v: i16) -> f64 {
    (f64::from(v) / 32767.0).max(-1.0)
}

fn axis_value(moved: (f64, f64), analog: &[i16; InputAxis::ANALOG], axis: InputAxis) -> f64 {
    match axis.analog() {
        Some(i) => dequantize(analog[i]),
        None if axis == InputAxis::MoveX => moved.0,
        None => moved.1,
    }
}

/// The move vector a tick runs on: an axis that is not finite is 0, and a
/// vector longer than 1 is cut to 1. One sampled here, a hair past 1 by
/// rounding at most, passes as it is.
fn bounded((x, y): (f64, f64)) -> (f64, f64) {
    let finite = |v: f64| if v.is_finite() { v } else { 0.0 };
    let (x, y) = (finite(x), finite(y));
    let length = libm::hypot(x, y);
    if length > 1.0 + 1e-9 {
        (x / length, y / length)
    } else {
        (x, y)
    }
}

impl NativeObject for InputSnapshot {
    const PATH: &'static str = "viso::game::InputSnapshot";
}

/// A move vector, behind a borrowed `viso::game::MoveAxes` handle.
#[derive(Debug, Default)]
pub struct MoveAxes {
    x: Cell<f64>,
    y: Cell<f64>,
}

impl NativeObject for MoveAxes {
    const PATH: &'static str = "viso::game::MoveAxes";
}

pub(super) static INPUT_SNAPSHOT_METHODS: [NativeFunction; 5] = [
    viso_behavior::native!(fn "pressed" |_cx, this: Obj<InputSnapshot>, action: Action| -> bool {
        Ok(this.pressed(action))
    })
    .pure()
    .realtime_safe(),
    viso_behavior::native!(fn "released" |_cx, this: Obj<InputSnapshot>, action: Action| -> bool {
        Ok(this.released(action))
    })
    .pure()
    .realtime_safe(),
    viso_behavior::native!(fn "held" |_cx, this: Obj<InputSnapshot>, action: Action| -> bool {
        Ok(this.held(action))
    })
    .pure()
    .realtime_safe(),
    viso_behavior::native!(fn "axis" |_cx, this: Obj<InputSnapshot>, axis: InputAxis| -> f32 {
        Ok(this.axis(axis) as f32)
    })
    .pure()
    .realtime_safe(),
    viso_behavior::native!(fn "move_axes" |_cx, this: Obj<InputSnapshot>| -> Obj<MoveAxes> {
        Ok(this.axes.clone())
    })
    .pure()
    .realtime_safe(),
];

pub(super) static MOVE_AXES_METHODS: [NativeFunction; 4] = [
    viso_behavior::native!(fn "x" |_cx, this: Obj<MoveAxes>| -> f32 { Ok(this.x.get() as f32) })
        .pure()
        .realtime_safe()
        .property(),
    viso_behavior::native!(fn "y" |_cx, this: Obj<MoveAxes>| -> f32 { Ok(this.y.get() as f32) })
        .pure()
        .realtime_safe()
        .property(),
    viso_behavior::native!(fn "length" |_cx, this: Obj<MoveAxes>| -> f32 {
        Ok(libm::hypot(this.x.get(), this.y.get()) as f32)
    })
    .pure()
    .realtime_safe(),
    viso_behavior::native!(fn "relative_to" |_cx, this: Obj<MoveAxes>, yaw: f64| -> Obj<MoveAxes> {
        let [x, y] = relative_to([this.x.get(), this.y.get()], yaw);
        Ok(Obj::new(MoveAxes {
            x: Cell::new(x),
            y: Cell::new(y),
        }))
    })
    .pure(),
];

/// The move vector `(x, y)` (right, forward) of a camera turned `yaw`
/// degrees, as a `CameraRig`'s yaw, in the world's (`+x`, `-z`): forward
/// walks the way the camera looks.
fn relative_to([x, y]: [f64; 2], yaw: f64) -> [f64; 2] {
    let (sin, cos) = libm::sincos(-yaw.to_radians());
    [x * cos - y * sin, x * sin + y * cos]
}

#[cfg(test)]
mod tests {
    use super::relative_to;

    fn close(a: [f64; 2], b: [f64; 2]) -> bool {
        (a[0] - b[0]).abs() < 1e-9 && (a[1] - b[1]).abs() < 1e-9
    }

    #[test]
    fn a_move_turns_with_the_camera_yaw_in_degrees() {
        // A camera at yaw 0 looks along -z: forward stays forward.
        assert!(close(relative_to([0.0, 1.0], 0.0), [0.0, 1.0]));
        // At yaw 90 it looks along +x, where forward now walks.
        assert!(close(relative_to([0.0, 1.0], 90.0), [1.0, 0.0]));
        assert!(close(relative_to([1.0, 0.0], 90.0), [0.0, -1.0]));
        assert!(close(relative_to([0.0, 1.0], 180.0), [0.0, -1.0]));
    }
}
