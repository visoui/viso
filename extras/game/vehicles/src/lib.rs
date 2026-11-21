//! A vehicles kit for a game, a plugin: roads of waypoints, and cars on
//! wheels that drive them on their own. A game adds [`Vehicles`] and
//! compiles against `viso_game::natives_with` of it; `.vs` lays roads and
//! hands cars to the autopilot through `viso::game::vehicles`:
//!
//! ```text
//! import viso::game::vehicles::{road, autopilot, release, arrived, leg};
//!
//! let ring = road(cx.world, [a, b, c, d], true);  // a loop through four points
//! autopilot(frame.world, car, ring, 12.0f32);     // up to 12 m/s
//! if arrived(frame.world, car) { … }              // the end of an open road
//! ```
//!
//! A car on autopilot ([`Autopilot`]) heads for the next waypoint of its
//! road, taking the one after once it is near: it steers by where that lies
//! across its nose, holds its top speed on the straight, brakes in time for
//! a corner by how sharp it is, and keeps its gap to the cars on autopilot
//! ahead. At the end of an open road it brakes to a stop. It drives through
//! the car's [`Vehicle`] (`kit.vehicle`), its throttle and steer written in
//! `PrePhysics`, so an engine with wheels moves it. Roads are entities
//! ([`Waypoint`]) and the autopilot a component, so both save with the
//! world, roll back and replay; the arithmetic is plain single precision.

use viso_behavior::native::{Determinism, NativeError, NativeFunction, NativeLibrary, Obj, Vec3};

use viso_game::schedule::{PrePhysics, Query, Run};
use viso_game::{EntityId, GameWorld, Plugin, PluginBuild, Transform, Vehicle};

/// The most waypoints a road has.
pub const MAX_WAYPOINTS: usize = 1024;
/// The most roads a world has.
pub const MAX_ROADS: u32 = 256;
/// The deceleration it plans to brake at for a corner, in m/s².
const PLANNED_BRAKE: f32 = 6.0;
/// The slowest share of its top speed it takes a hairpin at.
const HAIRPIN: f32 = 0.3;

viso_game::component! {
    "viso::game::vehicles::Waypoint",
    /// A point of a road: the `order`th of its `count`, on road `road`,
    /// which closes back on its first when `looped`.
    pub struct Waypoint { pub at: Vec3, pub road: u32, pub order: u32, pub count: u32, pub looped: bool }
}

viso_game::component! {
    "viso::game::vehicles::Autopilot",
    /// A car driving road `road` toward waypoint `next`, at up to `speed`
    /// m/s, taking a waypoint within `near` metres as passed and keeping
    /// `gap` metres behind the car ahead; `arrived` at the end of an open
    /// road; driving while `on`.
    pub struct Autopilot {
        pub road: u32,
        pub next: u32,
        pub speed: f32,
        pub near: f32,
        pub gap: f32,
        pub arrived: bool,
        pub on: bool
    }
}

/// The vehicles kit.
#[derive(Debug, Clone, Copy, Default)]
pub struct Vehicles;

impl Plugin for Vehicles {
    fn name(&self) -> &str {
        "vehicles"
    }

    fn natives(&self) -> &'static [&'static NativeLibrary] {
        &VEHICLES_LIBRARIES
    }

    fn build(&self, game: &mut PluginBuild<'_>) {
        game.component::<Waypoint>()
            .component::<Autopilot>()
            .add_systems(PrePhysics, run_autopilots);
    }

    fn fork(&self) -> Box<dyn Plugin> {
        Box::new(Vehicles)
    }
}

/// A road's points in order, and whether it loops.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Road {
    pub points: Vec<Vec3>,
    pub looped: bool,
}

impl Road {
    /// Its `k`th point, wrapping on a loop, the last held past the end of an
    /// open one.
    fn at(&self, k: u32) -> Vec3 {
        let n = self.points.len();
        let k = k as usize;
        if self.looped {
            self.points[k % n]
        } else {
            self.points[k.min(n - 1)]
        }
    }

    /// The share of its top speed a car takes waypoint `k` at: 1 straight
    /// through, down to [`HAIRPIN`] turning back; 1 at the end of an open
    /// road, where it stops anyway.
    fn corner(&self, k: u32) -> f32 {
        let n = self.points.len() as u32;
        if n < 3 || (!self.looped && (k == 0 || k + 1 >= n)) {
            return 1.0;
        }
        let (a, b, c) = (self.at(k + n - 1), self.at(k), self.at(k + 1));
        let (ux, uz) = flat(b - a);
        let (vx, vz) = flat(c - b);
        let cos = ux * vx + uz * vz;
        HAIRPIN + (1.0 - HAIRPIN) * (1.0 + cos) * 0.5
    }
}

/// The ground direction of `v`, or none for a vertical one.
fn flat(v: Vec3) -> (f32, f32) {
    let d = (v.x * v.x + v.z * v.z).sqrt();
    if d > 0.0 {
        (v.x / d, v.z / d)
    } else {
        (0.0, 0.0)
    }
}

/// The ground distance between `a` and `b`.
fn apart(a: Vec3, b: Vec3) -> f32 {
    let (dx, dz) = (b.x - a.x, b.z - a.z);
    (dx * dx + dz * dz).sqrt()
}

/// The roads the waypoints `points` lay, by road number.
fn roads<'a>(points: impl Iterator<Item = &'a Waypoint>) -> Vec<Road> {
    let mut by: Vec<(u32, u32, Vec3, bool)> =
        points.map(|w| (w.road, w.order, w.at, w.looped)).collect();
    by.sort_by_key(|&(road, order, _, _)| (road, order));
    let mut out: Vec<Road> = Vec::new();
    for (road, _, at, looped) in by {
        let r = road as usize;
        if out.len() <= r {
            out.resize(r + 1, Road::default());
        }
        out[r].points.push(at);
        out[r].looped = looped;
    }
    out
}

/// What a car does this tick: its throttle and steer, and its autopilot
/// moved on. `at` and `nose` are where it is and its ground heading,
/// `speed` its forward speed, `ahead` the nearest car in its lane ahead.
pub fn drive(
    pilot: &Autopilot,
    road: &Road,
    at: Vec3,
    nose: (f32, f32),
    speed: f32,
    ahead: Option<f32>,
) -> (Autopilot, f32, f32) {
    let mut p = *pilot;
    let n = road.points.len() as u32;
    if n == 0 || !p.on {
        return (p, 0.0, 0.0);
    }
    let end = !road.looped && p.next + 1 >= n;
    while !p.arrived && apart(at, road.at(p.next)) <= p.near {
        if !road.looped && p.next + 1 >= n {
            p.arrived = true;
        } else {
            p.next = if road.looped {
                (p.next + 1) % n
            } else {
                p.next + 1
            };
        }
        if road.looped && n == 1 {
            break;
        }
    }
    if p.arrived {
        // Brake to a stop, then rest.
        let throttle = if speed > 0.3 { -1.0 } else { 0.0 };
        return (p, throttle, 0.0);
    }
    let goal = road.at(p.next);
    let (gx, gz) = flat(goal - at);
    let (fx, fz) = nose;
    // Across its nose: the right of a nose `f` is `(-f.z, f.x)`.
    let across = gx * -fz + gz * fx;
    let along = gx * fx + gz * fz;
    let turn = if along < 0.0 {
        if across < 0.0 { -1.0 } else { 1.0 }
    } else {
        (across * 2.0).clamp(-1.0, 1.0)
    };
    // The speed to be at by the next waypoint, and the room to get there.
    let to = apart(at, goal);
    let at_corner = if end {
        0.0
    } else {
        p.speed * road.corner(p.next)
    };
    let room = (to - p.near).max(0.0);
    let reachable = (at_corner * at_corner + 2.0 * PLANNED_BRAKE * room).sqrt();
    let mut target = p.speed.min(reachable) * (1.0 - 0.5 * across.abs());
    if let Some(d) = ahead {
        let free = (d - p.gap).max(0.0);
        target = target.min((2.0 * PLANNED_BRAKE * free).sqrt());
    }
    let throttle = ((target - speed) * 0.5).clamp(-1.0, 1.0);
    (p, throttle, turn)
}

/// Drives every car on autopilot. Each reads the roads and the cars'
/// places as the tick's systems committed them and writes only itself, so
/// the order cars are visited in changes nothing.
fn run_autopilots(
    points: Query<&Waypoint>,
    mut cars: Query<(EntityId, &Transform, &mut Vehicle, &mut Autopilot)>,
    _run: Run,
) {
    let roads = roads(points.iter());
    if roads.is_empty() {
        return;
    }
    let places: Vec<(EntityId, Vec3)> = cars.iter_mut().map(|(id, t, _, _)| (id, t.at)).collect();
    for (id, t, mut v, mut p) in cars.iter_mut() {
        let Some(road) = roads.get(p.road as usize).filter(|r| !r.points.is_empty()) else {
            continue;
        };
        let f = t.rot.rotate(Vec3::new(0.0, 0.0, -1.0));
        let nose = flat(f);
        // The nearest car in its lane ahead: within two metres of its line.
        let ahead = places
            .iter()
            .filter(|&&(other, _)| other != id)
            .filter_map(|&(_, o)| {
                let (dx, dz) = (o.x - t.at.x, o.z - t.at.z);
                let along = dx * nose.0 + dz * nose.1;
                let side = dx * -nose.1 + dz * nose.0;
                (along > 0.0 && side.abs() < 2.0).then_some(along)
            })
            .min_by(f32::total_cmp);
        let (next, throttle, turn) = drive(&p, road, t.at, nose, v.speed, ahead);
        if next != *p {
            *p = next;
        }
        if throttle != 0.0 || turn != 0.0 {
            v.throttle += throttle;
            v.turn += turn;
        }
    }
}

fn within(what: &str, v: f32, lo: f32, hi: f32) -> Result<f32, NativeError> {
    if v.is_finite() && (lo..=hi).contains(&v) {
        Ok(v)
    } else {
        Err(NativeError::new(format!(
            "{what} is from {lo} to {hi}, not {v}"
        )))
    }
}

/// The road numbers `world` holds: one past the highest.
fn road_count(world: &GameWorld) -> u32 {
    let mut n = 0;
    world.store().each::<Waypoint>(|_, w| n = n.max(w.road + 1));
    n
}

/// Road `road` of `world`.
fn road_of(world: &GameWorld, road: u32) -> Road {
    let mut points = Vec::new();
    world.store().each::<Waypoint>(|_, w| {
        if w.road == road {
            points.push(*w);
        }
    });
    roads(points.iter()).pop().unwrap_or_default()
}

const fn simulation(f: NativeFunction) -> NativeFunction {
    f.reproducible(Determinism::CrossPlatform).reaches_all()
}

static VEHICLES_FUNCTIONS: [NativeFunction; 5] = [
    simulation(
        viso_behavior::native!(fn "road" |_cx, world: Obj<GameWorld>, points: Vec<Vec3>, looped: bool| -> i64 {
            let fine = (2..=MAX_WAYPOINTS).contains(&points.len())
                && points.iter().all(|p| p.x.is_finite() && p.y.is_finite() && p.z.is_finite());
            if !fine {
                return Err(NativeError::new("a road has from 2 to 1024 finite points"));
            }
            let road = road_count(&world);
            if road >= MAX_ROADS {
                return Err(NativeError::new("a world has at most 256 roads"));
            }
            for (order, &at) in points.iter().enumerate() {
                world.spawn_parts(Waypoint {
                    at,
                    road,
                    order: order as u32,
                    count: points.len() as u32,
                    looped,
                })?;
            }
            Ok(i64::from(road))
        }),
    ),
    simulation(
        viso_behavior::native!(action "autopilot" |_cx, world: Obj<GameWorld>, id: EntityId, road: i64, speed: f32| -> () {
            let speed = within("speed", speed, 0.0, 120.0)?;
            let Some(road) = u32::try_from(road).ok().filter(|&r| r < MAX_ROADS) else {
                return Err(NativeError::new(format!("no road {road}")));
            };
            // It starts for the waypoint after the nearest.
            let at = world.position(id).unwrap_or(Vec3::ZERO);
            let r = road_of(&world, road);
            let nearest = r
                .points
                .iter()
                .enumerate()
                .min_by(|a, b| apart(at, *a.1).total_cmp(&apart(at, *b.1)))
                .map_or(0, |(k, _)| k as u32);
            let n = r.points.len() as u32;
            let next = if r.looped { (nearest + 1) % n.max(1) } else { (nearest + 1).min(n.saturating_sub(1)) };
            world.insert(id, Autopilot {
                road,
                next,
                speed,
                near: 3.0_f32.max(speed * 0.25),
                gap: 6.0,
                arrived: false,
                on: true,
            })
        }),
    ),
    simulation(
        viso_behavior::native!(action "release" |_cx, world: Obj<GameWorld>, id: EntityId| -> () {
            match world.get::<Autopilot>(id) {
                Some(p) => world.insert(id, Autopilot { on: false, ..p }),
                None => Ok(()),
            }
        }),
    ),
    simulation(
        viso_behavior::native!(fn "arrived" |_cx, world: Obj<GameWorld>, id: EntityId| -> bool {
            Ok(world.get::<Autopilot>(id).is_some_and(|p| p.arrived))
        }),
    ),
    simulation(
        viso_behavior::native!(fn "leg" |_cx, world: Obj<GameWorld>, id: EntityId| -> i64 {
            Ok(world.get::<Autopilot>(id).map_or(-1, |p| i64::from(p.next)))
        }),
    ),
];

static VEHICLES_LIBRARIES: [&NativeLibrary; 1] = [&VEHICLES];

/// The vehicles kit's library.
pub static VEHICLES: NativeLibrary = NativeLibrary {
    path: "viso::game::vehicles",
    version: 1,
    functions: &VEHICLES_FUNCTIONS,
    types: &[],
    traits: &[],
    derives: &[],
    widgets: &[],
    session: None,
};

#[cfg(test)]
mod tests {
    use super::*;

    fn square(looped: bool) -> Road {
        Road {
            points: vec![
                Vec3::new(0.0, 0.0, -40.0),
                Vec3::new(40.0, 0.0, -40.0),
                Vec3::new(40.0, 0.0, 0.0),
                Vec3::new(0.0, 0.0, 0.0),
            ],
            looped,
        }
    }

    fn pilot() -> Autopilot {
        Autopilot {
            road: 0,
            next: 0,
            speed: 15.0,
            near: 3.0,
            gap: 6.0,
            arrived: false,
            on: true,
        }
    }

    #[test]
    fn it_steers_toward_the_waypoint_and_brakes_for_a_corner() {
        let road = square(true);
        // Facing -z at the origin, the first waypoint dead ahead: straight.
        let (_, throttle, turn) = drive(&pilot(), &road, Vec3::ZERO, (0.0, -1.0), 0.0, None);
        assert!(throttle > 0.9 && turn.abs() < 1e-6, "{throttle} {turn}");
        // The second off to its right: it turns right.
        let p = Autopilot { next: 1, ..pilot() };
        let (_, _, turn) = drive(
            &p,
            &road,
            Vec3::new(0.0, 0.0, -40.0),
            (0.0, -1.0),
            10.0,
            None,
        );
        assert!(turn > 0.9, "{turn}");
        // Fast and near a right angle: it brakes.
        let at = Vec3::new(0.0, 0.0, -34.0);
        let (_, throttle, _) = drive(&pilot(), &road, at, (0.0, -1.0), 15.0, None);
        assert!(throttle < 0.0, "{throttle}");
        assert!((road.corner(1) - (HAIRPIN + (1.0 - HAIRPIN) * 0.5)).abs() < 1e-6);
    }

    #[test]
    fn it_passes_waypoints_keeps_its_gap_and_stops_at_the_end() {
        let road = square(false);
        let at = Vec3::new(0.0, 0.0, -38.0);
        let (p, _, _) = drive(&pilot(), &road, at, (0.0, -1.0), 5.0, None);
        assert_eq!(p.next, 1);
        // A car 5 m ahead, inside its 6 m gap: it brakes.
        let (_, throttle, _) = drive(&pilot(), &road, Vec3::ZERO, (0.0, -1.0), 5.0, Some(5.0));
        assert!(throttle < 0.0, "{throttle}");
        let last = Autopilot { next: 3, ..pilot() };
        let (p, throttle, _) = drive(
            &last,
            &road,
            Vec3::new(1.0, 0.0, 0.0),
            (-1.0, 0.0),
            4.0,
            None,
        );
        assert!(p.arrived && throttle < 0.0);
        let (p, throttle, _) = drive(&p, &road, Vec3::new(1.0, 0.0, 0.0), (-1.0, 0.0), 0.0, None);
        assert!(p.arrived && throttle == 0.0);
    }
}
