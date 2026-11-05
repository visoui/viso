//! What steers a character between ticks: a behavior (wander, chase,
//! patrol) or a driver (a vehicle). Each lowers to an ordinary `walk`: the
//! step adds the steering of every controlled character, computed from the
//! committed positions before anything moves, in allocation order, to the
//! `walk` its systems committed.
//!
//! All of it is single-precision IEEE arithmetic without fused operations and
//! without host transcendentals (a vehicle turns through a polynomial), and a
//! wandering character draws its goals from the world's seeded random
//! source, so steering replays bit for bit on every target.

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::cell::Cell;

use super::super::world::{Bodies, BodyKind};
#[cfg(not(feature = "std"))]
use viso_behavior::FloatMath as _;
use viso_behavior::codec::{read_list, write_list};
use viso_ende::{Decoder, Encoder};
use viso_math::Vec3;

/// How near its goal a steered character counts as there, in metres.
pub(crate) const ARRIVE: f32 = 0.1;

/// A vehicle's acceleration under full throttle, in m/s².
const ACCEL: f32 = 14.0;
/// Its deceleration braking against its motion, in m/s².
const BRAKE: f32 = 28.0;
/// Its deceleration rolling without throttle, in m/s².
const COAST: f32 = 5.0;
/// Its top speed forward, in m/s.
const TOP_SPEED: f32 = 18.0;
/// Its top speed in reverse, in m/s.
const REVERSE_SPEED: f32 = 6.0;
/// Its yaw rate at full lock, in radians per second.
const STEER_RATE: f32 = 2.4;
/// The speed below which steering loses authority, so a parked vehicle
/// does not spin, in m/s.
const STEER_PEAK: f32 = 4.0;
/// The largest turn one tick makes, in radians: the rotation polynomial is
/// exact to single precision below it.
const MAX_TURN: f32 = 0.5;

/// What steers a body.
#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) enum Control {
    /// Nothing: it moves by its systems' `walk` alone.
    #[default]
    None,
    Wander(Wander),
    Chase(Chase),
    Patrol(Patrol),
    Vehicle(Vehicle),
}

/// Wandering around a home point: walk to a random point within `range`,
/// pause `pause` ticks, pick another.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Wander {
    /// Where it wanders around: where it stood when the behavior committed.
    pub(crate) home: [f32; 3],
    pub(crate) range: f32,
    pub(crate) speed: f32,
    pub(crate) pause: u32,
    pub(crate) goal: [f32; 3],
    /// The ticks of pause left at the goal.
    pub(crate) wait: u32,
}

/// Chasing the nearest body with one of `tags` within `range`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Chase {
    pub(crate) tags: u64,
    pub(crate) range: f32,
    pub(crate) speed: f32,
}

/// Walking a closed route of waypoints, in order.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Patrol {
    pub(crate) route: Arc<[[f32; 3]]>,
    /// The route's place in the world's [`Routes`].
    pub(crate) id: u32,
    pub(crate) speed: f32,
    /// The waypoint it walks to.
    pub(crate) next: u32,
}

/// A driven vehicle: its speed along its facing, and the throttle and steer
/// committed for the next step, each summed and then clamped to `[-1, 1]`.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) struct Vehicle {
    pub(crate) speed: f32,
    pub(crate) throttle: f32,
    pub(crate) steer: f32,
}

impl Control {
    /// Takes it on at `at`, where the body stands when the command commits:
    /// a wanderer's home and first goal.
    pub(crate) fn anchored(self, at: [f32; 3]) -> Control {
        match self {
            Control::Wander(w) => Control::Wander(Wander {
                home: at,
                goal: at,
                wait: 0,
                ..w
            }),
            other => other,
        }
    }

    /// The `Steer` component holding it.
    pub(crate) fn to_steer(&self) -> Steer {
        let mut s = Steer::NONE;
        match self {
            Control::None => {}
            Control::Wander(w) => {
                s.mode = 1;
                s.home = Vec3::from_array(w.home);
                s.goal = Vec3::from_array(w.goal);
                s.range = w.range;
                s.speed = w.speed;
                s.pause = w.pause;
                s.wait = w.wait;
            }
            Control::Chase(c) => {
                s.mode = 2;
                s.tags = c.tags;
                s.range = c.range;
                s.speed = c.speed;
            }
            Control::Patrol(p) => {
                s.mode = 3;
                s.route = p.id;
                s.next = p.next;
                s.speed = p.speed;
            }
            Control::Vehicle(v) => {
                s.mode = 4;
                s.drive = v.speed;
                s.throttle = v.throttle;
                s.turn = v.steer;
            }
        }
        s
    }

    /// What `s` holds, its patrol route in `routes`; `None` when it names
    /// no mode or route there.
    pub(crate) fn from_steer(s: &Steer, routes: Option<&Routes>) -> Option<Control> {
        Some(match s.mode {
            0 => Control::None,
            1 => Control::Wander(Wander {
                home: s.home.to_array(),
                range: s.range,
                speed: s.speed,
                pause: s.pause,
                goal: s.goal.to_array(),
                wait: s.wait,
            }),
            2 => Control::Chase(Chase {
                tags: s.tags,
                range: s.range,
                speed: s.speed,
            }),
            3 => {
                let route = routes?.0.get(s.route as usize)?.clone();
                if s.next as usize >= route.len().max(1) {
                    return None;
                }
                Control::Patrol(Patrol {
                    route,
                    id: s.route,
                    speed: s.speed,
                    next: s.next,
                })
            }
            4 => Control::Vehicle(Vehicle {
                speed: s.drive,
                throttle: s.throttle,
                steer: s.turn,
            }),
            _ => return None,
        })
    }
}

crate::component! {
    "viso::game::kit::Steer",
    /// What steers a character besides its systems' `walk`: a mode (0
    /// none, 1 wander, 2 chase, 3 patrol, 4 vehicle) and its fields; a
    /// patrol's route is the world's [`Routes`] entry `route`.
    pub struct Steer {
        pub mode: u32,
        pub next: u32,
        pub tags: u64,
        pub home: Vec3,
        pub goal: Vec3,
        pub range: f32,
        pub speed: f32,
        pub pause: u32,
        pub wait: u32,
        pub route: u32,
        pub throttle: f32,
        pub turn: f32,
        pub drive: f32
    }
}

impl Steer {
    /// Nothing steering.
    pub const NONE: Steer = Steer {
        mode: 0,
        next: 0,
        tags: 0,
        home: Vec3::ZERO,
        goal: Vec3::ZERO,
        range: 0.0,
        speed: 0.0,
        pause: 0,
        wait: 0,
        route: 0,
        throttle: 0.0,
        turn: 0.0,
        drive: 0.0,
    };
}

/// The patrol routes the world's `Steer` components name, by index: added
/// when a patrol takes a route not yet held, never removed, so an index
/// stays valid for the game's life.
#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct Routes(pub(crate) Vec<Arc<[[f32; 3]]>>);

impl Routes {
    /// The index of `route` if held.
    pub(crate) fn find(&self, route: &Arc<[[f32; 3]]>) -> Option<u32> {
        let same = |r: &Arc<[[f32; 3]]>| Arc::ptr_eq(r, route) || **r == **route;
        self.0.iter().position(same).map(|i| i as u32)
    }

    /// The index of `route`, added if new.
    pub(crate) fn intern(&mut self, route: &Arc<[[f32; 3]]>) -> u32 {
        self.find(route).unwrap_or_else(|| {
            self.0.push(route.clone());
            self.0.len() as u32 - 1
        })
    }
}

impl crate::storage::Resource for Routes {
    const NAME: &'static str = "viso::game::kit::Routes";

    fn save(&self, out: &mut Vec<u8>) -> bool {
        let mut enc = Encoder::appending(core::mem::take(out));
        write_list(&mut enc, &self.0, |enc, route| {
            write_list(enc, route, |enc, p| {
                p.iter()
                    .for_each(|&c| enc.write_u32(viso_behavior::codec::canonical_f32_bits(c)));
            });
        });
        *out = enc.into_bytes();
        true
    }

    fn load(bytes: &[u8]) -> Option<Routes> {
        let mut dec = Decoder::new(bytes);
        let routes = read_list(&mut dec, |dec| {
            let route: Vec<[f32; 3]> = read_list(dec, |dec| {
                let mut f = || dec.read_u32().map(f32::from_bits);
                Ok([f()?, f()?, f()?])
            })?;
            Ok(Arc::<[[f32; 3]]>::from(route))
        })
        .ok()?;
        dec.finish().ok()?;
        Some(Routes(routes))
    }
}

/// Adds the steering of every controlled character among `movers` to its
/// committed `walk`, for a step of `dt` seconds, drawing from `rng`; a chase
/// looks among the `tagged` bodies only. Every steering reads the positions
/// before the step moved anything.
pub(crate) fn steer(b: &mut Bodies, movers: &[u32], tagged: &[u32], dt: f32, rng: &Cell<u64>) {
    for &slot in movers {
        let s = slot as usize;
        if b.kind[s] != BodyKind::Character || b.control[s] == Control::None {
            continue;
        }
        let mut control = core::mem::take(&mut b.control[s]);
        let at = b.pos[s];
        let walk = match &mut control {
            Control::None => [0.0; 2],
            Control::Wander(w) => {
                if planar(at, w.goal) > ARRIVE {
                    toward(at, w.goal, w.speed, dt)
                } else if w.wait > 0 {
                    w.wait -= 1;
                    [0.0; 2]
                } else {
                    w.goal = pick(w.home, w.range, rng);
                    w.wait = w.pause;
                    toward(at, w.goal, w.speed, dt)
                }
            }
            Control::Chase(c) => {
                let mut nearest: Option<(f32, [f32; 3])> = None;
                for &other in tagged {
                    let o = other as usize;
                    if o == s || b.tags[o] & c.tags == 0 {
                        continue;
                    }
                    let d = planar(at, b.pos[o]);
                    if d <= c.range && nearest.is_none_or(|(best, _)| d < best) {
                        nearest = Some((d, b.pos[o]));
                    }
                }
                nearest.map_or([0.0; 2], |(_, to)| toward(at, to, c.speed, dt))
            }
            Control::Patrol(p) => {
                if p.route.is_empty() {
                    [0.0; 2]
                } else {
                    if planar(at, p.route[p.next as usize]) <= ARRIVE {
                        p.next = (p.next + 1) % p.route.len() as u32;
                    }
                    toward(at, p.route[p.next as usize], p.speed, dt)
                }
            }
            Control::Vehicle(v) => drive(v, &mut b.facing[s], dt),
        };
        b.control[s] = control;
        b.push[s][0] += walk[0];
        b.push[s][2] += walk[1];
    }
}

/// After the step moved every character: a walking one faces where it
/// moved, and a vehicle keeps the part of its speed along its facing that
/// the blocks let through.
pub(crate) fn settle(b: &mut Bodies, movers: &[u32]) {
    for &slot in movers {
        let s = slot as usize;
        if b.kind[s] != BodyKind::Character {
            continue;
        }
        let [x, _, z] = b.vel[s];
        match &mut b.control[s] {
            Control::Vehicle(v) => {
                let [fx, fz] = b.facing[s];
                v.speed = x * fx + z * fz;
            }
            _ => {
                let square = x * x + z * z;
                if square > 1e-8 {
                    let length = square.sqrt();
                    b.facing[s] = [x / length, z / length];
                }
            }
        }
    }
}

/// Integrates a vehicle's throttle and steer over `dt`, turning `facing`;
/// returns its `walk`.
fn drive(v: &mut Vehicle, facing: &mut [f32; 2], dt: f32) -> [f32; 2] {
    let throttle = clamp_unit(core::mem::take(&mut v.throttle));
    let steer = clamp_unit(core::mem::take(&mut v.steer));
    if throttle != 0.0 {
        let rate = if throttle * v.speed < 0.0 {
            BRAKE
        } else {
            ACCEL
        };
        v.speed += throttle * rate * dt;
    } else {
        let drop = COAST * dt;
        v.speed = if v.speed > drop {
            v.speed - drop
        } else if v.speed < -drop {
            v.speed + drop
        } else {
            0.0
        };
    }
    v.speed = v.speed.clamp(-REVERSE_SPEED, TOP_SPEED);
    if steer != 0.0 && v.speed != 0.0 {
        let authority = (v.speed.abs() / STEER_PEAK).min(1.0);
        let turn = steer * STEER_RATE * authority * dt;
        let turn = if v.speed < 0.0 { -turn } else { turn };
        *facing = rotate(*facing, turn.clamp(-MAX_TURN, MAX_TURN));
    }
    [facing[0] * v.speed, facing[1] * v.speed]
}

/// `[-1, 1]`, a non-finite input counting as 0.
fn clamp_unit(v: f32) -> f32 {
    if v.is_finite() {
        v.clamp(-1.0, 1.0)
    } else {
        0.0
    }
}

/// `facing` turned `angle` radians clockwise seen from above (toward `+x`
/// from `-z`), renormalized.
pub(crate) fn rotate([x, z]: [f32; 2], angle: f32) -> [f32; 2] {
    let (sin, cos) = sin_cos(angle);
    let (rx, rz) = (x * cos - z * sin, z * cos + x * sin);
    let length = (rx * rx + rz * rz).sqrt();
    if length > 0.0 {
        [rx / length, rz / length]
    } else {
        [0.0, -1.0]
    }
}

/// The sine and cosine of `x`, `|x| <= MAX_TURN`, by their Taylor series:
/// the first omitted terms are below single-precision rounding there.
fn sin_cos(x: f32) -> (f32, f32) {
    let x2 = x * x;
    let sin = x * (1.0 - x2 / 6.0 * (1.0 - x2 / 20.0 * (1.0 - x2 / 42.0 * (1.0 - x2 / 72.0))));
    let cos = 1.0 - x2 / 2.0 * (1.0 - x2 / 12.0 * (1.0 - x2 / 30.0 * (1.0 - x2 / 56.0)));
    (sin, cos)
}

/// The horizontal distance from `a` to `b`.
fn planar(a: [f32; 3], b: [f32; 3]) -> f32 {
    let (dx, dz) = (b[0] - a[0], b[2] - a[2]);
    (dx * dx + dz * dz).sqrt()
}

/// The `walk` from `at` toward `to` at `speed`, slowing to land on it.
fn toward(at: [f32; 3], to: [f32; 3], speed: f32, dt: f32) -> [f32; 2] {
    let (dx, dz) = (to[0] - at[0], to[2] - at[2]);
    let distance = (dx * dx + dz * dz).sqrt();
    if distance <= 0.0 || dt <= 0.0 {
        return [0.0; 2];
    }
    let speed = speed.min(distance / dt);
    [dx / distance * speed, dz / distance * speed]
}

/// A uniform point within `range` of `home` on the ground plane, by
/// rejection: no transcendental, so every target draws the same point.
fn pick(home: [f32; 3], range: f32, rng: &Cell<u64>) -> [f32; 3] {
    let unit =
        |rng: &Cell<u64>| (super::super::world::draw(rng) >> 40) as f32 / (1u32 << 24) as f32;
    for _ in 0..16 {
        let (x, z) = (unit(rng) * 2.0 - 1.0, unit(rng) * 2.0 - 1.0);
        if x * x + z * z <= 1.0 {
            return [home[0] + x * range, home[1], home[2] + z * range];
        }
    }
    home
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn the_rotation_polynomial_matches_the_host_within_rounding() {
        for i in -50..=50 {
            let x = i as f32 * MAX_TURN / 50.0;
            let (sin, cos) = sin_cos(x);
            assert!((sin - x.sin()).abs() <= 2.0 * f32::EPSILON, "sin {x}");
            assert!((cos - x.cos()).abs() <= 2.0 * f32::EPSILON, "cos {x}");
        }
    }

    #[test]
    fn steering_right_turns_toward_positive_x() {
        let [x, z] = rotate([0.0, -1.0], 0.3);
        assert!(x > 0.0 && z < 0.0);
        assert!((x * x + z * z - 1.0).abs() < 1e-6);
    }

    #[test]
    fn a_vehicle_accelerates_brakes_and_coasts_to_rest() {
        let (mut v, mut facing) = (Vehicle::default(), [0.0, -1.0]);
        for _ in 0..60 {
            v.throttle = 1.0;
            drive(&mut v, &mut facing, 1.0 / 60.0);
        }
        assert!((v.speed - 14.0).abs() < 1e-3, "{}", v.speed);
        v.throttle = -1.0;
        drive(&mut v, &mut facing, 1.0 / 60.0);
        assert!(v.speed < 14.0 - 28.0 / 60.0 + 1e-3);
        for _ in 0..240 {
            drive(&mut v, &mut facing, 1.0 / 60.0);
        }
        assert_eq!(v.speed, 0.0);
        assert_eq!(facing, [0.0, -1.0]);
    }

    #[test]
    fn every_control_round_trips_its_component() {
        let route: Arc<[[f32; 3]]> = vec![[0.0; 3], [4.0, 0.0, 0.0]].into();
        let mut routes = Routes::default();
        let id = routes.intern(&route);
        assert_eq!(routes.intern(&route.iter().copied().collect()), id);
        let controls = [
            Control::None,
            Control::Wander(Wander {
                home: [1.0, 2.0, 3.0],
                range: 4.0,
                speed: 2.0,
                pause: 30,
                goal: [0.5, 2.0, -1.0],
                wait: 7,
            }),
            Control::Chase(Chase {
                tags: 0b101,
                range: 9.0,
                speed: 3.5,
            }),
            Control::Patrol(Patrol {
                route,
                id,
                speed: 2.0,
                next: 1,
            }),
            Control::Vehicle(Vehicle {
                speed: -2.0,
                throttle: 0.5,
                steer: -1.0,
            }),
        ];
        for control in controls {
            let steer = control.to_steer();
            assert_eq!(Control::from_steer(&steer, Some(&routes)), Some(control));
        }
        let mut bytes = Vec::new();
        assert!(crate::storage::Resource::save(&routes, &mut bytes));
        assert_eq!(
            <Routes as crate::storage::Resource>::load(&bytes),
            Some(routes)
        );
        let stray = Steer {
            mode: 3,
            route: 9,
            ..Steer::NONE
        };
        assert_eq!(Control::from_steer(&stray, None), None);
    }
}
