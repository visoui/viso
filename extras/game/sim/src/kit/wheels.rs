//! Wheels: what `kit.vehicle(id, wheels)` hangs a dynamic body on, the
//! [`Vehicle`] the rigid-body server drives. A plain value a game builds:
//! `Wheels::new()` takes everything from the body's size (a car's wheels at
//! its corners, a soft spring, rear drive), and each method sets one thing
//! instead. `kit.drive(id, throttle, steer)` then drives it: the throttle
//! pushes on its driven wheels, or brakes against its motion, and the steer
//! turns its front wheels.

use alloc::format;
use alloc::string::String;

use viso_behavior::Value;
use viso_behavior::native::{NativeError, NativeFunction, NativeValue, SchemaTy};
use viso_math::{Vec2, Vec3};

use crate::world::{Collider, EntityId, GameWorld, Vehicle};

/// The parts of a vehicle a [`Wheels`] sets: bits of [`Wheels::set`].
const TRACK: u16 = 1;
const AXLES: u16 = 1 << 1;
const MOUNT: u16 = 1 << 2;
const RADIUS: u16 = 1 << 3;
const SPRING: u16 = 1 << 4;
const GRIP: u16 = 1 << 5;
const ENGINE: u16 = 1 << 6;
const STEER: u16 = 1 << 7;
const DRIVEN: u16 = 1 << 8;

/// A vehicle's wheels as a game asks for them: what it sets, the rest from
/// its body.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Wheels {
    /// Which of the others it sets.
    pub set: u16,
    pub track: f32,
    pub axles: [f32; 2],
    pub mount: f32,
    pub radius: f32,
    /// The spring's travel, hertz and damping.
    pub spring: [f32; 3],
    pub grip: f32,
    /// The engine's and the brakes' most acceleration.
    pub engine: [f32; 2],
    pub steer: f32,
    pub driven: u16,
}

impl Wheels {
    /// The full path of its native value type.
    pub const PATH: &'static str = "viso::game::kit::Wheels";

    /// The vehicle of a body of `half` extents.
    pub fn on(&self, half: Vec3) -> Vehicle {
        let mut v = Vehicle::car(half);
        let has = |bit: u16| self.set & bit != 0;
        if has(TRACK) {
            v.track = self.track;
        }
        if has(AXLES) {
            v.axles = Vec2::new(self.axles[0], self.axles[1]);
        }
        if has(MOUNT) {
            v.mount = self.mount;
        }
        if has(RADIUS) {
            v.radius = self.radius;
        }
        if has(SPRING) {
            [v.travel, v.hertz, v.damping] = self.spring;
        }
        if has(GRIP) {
            v.grip = self.grip;
        }
        if has(ENGINE) {
            [v.power, v.brake] = self.engine;
        }
        if has(STEER) {
            v.steer = self.steer;
        }
        if has(DRIVEN) {
            v.driven = self.driven;
        }
        v
    }

    fn floats(&self) -> [f32; 12] {
        [
            self.track,
            self.axles[0],
            self.axles[1],
            self.mount,
            self.radius,
            self.spring[0],
            self.spring[1],
            self.spring[2],
            self.grip,
            self.engine[0],
            self.engine[1],
            self.steer,
        ]
    }
}

impl NativeValue for Wheels {
    const TY: SchemaTy = SchemaTy::Value(Wheels::PATH);

    fn from_value(value: &Value) -> Option<Wheels> {
        let Value::Agg(agg) = value else {
            return None;
        };
        let [set, driven, rest @ ..] = &agg.fields[..] else {
            return None;
        };
        let mut f = [0.0f32; 12];
        if rest.len() != f.len() {
            return None;
        }
        for (to, v) in f.iter_mut().zip(rest) {
            *to = v.as_float()? as f32;
        }
        let [
            track,
            af,
            ar,
            mount,
            radius,
            travel,
            hertz,
            damping,
            grip,
            power,
            brake,
            steer,
        ] = f;
        Some(Wheels {
            set: u16::try_from(set.as_int()?).ok()?,
            track,
            axles: [af, ar],
            mount,
            radius,
            spring: [travel, hertz, damping],
            grip,
            engine: [power, brake],
            steer,
            driven: u16::try_from(driven.as_int()?).ok()?,
        })
    }

    fn into_value(self) -> Value {
        let fields = [
            Value::Int(i64::from(self.set)),
            Value::Int(i64::from(self.driven)),
        ]
        .into_iter()
        .chain(self.floats().map(|v| Value::Float(f64::from(v))));
        Value::Agg(viso_behavior::Agg::new(
            0,
            viso_behavior::Fields::from_iter(fields),
        ))
    }
}

/// `v` as a length: finite and above 0.
fn length(what: &str, v: f64) -> Result<f32, NativeError> {
    let f = v as f32;
    if f.is_finite() && f > 0.0 {
        Ok(f)
    } else {
        Err(NativeError::new(format!(
            "a vehicle's {what} is finite and above 0, not {v}"
        )))
    }
}

/// `v` finite and not negative.
fn amount(what: &str, v: f64) -> Result<f32, NativeError> {
    let f = v as f32;
    if f.is_finite() && f >= 0.0 {
        Ok(f)
    } else {
        Err(NativeError::new(format!(
            "a vehicle's {what} is finite and not negative, not {v}"
        )))
    }
}

pub(super) static WHEELS_METHODS: [NativeFunction; 10] = [
    viso_behavior::native!(fn "new" |_cx| -> Wheels { Ok(Wheels::default()) }).pure(),
    viso_behavior::native!(fn "track" |_cx, this: Wheels, metres: f64| -> Wheels {
        Ok(Wheels { set: this.set | TRACK, track: length("track", metres)?, ..this })
    })
    .pure(),
    viso_behavior::native!(fn "axles" |_cx, this: Wheels, front: f64, rear: f64| -> Wheels {
        let axles = [front as f32, rear as f32];
        if !axles.iter().all(|a| a.is_finite()) || axles[0] + axles[1] <= 0.0 {
            return Err(NativeError::new(format!(
                "a vehicle's axles are finite and apart, not {front} and {rear}"
            )));
        }
        Ok(Wheels { set: this.set | AXLES, axles, ..this })
    })
    .pure(),
    viso_behavior::native!(fn "mount" |_cx, this: Wheels, height: f64| -> Wheels {
        let mount = height as f32;
        if !mount.is_finite() {
            return Err(NativeError::new("a vehicle's mount is finite"));
        }
        Ok(Wheels { set: this.set | MOUNT, mount, ..this })
    })
    .pure(),
    viso_behavior::native!(fn "radius" |_cx, this: Wheels, metres: f64| -> Wheels {
        Ok(Wheels { set: this.set | RADIUS, radius: length("wheel radius", metres)?, ..this })
    })
    .pure(),
    viso_behavior::native!(fn "suspension" |_cx, this: Wheels, travel: f64, hertz: f64, damping: f64| -> Wheels {
        let spring = [
            length("suspension travel", travel)?,
            length("suspension's hertz", hertz)?,
            amount("suspension damping", damping)?,
        ];
        Ok(Wheels { set: this.set | SPRING, spring, ..this })
    })
    .pure(),
    viso_behavior::native!(fn "grip" |_cx, this: Wheels, grip: f64| -> Wheels {
        Ok(Wheels { set: this.set | GRIP, grip: amount("grip", grip)?, ..this })
    })
    .pure(),
    viso_behavior::native!(fn "engine" |_cx, this: Wheels, power: f64, brake: f64| -> Wheels {
        let engine = [amount("engine", power)?, amount("brake", brake)?];
        Ok(Wheels { set: this.set | ENGINE, engine, ..this })
    })
    .pure(),
    viso_behavior::native!(fn "steer" |_cx, this: Wheels, degrees: f64| -> Wheels {
        let steer = amount("steering angle", degrees)?.min(80.0);
        Ok(Wheels { set: this.set | STEER, steer, ..this })
    })
    .pure(),
    viso_behavior::native!(fn "drive" |_cx, this: Wheels, wheels: String| -> Wheels {
        let driven = match &*wheels {
            "rear" => Vehicle::REAR,
            "front" => Vehicle::FRONT,
            "all" => Vehicle::ALL,
            _ => {
                return Err(NativeError::new(format!(
                    "a vehicle drives its `rear`, `front` or `all` wheels, not `{wheels}`"
                )));
            }
        };
        Ok(Wheels { set: this.set | DRIVEN, driven, ..this })
    })
    .pure(),
];

impl GameWorld {
    /// Hangs `id`'s body on `wheels` from now on, its size giving what they
    /// leave unset; a body already on wheels keeps what its last step found.
    pub(crate) fn vehicle(&self, id: EntityId, wheels: Wheels) -> Result<(), NativeError> {
        let writer = self.writer()?;
        let Some(collider) = self.part_of::<Collider>(writer, id) else {
            self.skip();
            return Ok(());
        };
        let mut v = wheels.on(collider.half);
        if let Some(was) = self.part_of::<Vehicle>(writer, id) {
            v.compression = was.compression;
            v.speed = was.speed;
        }
        let Some(c) = self.store().component::<Vehicle>() else {
            return Err(NativeError::new("the world holds no vehicles"));
        };
        self.set_part(writer, id, c, v)
    }

    /// Adds this tick's `throttle` and `turn` to `id`'s wheels; `false` if it
    /// is not on wheels.
    pub(crate) fn drive_wheels(
        &self,
        writer: usize,
        id: EntityId,
        throttle: f32,
        turn: f32,
    ) -> Result<bool, NativeError> {
        let Some(v) = self.part_of::<Vehicle>(writer, id) else {
            return Ok(false);
        };
        let Some(c) = self.store().component::<Vehicle>() else {
            return Ok(false);
        };
        let v = Vehicle {
            throttle: v.throttle + throttle,
            turn: v.turn + turn,
            ..v
        };
        self.set_part(writer, id, c, v)?;
        Ok(true)
    }
}
