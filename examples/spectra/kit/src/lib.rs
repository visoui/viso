//! The Rust widgets the Spectra showcase names.
//!
//! `Beat` reports a beat at the first frame and every so often after.
//!
//! `Pace` reports the window's frame rate and frame times while it moves.
//!
//! `Swarm` keeps `count` shapes moving every frame, one of two ways. Rebuilt,
//! each frame computes every shape's place and hands the renderer a new
//! drawing of them all. Spun (`spin`), the shapes sit on rings drawn once,
//! and each ring turns by its place alone, so a frame rewrites no shape. It
//! reports its frame rate twice a second (`measured`), and how long building
//! a frame's shapes took (`built`, in milliseconds).

use std::any::Any;
use std::cell::RefCell;
use std::f32::consts::TAU;
use std::rc::Rc;
use std::time::{Duration, Instant};

use viso::native::{
    NativeLibrary, NativeWidget, RustWidget, Value, WidgetEvent, WidgetEvents, WidgetImpl,
    WidgetProperty,
};
use viso::render::{Border, Primitive, Quad, Rect, Rgba};
use viso::ui::{
    Alignment2D, BuildCx, Drawing, FrameClient, Key, Keyframe, Keyframes, Length, LookValue,
    NodeId, Repeat, Sizing, StackStyle, StateId, StateStore, StateValue, StructureCx, Vec2,
};

mod beat;
mod pace;

/// The package's native libraries: its widgets' schema.
pub static NATIVES: &[&NativeLibrary] = &[&SPECTRA];

/// The package's Rust widgets.
pub static WIDGETS: &[WidgetImpl] = &[
    WidgetImpl {
        name: "Swarm",
        new: || Box::<Swarm>::default(),
    },
    WidgetImpl {
        name: "Beat",
        new: || Box::<beat::Beat>::default(),
    },
    WidgetImpl {
        name: "Pace",
        new: || Box::<pace::Pace>::default(),
    },
];

static SPECTRA: NativeLibrary = NativeLibrary {
    path: "spectra",
    session: None,
    version: 1,
    functions: &[],
    types: &[],
    traits: &[],
    derives: &[],
    widgets: &[
        NativeWidget::rust("Swarm")
            .properties(&[&PROPERTIES])
            .events(&[&EVENTS]),
        NativeWidget::rust("Beat")
            .properties(&[&beat::PROPERTIES])
            .events(&[&beat::EVENTS]),
        NativeWidget::rust("Pace")
            .properties(&[&pace::PROPERTIES])
            .events(&[&pace::EVENTS]),
    ],
};

/// Its own properties, by place.
static PROPERTIES: [WidgetProperty; 2] = [
    WidgetProperty::new("count", "I64"),
    WidgetProperty::new("spin", "Bool"),
];
const COUNT: usize = 0;
const SPIN: usize = 1;

/// Its own events, by place.
static EVENTS: [WidgetEvent; 2] = [
    WidgetEvent::new("measured", "F32"),
    WidgetEvent::new("built", "F32"),
];
const MEASURED: usize = 0;
const BUILT: usize = 1;

/// The most shapes it keeps moving.
const MOST: usize = 100_000;
/// The rings spun shapes sit on.
const RINGS: usize = 36;
/// How long a frame rate is averaged over, in seconds.
const WINDOW: f64 = 0.5;

/// A swarm, once built.
#[derive(Default)]
pub struct Swarm {
    shared: Option<Rc<RefCell<Shared>>>,
}

/// What the widget, its frame client and its hook share.
struct Shared {
    count: usize,
    spin: bool,
    /// Seconds it has moved for.
    time: f64,
    /// Each rebuilt shape's orbit.
    orbits: Vec<Orbit>,
    /// The node rebuilt shapes draw in.
    field: NodeId,
    /// The ring nodes spun shapes draw in.
    rings: Vec<NodeId>,
    /// The cell a frame bumps for the hook to rebuild.
    tick: StateId,
    events: WidgetEvents,
    /// Frames and seconds counted toward the next rate.
    frames: u32,
    elapsed: f64,
    /// Building time counted toward the next report, in seconds.
    building: f64,
    builds: u32,
    /// Readings waiting to be reported: frames a second, milliseconds a build.
    rate: Option<f32>,
    cost: Option<f32>,
}

/// Where one rebuilt shape goes: round an ellipse, wobbling.
#[derive(Clone, Copy)]
struct Orbit {
    radius: f32,
    phase: f32,
    speed: f32,
    wobble: f32,
    size: f32,
    color: Rgba,
}

/// A number in `[0, 1)` from `i` and `salt`, the same every run.
fn hash(i: u32, salt: u32) -> f32 {
    let mut h = i.wrapping_mul(0x9e37_79b9) ^ salt.wrapping_mul(0x85eb_ca6b);
    h ^= h >> 16;
    h = h.wrapping_mul(0x7feb_352d);
    h ^= h >> 15;
    h = h.wrapping_mul(0x846c_a68b);
    h ^= h >> 16;
    (h >> 8) as f32 / (1u32 << 24) as f32
}

/// A bright color at `hue` turns round the wheel, `alpha` opaque.
fn hue(hue: f32, alpha: f32) -> Rgba {
    let h = hue.rem_euclid(1.0) * 6.0;
    let x = 1.0 - (h % 2.0 - 1.0).abs();
    let (r, g, b) = match h as u32 {
        0 => (1.0, x, 0.0),
        1 => (x, 1.0, 0.0),
        2 => (0.0, 1.0, x),
        3 => (0.0, x, 1.0),
        4 => (x, 0.0, 1.0),
        _ => (1.0, 0.0, x),
    };
    // Softened toward white, then into linear light.
    let soft = |c: f32| (0.35 + 0.65 * c).powf(2.2);
    Rgba::new(soft(r), soft(g), soft(b), alpha)
}

fn orbit(i: u32) -> Orbit {
    let radius = 30.0 + 360.0 * hash(i, 1).sqrt();
    let dir = if i.is_multiple_of(2) { 1.0 } else { -1.0 };
    Orbit {
        radius,
        phase: hash(i, 2) * TAU,
        speed: dir * (0.12 + 0.5 * hash(i, 3)) * (90.0 / radius).sqrt(),
        wobble: 4.0 + 16.0 * hash(i, 4),
        size: 1.5 + 3.5 * hash(i, 5) * hash(i, 5),
        color: hue(0.55 + radius / 900.0 + 0.12 * hash(i, 6), 0.9),
    }
}

/// Ring `k`'s radius, in dp.
fn ring_radius(k: usize) -> f32 {
    40.0 + k as f32 * 10.0
}

/// How many of `count` shapes ring `k` holds: a share by its length.
fn ring_share(count: usize, k: usize) -> usize {
    let total: f32 = (0..RINGS).map(ring_radius).sum();
    let before: f32 = (0..k).map(ring_radius).sum();
    let at = |len: f32| (count as f32 * len / total).round() as usize;
    at(before + ring_radius(k)) - at(before)
}

/// The drawing of ring `k` holding `n` shapes, in a box its diameter plus a
/// margin across.
fn ring_drawing(k: usize, n: usize) -> (Drawing, f32) {
    let r = ring_radius(k);
    let side = 2.0 * r + 16.0;
    let c = side * 0.5;
    let size = 2.0 + 2.5 * hash(k as u32, 9);
    let prims: Vec<Primitive> = (0..n)
        .map(|i| {
            let a = i as f32 / n.max(1) as f32 * TAU;
            // A gentle wave along the ring, so a turn is seen.
            let lift = 5.0 * (a * (3 + k % 4) as f32).sin();
            let (x, y) = (c + (r + lift) * a.cos(), c + (r + lift) * a.sin());
            let tint = 0.5 + k as f32 / RINGS as f32 * 0.5 + 0.08 * (a * 2.0).sin();
            dot(x, y, size, hue(tint, 0.9))
        })
        .collect();
    (Drawing::new(prims, Vec2::new(side, side)), side)
}

/// A round dot of diameter `size` centred on `(x, y)`.
fn dot(x: f32, y: f32, size: f32, color: Rgba) -> Primitive {
    Primitive::Quad(Quad {
        rect: Rect {
            x: x - size * 0.5,
            y: y - size * 0.5,
            w: size,
            h: size,
        },
        color,
        radius: size * 0.5,
        border: Border::NONE,
    })
}

impl Shared {
    /// Rebuilds the field's drawing for the time now, in a box `w` by `h`.
    fn rebuild(&mut self, w: f32, h: f32) -> Drawing {
        let started = Instant::now();
        let t = self.time as f32;
        let (cx, cy) = (w * 0.5, h * 0.5);
        let squash = 0.62;
        let prims: Vec<Primitive> = self.orbits[..self.count]
            .iter()
            .map(|o| {
                let a = o.phase + o.speed * t;
                let x = cx + o.radius * a.cos() + o.wobble * (3.0 * a + t).sin();
                let y = cy + squash * o.radius * a.sin() + o.wobble * (2.0 * a - 0.7 * t).cos();
                dot(x, y, o.size, o.color)
            })
            .collect();
        let drawing = Drawing::new(prims, Vec2::ZERO);
        self.building += started.elapsed().as_secs_f64();
        self.builds += 1;
        drawing
    }

    /// Shows `count` shapes on the rings.
    fn fill_rings(&self, cx: &mut StructureCx<'_>) {
        for (k, &ring) in self.rings.iter().enumerate() {
            let (drawing, _) = ring_drawing(k, ring_share(self.count, k));
            cx.store.set_drawing(ring, drawing);
        }
    }

    /// Shows the way it moves now.
    fn show(&self, cx: &mut StructureCx<'_>) {
        cx.store.set_hidden(self.field, self.spin);
        for &ring in &self.rings {
            cx.store.set_hidden(ring, !self.spin);
        }
        if self.spin {
            self.fill_rings(cx);
        } else {
            cx.store.set_drawing(
                self.field,
                Drawing::new(Vec::<Primitive>::new(), Vec2::ZERO),
            );
        }
    }
}

/// The swarm's clock, advanced by the window's frame loop.
struct Clock(Rc<RefCell<Shared>>);

impl FrameClient for Clock {
    fn frame(&mut self, dt: f64) {
        let mut s = self.0.borrow_mut();
        s.time += dt;
        s.frames += 1;
        s.elapsed += dt;
        if s.elapsed >= WINDOW {
            s.rate = Some((f64::from(s.frames) / s.elapsed) as f32);
            if s.builds > 0 {
                s.cost = Some((s.building / f64::from(s.builds) * 1000.0) as f32);
            }
            (s.frames, s.elapsed, s.building, s.builds) = (0, 0.0, 0.0, 0);
        }
    }

    fn key(&mut self, _key: Key, _pressed: bool) -> bool {
        false
    }

    fn release_input(&mut self) {}

    fn wants_frame(&self) -> bool {
        true
    }

    fn settle(&mut self, states: &mut StateStore) {
        let (tick, frame, events, rate, cost) = {
            let mut s = self.0.borrow_mut();
            let frame = ((s.time * 1000.0) as i64 % i64::from(i32::MAX)) as i32;
            (
                s.tick,
                frame,
                s.events.clone(),
                s.rate.take(),
                s.cost.take(),
            )
        };
        states.set(tick, StateValue::Int(frame));
        if let Some(rate) = rate {
            events.fire(states, MEASURED, Value::Float(f64::from(rate)));
        }
        if let Some(cost) = cost {
            events.fire(states, BUILT, Value::Float(f64::from(cost)));
        }
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

impl RustWidget for Swarm {
    fn build(&mut self, cx: &mut BuildCx<'_>, node: NodeId, events: &WidgetEvents) {
        let fill = Sizing {
            width: Length::Fill { weight: 1.0 },
            height: Length::Fill { weight: 1.0 },
        };
        let mut field = None;
        let mut rings = Vec::with_capacity(RINGS);
        cx.stack(
            StackStyle {
                align: Alignment2D::Center,
                size: fill,
                ..StackStyle::default()
            },
            |cx| {
                field = Some(cx.drawing(fill, Drawing::new(Vec::<Primitive>::new(), Vec2::ZERO)));
                for k in 0..RINGS {
                    let (drawing, side) = ring_drawing(k, 0);
                    let size = Sizing {
                        width: Length::Fixed(side),
                        height: Length::Fixed(side),
                    };
                    rings.push(cx.drawing(size, drawing).id());
                }
            },
        );
        let field = field.expect("built").id();
        let events = events.clone();
        cx.structure(|s| {
            let tick = s.states.alloc(StateValue::Int(0));
            let shared = Rc::new(RefCell::new(Shared {
                count: 0,
                spin: false,
                time: 0.0,
                orbits: Vec::new(),
                field,
                rings: rings.clone(),
                tick,
                events,
                frames: 0,
                elapsed: 0.0,
                building: 0.0,
                builds: 0,
                rate: None,
                cost: None,
            }));
            // Each ring turns its own way at its own pace, forever.
            for (k, &ring) in rings.iter().enumerate() {
                s.store.set_transform_origin(ring, Alignment2D::Center);
                let turn = if k % 2 == 0 { TAU } else { -TAU };
                let period = Duration::from_secs_f32(8.0 + 2.5 * k as f32);
                let spin = Keyframes::new(
                    period,
                    [
                        Keyframe::new(0.0, LookValue::Rotation(0.0)),
                        Keyframe::new(1.0, LookValue::Rotation(turn)),
                    ],
                )
                .repeat(Repeat::Forever);
                s.store.play(ring, spin, None);
            }
            let hook = Rc::clone(&shared);
            s.store.add_structure_hook(field, [tick], move |s, _| {
                let mut shared = hook.borrow_mut();
                if shared.spin || !s.store.arena().is_live(shared.field) {
                    return;
                }
                let r = s.store.bounds(shared.field);
                let drawing = shared.rebuild(r.w, r.h);
                s.store.set_drawing(shared.field, drawing);
            });
            s.store
                .add_frame_client(node, Rc::new(RefCell::new(Clock(Rc::clone(&shared)))));
            shared.borrow().show(s);
            self.shared = Some(shared);
        });
    }

    fn set(&mut self, cx: &mut StructureCx<'_>, property: usize, value: &Value) {
        let Some(shared) = &self.shared else { return };
        let mut s = shared.borrow_mut();
        match property {
            COUNT => {
                let count = value.as_int().unwrap_or_default().clamp(0, MOST as i64) as usize;
                if count == s.count {
                    return;
                }
                s.count = count;
                let have = s.orbits.len();
                if have < count {
                    s.orbits.extend((have as u32..count as u32).map(orbit));
                }
            }
            SPIN => {
                let spin = value.as_int().unwrap_or_default() != 0;
                if spin == s.spin {
                    return;
                }
                s.spin = spin;
            }
            _ => return,
        }
        s.show(cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema() {
        viso::native::check(super::NATIVES, "natives.json");
    }

    #[test]
    fn widgets() {
        viso::native::check_widgets(super::NATIVES, super::WIDGETS);
    }

    #[test]
    fn the_rings_share_out_every_shape() {
        for count in [0, 1, 999, 20_000] {
            let shared: usize = (0..RINGS).map(|k| ring_share(count, k)).sum();
            assert_eq!(shared, count);
        }
    }
}
