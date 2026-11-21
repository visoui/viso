//! Raycast vehicles: a dynamic body carried on four sprung rays. Each tick,
//! before the step, every wheel casts down its body's `-y` from where it
//! hangs; a wheel that meets the ground pushes the body up by its spring
//! and damper, and its tyre pushes it along the ground: ahead by the engine
//! on a driven wheel or back against its motion by the brakes, and across
//! against its sliding. A tyre's push stays within its grip times its load,
//! so a car pushed past it slides. The forces act at the wheels' contacts
//! over the step; the wheels hold no state of their own, so a held or saved
//! world drives on as it would have.

use viso_box3d::body::{
    body_apply_force, body_get_linear_velocity, body_get_mass, body_get_transform,
    body_get_world_point_velocity, body_is_awake,
};
use viso_box3d::math_functions::{self as b3};
use viso_box3d::physics_world::{body_is_valid, world_cast_ray};
use viso_box3d::shape::{shape_get_body, shape_is_sensor};
use viso_box3d::types::default_query_filter;
use viso_game::storage::Store;
use viso_game::{BodyKind, EntityId, Vehicle};
use viso_math::Vec4;

use super::Rigid;
use crate::convert::v3;

/// A vehicle the server drives, as its component was read.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Wheeled {
    pub(crate) id: EntityId,
    pub(crate) vehicle: Vehicle,
    /// What its last drive found: each wheel's compression, and its speed.
    pub(crate) compression: [f32; 4],
    pub(crate) speed: f32,
}

/// A tyre's rolling resistance, as a share of its load.
const ROLLING: f32 = 0.015;
/// The speed under which a tyre's rolling resistance and brakes fade to
/// nothing, in m/s, so a car at rest is not pushed back and forth.
const CREEP: f32 = 0.5;
/// The slip, sideways speed over speed ahead, at which a tyre's side push
/// reaches its grip.
const PEAK_SLIP: f32 = 0.15;
/// The share of a wheel's sideways speed its tyre may take away in one
/// tick, so a stiff tyre does not overshoot.
const SIDE_TAKE: f32 = 0.6;

fn dot(a: b3::Vec3, b: b3::Vec3) -> f32 {
    a.x * b.x + a.y * b.y + a.z * b.z
}

fn scale(a: b3::Vec3, s: f32) -> b3::Vec3 {
    b3::Vec3 {
        x: a.x * s,
        y: a.y * s,
        z: a.z * s,
    }
}

fn add(a: b3::Vec3, b: b3::Vec3) -> b3::Vec3 {
    b3::Vec3 {
        x: a.x + b.x,
        y: a.y + b.y,
        z: a.z + b.z,
    }
}

/// `a` with its part along unit `n` taken out, of unit length; `None` when
/// little is left.
fn across(a: b3::Vec3, n: b3::Vec3) -> Option<b3::Vec3> {
    let r = add(a, scale(n, -dot(a, n)));
    let l = dot(r, r).sqrt();
    (l > 1e-4).then(|| scale(r, 1.0 / l))
}

impl Rigid {
    /// Reads every vehicle on a dynamic body of this world, in query order.
    pub(super) fn read_vehicles(&mut self, store: &Store) {
        self.vehicles.clear();
        if self.planar {
            return;
        }
        let Some(c) = store.component::<Vehicle>() else {
            return;
        };
        for t in store.matching(&[c], &[]).collect::<Vec<_>>() {
            let table = store.table(t);
            for p in 0..table.pages() {
                let Some(rows) = table.column::<Vehicle>(p) else {
                    continue;
                };
                for (&id, v) in table.entities(p).iter().zip(rows) {
                    if self.kind_of(id) == Some(BodyKind::Dynamic) {
                        self.vehicles.push(Wheeled {
                            id,
                            vehicle: *v,
                            compression: [0.0; 4],
                            speed: 0.0,
                        });
                    }
                }
            }
        }
    }

    /// Pushes every vehicle by its wheels for a step of `dt` seconds.
    pub(super) fn drive_vehicles(&mut self, dt: f32) {
        if dt <= 0.0 {
            return;
        }
        let mut vehicles = core::mem::take(&mut self.vehicles);
        for w in &mut vehicles {
            let Some(body) = self.entry(w.id).map(|e| e.body) else {
                continue;
            };
            if !body_is_valid(&self.world, body) {
                continue;
            }
            // A parked car asleep on its springs stays asleep, as it was.
            let idle = w.vehicle.throttle == 0.0 && w.vehicle.turn == 0.0;
            if idle && !body_is_awake(&self.world, body) {
                let v = w.vehicle.compression;
                w.compression = [v.x, v.y, v.z, v.w];
                w.speed = w.vehicle.speed;
                continue;
            }
            self.drive(body, w, dt);
        }
        self.vehicles = vehicles;
    }

    fn drive(&mut self, body: viso_box3d::id::BodyId, w: &mut Wheeled, dt: f32) {
        let v = w.vehicle;
        let xf = body_get_transform(&self.world, body);
        let up = b3::rotate_vector(xf.q, v3([0.0, 1.0, 0.0]));
        let ahead = b3::rotate_vector(xf.q, v3([0.0, 0.0, -1.0]));
        let right = b3::rotate_vector(xf.q, v3([1.0, 0.0, 0.0]));
        w.speed = dot(body_get_linear_velocity(&self.world, body), ahead);
        let quarter = body_get_mass(&self.world, body) * 0.25;
        if quarter <= 0.0 {
            return;
        }
        let omega = core::f32::consts::TAU * v.hertz.max(0.0);
        let stiffness = quarter * omega * omega;
        let damper = 2.0 * v.damping.max(0.0) * quarter * omega;
        let reach = v.travel.max(0.0) + v.radius.max(0.0);
        let throttle = if v.throttle.is_finite() {
            v.throttle.clamp(-1.0, 1.0)
        } else {
            0.0
        };
        let turn = if v.turn.is_finite() {
            v.turn.clamp(-1.0, 1.0)
        } else {
            0.0
        };
        let angle = (turn * v.steer).to_radians();
        let driven = (0..4).filter(|&k| v.drives(k)).count().max(1) as f32;
        // Against its motion the throttle brakes; from rest, or with it,
        // it drives.
        let braking = throttle * w.speed < 0.0 && w.speed.abs() > CREEP;
        for (k, held) in w.compression.iter_mut().enumerate() {
            let mount = b3::transform_point(
                b3::Transform { p: xf.p, q: xf.q },
                v3(v.mount_of(k).to_array()),
            );
            let Some((point, normal, distance)) = self.wheel_ray(body, mount, up, reach) else {
                *held = 0.0;
                continue;
            };
            let compression = (reach - distance).clamp(0.0, v.travel.max(0.0));
            *held = compression;
            let at = body_get_world_point_velocity(&self.world, body, point);
            // The spring and its damper along the body's up, never pulling
            // it down.
            let load = (stiffness * compression - damper * dot(at, up)).max(0.0);
            // A front wheel turns with the steering.
            let (s, c) = if k < 2 { angle.sin_cos() } else { (0.0, 1.0) };
            let wheel_ahead = add(scale(ahead, c), scale(right, s));
            let (Some(f), Some(side)) = (across(wheel_ahead, normal), {
                let wheel_right = add(scale(right, c), scale(ahead, -s));
                across(wheel_right, normal)
            }) else {
                continue;
            };
            let (along, slide) = (dot(at, f), dot(at, side));
            let fade = (along.abs() / CREEP).min(1.0);
            let mut push = if braking {
                -along.signum() * throttle.abs() * v.brake * quarter * fade
            } else if v.drives(k) {
                throttle * v.power * quarter * 4.0 / driven
            } else {
                0.0
            };
            push -= along.signum() * ROLLING * load * fade;
            // Across: as the slip, to the grip, no more than takes the
            // wheel's share of sliding away this tick.
            let slip = slide / along.abs().max(1.0);
            let grip = v.grip.max(0.0) * load;
            let mut sideways = -(slip / PEAK_SLIP).clamp(-1.0, 1.0) * grip;
            let most = quarter * slide.abs() / dt * SIDE_TAKE;
            sideways = sideways.clamp(-most, most);
            // Within the friction circle.
            let total = (push * push + sideways * sideways).sqrt();
            if total > grip && total > 0.0 {
                let k = grip / total;
                push *= k;
                sideways *= k;
            }
            let force = add(scale(up, load), add(scale(f, push), scale(side, sideways)));
            body_apply_force(&mut self.world, body, force, point, true);
        }
    }

    /// Where a wheel hanging at `mount` meets the ground down the body's
    /// `up`, within `reach`: the point, the ground's normal and how far.
    fn wheel_ray(
        &self,
        body: viso_box3d::id::BodyId,
        mount: b3::Vec3,
        up: b3::Vec3,
        reach: f32,
    ) -> Option<(b3::Vec3, b3::Vec3, f32)> {
        let mut best: Option<(b3::Vec3, b3::Vec3, f32)> = None;
        let world = &self.world;
        world_cast_ray(
            world,
            mount,
            scale(up, -reach),
            default_query_filter(),
            &mut |shape, point, normal, fraction, _, _, _| {
                if shape_get_body(world, shape) == body
                    || shape_is_sensor(world, shape)
                    || !super::shapes::answers_queries(world, shape)
                {
                    return -1.0;
                }
                if best.is_none_or(|b| fraction * reach < b.2) {
                    best = Some((point, normal, fraction * reach));
                }
                fraction
            },
        );
        best
    }

    /// Writes what each vehicle's drive found, and takes this tick's
    /// throttle and turn.
    pub(super) fn write_vehicles(&mut self, store: &mut Store) {
        for w in &self.vehicles {
            let [a, b, c, d] = w.compression;
            let compression = Vec4::new(a, b, c, d);
            let stale = store.get::<Vehicle>(w.id).is_some_and(|v| {
                v.throttle != 0.0
                    || v.turn != 0.0
                    || v.compression != compression
                    || v.speed != w.speed
            });
            if stale && let Some(mut v) = store.get_mut::<Vehicle>(w.id) {
                v.throttle = 0.0;
                v.turn = 0.0;
                v.compression = compression;
                v.speed = w.speed;
            }
        }
    }
}
