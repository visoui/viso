//! The kit's behaviors: what steers a character besides its own systems
//! (wander, chase, patrol) and a driver (a vehicle). Each lowers to an
//! ordinary `walk`: a `PrePhysics` system adds the steering of every
//! controlled character, computed from the committed positions, to the
//! `walk` its systems committed, so any engine that walks characters steps
//! them the same; a `PostPhysics` system turns each character to face where
//! it moved, a vehicle along its heading. No engine knows them.
//!
//! All of it is single-precision IEEE arithmetic without fused operations and
//! without host transcendentals (a vehicle turns through a polynomial), and a
//! wanderer draws its goals from a hash of its id and the tick, so steering
//! replays bit for bit on every target and no character's draw depends on
//! another's.

use alloc::sync::Arc;
use alloc::vec::Vec;

use viso_behavior::codec::{read_list, write_list};
use viso_behavior::native::NativeError;
use viso_ende::{Decoder, Encoder};
use viso_math::{Vec2, Vec3};

use crate::plugin::PluginBuild;
use crate::schedule::{PostPhysics, PrePhysics, Query, Res, Run, With};
use crate::scheduler::FixedTime;
use crate::storage::Store;
use crate::world::{Character, EntityId, FORWARD, Facing, GameWorld, Tags, Transform, Velocity};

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

/// The modes of a [`Steer`].
const NONE: u32 = 0;
const WANDER: u32 = 1;
const CHASE: u32 = 2;
const PATROL: u32 = 3;
const VEHICLE: u32 = 4;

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
                s.mode = WANDER;
                s.home = Vec3::from_array(w.home);
                s.goal = Vec3::from_array(w.goal);
                s.range = w.range;
                s.speed = w.speed;
                s.pause = w.pause;
                s.wait = w.wait;
            }
            Control::Chase(c) => {
                s.mode = CHASE;
                s.tags = c.tags;
                s.range = c.range;
                s.speed = c.speed;
            }
            Control::Patrol(p) => {
                s.mode = PATROL;
                s.route = p.id;
                s.next = p.next;
                s.speed = p.speed;
            }
        }
        s
    }
}

crate::component! {
    "viso::game::kit::Steer",
    /// What steers a character besides its systems' `walk`: a mode (0
    /// none, 1 wander, 2 chase, 3 patrol, 4 vehicle) and its fields; a
    /// patrol's route is the world's [`Routes`] entry `route`, a vehicle
    /// heads along `heading`.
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
        pub heading: Vec2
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
        heading: Vec2::new(FORWARD[0], FORWARD[1]),
    };
}

/// The patrol routes the world's `Steer` components name, by index: added
/// when a patrol takes a route not yet held, never removed, so an index
/// stays valid for the game's life.
#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct Routes(pub(crate) Vec<Arc<[[f32; 3]]>>);

impl Routes {
    /// Moves every route by `by`.
    pub(crate) fn shift(&mut self, by: [f32; 3]) {
        for route in &mut self.0 {
            *route = route
                .iter()
                .map(|&p| crate::world::origin::moved(p, by))
                .collect();
        }
    }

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

/// Registers the behaviors' component and the patrol routes in a fresh
/// store, among the built-ins, so their ids are fixed and a level baked
/// without a game lays out as the game's world.
pub(crate) fn register(store: &mut Store) {
    let _ = store.register::<Steer>();
    store.register_resource::<Routes>();
    store.insert_resource(Routes::default());
}

/// Moves the steering homes and goals, and the patrol routes, `store`
/// holds as the origin moves.
pub(crate) const SHIFT: crate::world::origin::Shift = crate::world::origin::Shift {
    rows: |store, by| {
        store.each_mut::<Steer>(|_, s| {
            s.home += by;
            s.goal += by;
        })
    },
    resources: |store, by| {
        if let Some(routes) = store.resource_mut::<Routes>() {
            routes.shift(by.to_array());
        }
    },
};

/// The Kit methods that steer: a module calling none runs no behavior
/// system.
const STEERING: [&str; 4] = [
    "viso::game::kit::Kit::wander",
    "viso::game::kit::Kit::chase",
    "viso::game::kit::Kit::patrol",
    "viso::game::kit::Kit::drive",
];

/// Whether `module` calls a Kit method that steers.
pub(crate) fn steers(module: &viso_behavior::Module) -> bool {
    module
        .natives()
        .iter()
        .any(|n| STEERING.contains(&&*n.path))
}

/// Adds the system that turns characters to face their motion: every
/// game's, whatever engine moves them.
pub(crate) fn install_facing(game: &mut PluginBuild<'_>) {
    game.add_systems(PostPhysics, face);
}

/// Adds the system that steers, to a game that steers.
pub(crate) fn install(game: &mut PluginBuild<'_>) {
    game.add_systems(PrePhysics, steer);
}

/// Adds the steering of every controlled character to its committed
/// `walk`, for a step of the tick's seconds. Every steering reads the
/// positions the tick's systems committed, before anything moves.
fn steer(
    mut movers: Query<(EntityId, &Transform, &Velocity, &mut Character, &mut Steer)>,
    targets: Query<(EntityId, &Transform, &Tags)>,
    routes: Res<Routes>,
    time: Res<FixedTime>,
    run: Run,
) {
    let dt = time.dt as f32;
    // What a chase may run after, by square, made for the first chase.
    let mut near: Option<Near> = None;
    for (id, t, v, mut c, mut s) in movers.iter_mut() {
        if s.mode == NONE {
            continue;
        }
        let at = t.at.to_array();
        let mut next = *s;
        let walk = match next.mode {
            WANDER => {
                if planar(at, next.goal.to_array()) > ARRIVE {
                    toward(at, next.goal.to_array(), next.speed, dt)
                } else if next.wait > 0 {
                    next.wait -= 1;
                    [0.0; 2]
                } else {
                    let goal = pick(next.home.to_array(), next.range, id, run.tick);
                    next.goal = Vec3::from_array(goal);
                    next.wait = next.pause;
                    toward(at, goal, next.speed, dt)
                }
            }
            CHASE => {
                // The nearest, the lower id on a tie, so the order the
                // targets come in changes nothing.
                let mut nearest: Option<(f32, EntityId, [f32; 3])> = None;
                let near = near.get_or_insert_with(|| {
                    Near::new(
                        targets
                            .iter()
                            .filter(|(_, _, tags)| tags.bits != 0)
                            .map(|(other, o, tags)| (other, o.at.to_array(), tags.bits)),
                    )
                });
                near.around(at, next.range, |other, to, bits| {
                    if other == id || bits & next.tags == 0 {
                        return;
                    }
                    let d = planar(at, to);
                    let nearer =
                        nearest.is_none_or(|(best, by, _)| d < best || (d == best && other < by));
                    if d <= next.range && nearer {
                        nearest = Some((d, other, to));
                    }
                });
                nearest.map_or([0.0; 2], |(_, _, to)| toward(at, to, next.speed, dt))
            }
            PATROL => match routes.0.get(next.route as usize) {
                Some(route) if !route.is_empty() => {
                    let mut k = next.next as usize % route.len();
                    if planar(at, route[k]) <= ARRIVE {
                        k = (k + 1) % route.len();
                    }
                    next.next = k as u32;
                    toward(at, route[k], next.speed, dt)
                }
                _ => [0.0; 2],
            },
            VEHICLE => {
                let mut heading = [next.heading.x, next.heading.y];
                let lin = v.linear.to_array();
                let speed = lin[0] * heading[0] + lin[2] * heading[1];
                let (throttle, turn) = (next.throttle, next.turn);
                (next.throttle, next.turn) = (0.0, 0.0);
                let walk = drive(speed, throttle, turn, &mut heading, dt);
                next.heading = Vec2::new(heading[0], heading[1]);
                walk
            }
            _ => [0.0; 2],
        };
        if next != *s {
            *s = next;
        }
        if walk != [0.0; 2] {
            c.walk.x += walk[0];
            c.walk.z += walk[1];
        }
    }
}

/// The entities a tick's chases may run after, by square of the ground
/// they stand on, for a chaser to look round itself rather than at all.
struct Near {
    all: Vec<(EntityId, [f32; 3], u64)>,
    /// Each one's square and index into `all`, in order of square; empty
    /// for a few, all looked at then.
    squares: Vec<(i32, i32, u32)>,
}

/// A square's side, in metres.
const SQUARE: f32 = 16.0;

impl Near {
    fn new(all: impl Iterator<Item = (EntityId, [f32; 3], u64)>) -> Near {
        let all: Vec<_> = all.collect();
        let mut squares = Vec::new();
        if all.len() > 64 {
            squares.extend(all.iter().enumerate().map(|(k, (_, at, _))| {
                let (x, z) = Near::square(at[0], at[2]);
                (x, z, k as u32)
            }));
            squares.sort_unstable();
        }
        Near { all, squares }
    }

    fn square(x: f32, z: f32) -> (i32, i32) {
        ((x / SQUARE).floor() as i32, (z / SQUARE).floor() as i32)
    }

    /// Each entity that may be within `reach` of `at` on the ground, and
    /// some farther.
    fn around(&self, at: [f32; 3], reach: f32, mut f: impl FnMut(EntityId, [f32; 3], u64)) {
        // A little over, so rounding of the distance leaves none out.
        let r = reach * 1.001 + 1e-3;
        let (x0, z0) = Near::square(at[0] - r, at[2] - r);
        let (x1, z1) = Near::square(at[0] + r, at[2] + r);
        let span = |a: i32, b: i32| (i64::from(b) - i64::from(a) + 1).max(0);
        let rows = span(x0, x1);
        if self.squares.is_empty()
            || !r.is_finite()
            || rows.saturating_mul(span(z0, z1)) > self.squares.len() as i64
        {
            for &(id, place, bits) in &self.all {
                f(id, place, bits);
            }
            return;
        }
        // A row of squares at a time: they lie together, in order.
        for x in x0..=x1 {
            let from = self
                .squares
                .partition_point(|&(sx, sz, _)| (sx, sz) < (x, z0));
            for &(_, _, k) in self.squares[from..]
                .iter()
                .take_while(|&&(sx, sz, _)| sx == x && sz <= z1)
            {
                let (id, place, bits) = self.all[k as usize];
                f(id, place, bits);
            }
        }
    }
}

/// After the step moved every character: a vehicle faces its heading, and
/// any other character that moved faces where it moved.
fn face(
    mut faces: Query<(EntityId, &Velocity, &mut Facing), With<Character>>,
    steers: Query<&Steer>,
) {
    for (id, v, mut f) in faces.iter_mut() {
        let dir = match steers.get(id) {
            Some(s) if s.mode == VEHICLE => s.heading,
            _ => {
                let [x, _, z] = v.linear.to_array();
                let square = x * x + z * z;
                if square <= 1e-8 {
                    continue;
                }
                let length = square.sqrt();
                Vec2::new(x / length, z / length)
            }
        };
        if f.dir != dir {
            f.dir = dir;
        }
    }
}

/// A vehicle going `speed` along `heading`, its `throttle` and `steer`
/// integrated over `dt`, turning `heading`: its `walk`.
fn drive(speed: f32, throttle: f32, steer: f32, heading: &mut [f32; 2], dt: f32) -> [f32; 2] {
    let throttle = clamp_unit(throttle);
    let steer = clamp_unit(steer);
    let mut speed = if speed.is_finite() { speed } else { 0.0 };
    if throttle != 0.0 {
        let rate = if throttle * speed < 0.0 { BRAKE } else { ACCEL };
        speed += throttle * rate * dt;
    } else {
        let drop = COAST * dt;
        speed = if speed > drop {
            speed - drop
        } else if speed < -drop {
            speed + drop
        } else {
            0.0
        };
    }
    speed = speed.clamp(-REVERSE_SPEED, TOP_SPEED);
    if steer != 0.0 && speed != 0.0 {
        let authority = (speed.abs() / STEER_PEAK).min(1.0);
        let turn = steer * STEER_RATE * authority * dt;
        let turn = if speed < 0.0 { -turn } else { turn };
        *heading = rotate(*heading, turn.clamp(-MAX_TURN, MAX_TURN));
    }
    [heading[0] * speed, heading[1] * speed]
}

impl GameWorld {
    /// Steers `id` by `control` from now on, or stops one steering it: a
    /// wanderer's home is where it stands as the hook commits.
    pub(crate) fn control(&self, id: EntityId, control: Control) -> Result<(), NativeError> {
        let writer = self.writer()?;
        let Some(at) = self.placed(writer, id) else {
            self.skip();
            return Ok(());
        };
        let mut control = control.anchored(at.to_array());
        if let Control::Patrol(p) = &mut control {
            // A route already held is found without a write, so the routes
            // are not copied out of the revisions sharing them.
            let held = self
                .store()
                .resource::<Routes>()
                .and_then(|r| r.find(&p.route));
            p.id = match held {
                Some(id) => id,
                None => {
                    let mut id = 0;
                    self.update_resource::<Routes>(|r| id = r.intern(&p.route))?;
                    id
                }
            };
        }
        self.set_steer(writer, id, control.to_steer())
    }

    /// Adds a vehicle's throttle and steer to `id`, making it one heading
    /// the way it faces.
    pub(crate) fn drive(&self, id: EntityId, throttle: f32, steer: f32) -> Result<(), NativeError> {
        let writer = self.writer()?;
        if self.placed(writer, id).is_none() {
            self.skip();
            return Ok(());
        }
        let finite = |v: f32| if v.is_finite() { v } else { 0.0 };
        let (throttle, turn) = (finite(throttle), finite(steer));
        // A body on wheels is driven through them.
        if self.drive_wheels(writer, id, throttle, turn)? {
            return Ok(());
        }
        let s = match self.part_of::<Steer>(writer, id) {
            Some(s) if s.mode == VEHICLE => Steer {
                throttle: s.throttle + throttle,
                turn: s.turn + turn,
                ..s
            },
            _ => Steer {
                mode: VEHICLE,
                throttle,
                turn,
                heading: self
                    .part_of::<Facing>(writer, id)
                    .map_or(Steer::NONE.heading, |f| f.dir),
                ..Steer::NONE
            },
        };
        self.set_steer(writer, id, s)
    }

    /// Sets `id`'s `Steer` to `steer`: in place if it holds one and no
    /// command of this hook gives it another, else at the commit.
    fn set_steer(&self, writer: usize, id: EntityId, steer: Steer) -> Result<(), NativeError> {
        let Some(c) = self.store().component::<Steer>() else {
            return Err(NativeError::new("the kit's behaviors are not installed"));
        };
        self.set_part(writer, id, c, steer)
    }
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

/// A uniform point within `range` of `home` on the ground plane, drawn for
/// `id` at `tick` by rejection: no transcendental, so every target draws
/// the same point.
fn pick(home: [f32; 3], range: f32, id: EntityId, tick: u64) -> [f32; 3] {
    let seed = (u64::from(id.index()) << 32 | u64::from(id.generation()))
        ^ tick.wrapping_mul(0xd6e8_feb8_6659_fd93);
    let unit = |n: u64| (mix(seed, n) >> 40) as f32 / (1u32 << 24) as f32;
    for k in 0..16 {
        let (x, z) = (unit(2 * k) * 2.0 - 1.0, unit(2 * k + 1) * 2.0 - 1.0);
        if x * x + z * z <= 1.0 {
            return [home[0] + x * range, home[1], home[2] + z * range];
        }
    }
    home
}

/// 64 bits from `seed` and `n`: splitmix64.
fn mix(seed: u64, n: u64) -> u64 {
    let mut z = seed ^ n.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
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
        let (mut speed, mut facing) = (0.0, [0.0, -1.0]);
        let step = |throttle: f32, speed: &mut f32, facing: &mut [f32; 2]| {
            let walk = drive(*speed, throttle, 0.0, facing, 1.0 / 60.0);
            *speed = walk[0] * facing[0] + walk[1] * facing[1];
        };
        for _ in 0..60 {
            step(1.0, &mut speed, &mut facing);
        }
        assert!((speed - 14.0).abs() < 1e-3, "{speed}");
        step(-1.0, &mut speed, &mut facing);
        assert!(speed < 14.0 - 28.0 / 60.0 + 1e-3);
        for _ in 0..240 {
            step(0.0, &mut speed, &mut facing);
        }
        assert_eq!(speed, 0.0);
        assert_eq!(facing, [0.0, -1.0]);
    }

    #[test]
    fn every_control_names_its_mode_and_the_routes_save() {
        let route: Arc<[[f32; 3]]> = vec![[0.0; 3], [4.0, 0.0, 0.0]].into();
        let mut routes = Routes::default();
        let id = routes.intern(&route);
        assert_eq!(routes.intern(&route.iter().copied().collect()), id);
        let wander = Control::Wander(Wander {
            home: [0.0; 3],
            range: 4.0,
            speed: 2.0,
            pause: 30,
            goal: [0.0; 3],
            wait: 7,
        })
        .anchored([1.0, 2.0, 3.0])
        .to_steer();
        assert_eq!(
            (wander.mode, wander.home, wander.wait),
            (WANDER, Vec3::new(1.0, 2.0, 3.0), 0)
        );
        let chase = Control::Chase(Chase {
            tags: 0b101,
            range: 9.0,
            speed: 3.5,
        })
        .to_steer();
        assert_eq!((chase.mode, chase.tags), (CHASE, 0b101));
        let patrol = Control::Patrol(Patrol {
            route,
            id,
            speed: 2.0,
            next: 1,
        })
        .to_steer();
        assert_eq!((patrol.mode, patrol.route, patrol.next), (PATROL, id, 1));
        assert_eq!(Control::None.to_steer(), Steer::NONE);
        let mut bytes = Vec::new();
        assert!(crate::storage::Resource::save(&routes, &mut bytes));
        assert_eq!(
            <Routes as crate::storage::Resource>::load(&bytes),
            Some(routes)
        );
    }
}
