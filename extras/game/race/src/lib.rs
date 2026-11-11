//! A race kit for a game, a plugin: a track of gates in order, racers that
//! pass them lap after lap, and the standings. A game adds [`Race`] and
//! compiles against `viso_game::natives_with` of it; `.vs` lays the track
//! and enters racers through `viso::game::race`:
//!
//! ```text
//! import viso::game::race::{track, join, place, lap, finished, standings};
//!
//! track(cx.world, [a, b, c], 8.0f32, 3);   // gates through a, b, c; 3 laps
//! join(cx.world, car);
//! let first = standings(frame.world)[0];
//! ```
//!
//! The first gate is the start and the finish. A racer passes a gate by
//! standing inside it, and only the next one counts, so a racer cutting
//! the course gains nothing. A lap is every gate and the first again. The
//! standings rank the finished by the tick they finished, then the rest
//! by how far round they are: gates passed and the share of the way to
//! the next. Everything is in the world (gates are entities, racers carry
//! a [`Racer`]), so the race saves with it every tick and rolls back. It is
//! one set of rules, not the engine's: a game with others writes its own.

use viso_behavior::native::{Determinism, NativeFunction, NativeLibrary, Obj, Vec3};

use viso_game::schedule::{FixedUpdate, Query, Run};
use viso_game::{EntityId, GameWorld, Plugin, PluginBuild, Transform};

/// The most gates a track has.
pub const MAX_GATES: usize = 256;

viso_game::component! {
    "viso::game::race::Gate",
    /// A gate of a track: a box centred at `at`, `half` across each way,
    /// the `order`th of `gates`, on a track of `laps` laps.
    pub struct Gate { pub at: Vec3, pub half: Vec3, pub order: u32, pub gates: u32, pub laps: u32 }
}

viso_game::component! {
    "viso::game::race::Racer",
    /// A racer: the gates it has passed since the start, whether it has
    /// finished and the tick it did, and how far round it is.
    pub struct Racer { pub passed: u32, pub finished: bool, pub at: u64, pub progress: f32 }
}

impl Racer {
    /// At the start, the first gate behind it.
    pub const START: Racer = Racer {
        passed: 0,
        finished: false,
        at: 0,
        progress: 0.0,
    };
}

/// The race kit.
#[derive(Debug, Clone, Copy, Default)]
pub struct Race;

impl Plugin for Race {
    fn name(&self) -> &str {
        "race"
    }

    fn natives(&self) -> &'static [&'static NativeLibrary] {
        &RACE_LIBRARIES
    }

    fn build(&self, game: &mut PluginBuild<'_>) {
        game.component::<Gate>()
            .component::<Racer>()
            .add_systems(FixedUpdate, run_race);
    }

    fn fork(&self) -> Box<dyn Plugin> {
        Box::new(Race)
    }
}

/// Whether `p` stands in gate `g`.
fn inside(g: &Gate, p: Vec3) -> bool {
    (p.x - g.at.x).abs() <= g.half.x
        && (p.y - g.at.y).abs() <= g.half.y
        && (p.z - g.at.z).abs() <= g.half.z
}

/// The ground distance between `a` and `b`.
fn apart(a: Vec3, b: Vec3) -> f32 {
    let (dx, dz) = (a.x - b.x, a.z - b.z);
    (dx * dx + dz * dz).sqrt()
}

/// Moves every racer on past the next gate when it stands in it, finishes
/// it at its last lap, and measures how far round it is. Each racer's state
/// is its own, so the order racers are visited in changes nothing.
fn run_race(gates: Query<&Gate>, mut racers: Query<(&Transform, &mut Racer)>, run: Run) {
    let Some(first) = gates.iter().next() else {
        return;
    };
    let (count, laps) = (first.gates.max(1), first.laps.max(1));
    let gate = |order: u32| gates.iter().find(|g| g.order == order).copied();
    for (t, mut r) in racers.iter_mut() {
        if r.finished {
            continue;
        }
        let next = (r.passed + 1) % count;
        let Some(g) = gate(next) else { continue };
        let mut passed = r.passed;
        if inside(&g, t.at) {
            passed += 1;
        }
        // How far toward the next gate from the last, by ground distance.
        let (last, ahead) = (gate(passed % count), gate((passed + 1) % count));
        let share = match (last, ahead) {
            (Some(a), Some(b)) => {
                let leg = apart(a.at, b.at);
                if leg > 0.0 {
                    (1.0 - apart(t.at, b.at) / leg).clamp(0.0, 1.0)
                } else {
                    0.0
                }
            }
            _ => 0.0,
        };
        let progress = passed as f32 + share;
        let finished = passed >= count * laps;
        if passed != r.passed || progress != r.progress || finished {
            r.passed = passed;
            r.progress = progress;
            if finished {
                r.finished = true;
                r.at = run.tick;
            }
        }
    }
}

/// The gates of `world`'s track; 1 when it has none.
fn gate_count(world: &GameWorld) -> u32 {
    let mut gates = 1;
    world.store().each::<Gate>(|_, g| gates = g.gates.max(1));
    gates
}

/// The racers in `world`, first to last.
fn ranked(world: &GameWorld) -> Vec<(EntityId, Racer)> {
    let mut racers = Vec::new();
    world.store().each::<Racer>(|id, r| racers.push((id, *r)));
    racers.sort_by(|(a, x), (b, y)| {
        // The finished first, by when; then the farthest round; then by
        // id, so a tie ranks the same everywhere.
        y.finished
            .cmp(&x.finished)
            .then(if x.finished {
                x.at.cmp(&y.at)
            } else {
                y.progress.total_cmp(&x.progress)
            })
            .then(a.cmp(b))
    });
    racers
}

/// What every race native is: reproducible across platforms, reading or
/// writing any entity.
const fn simulation(f: NativeFunction) -> NativeFunction {
    f.reproducible(Determinism::CrossPlatform).reaches_all()
}

static RACE_FUNCTIONS: [NativeFunction; 6] = [
    simulation(
        viso_behavior::native!(action "track" |_cx, world: Obj<GameWorld>, points: Vec<Vec3>, width: f32, laps: i64| -> () {
            let fine = (2..=MAX_GATES).contains(&points.len())
                && width.is_finite()
                && width > 0.0
                && (1..=99).contains(&laps)
                && points.iter().all(|p| p.x.is_finite() && p.y.is_finite() && p.z.is_finite());
            if !fine {
                return Err(viso_behavior::native::NativeError::new(
                    "a track has from 2 to 256 finite gates more than 0 m wide, and from 1 to 99 laps",
                ));
            }
            let half = Vec3::new(width * 0.5, 4.0, width * 0.5);
            for (order, &at) in points.iter().enumerate() {
                world.spawn_parts(Gate {
                    at,
                    half,
                    order: order as u32,
                    gates: points.len() as u32,
                    laps: laps as u32,
                })?;
            }
            Ok(())
        }),
    ),
    simulation(
        viso_behavior::native!(action "join" |_cx, world: Obj<GameWorld>, id: EntityId| -> () {
            world.insert(id, Racer::START)
        }),
    ),
    simulation(
        viso_behavior::native!(fn "lap" |_cx, world: Obj<GameWorld>, id: EntityId| -> i64 {
            let gates = gate_count(&world);
            Ok(world.get::<Racer>(id).map_or(0, |r| i64::from(r.passed / gates)))
        }),
    ),
    simulation(
        viso_behavior::native!(fn "finished" |_cx, world: Obj<GameWorld>, id: EntityId| -> bool {
            Ok(world.get::<Racer>(id).is_some_and(|r| r.finished))
        }),
    ),
    simulation(
        viso_behavior::native!(fn "place" |_cx, world: Obj<GameWorld>, id: EntityId| -> i64 {
            Ok(ranked(&world).iter().position(|(r, _)| *r == id).map_or(0, |k| k as i64 + 1))
        }),
    ),
    simulation(
        viso_behavior::native!(fn "standings" |_cx, world: Obj<GameWorld>| -> Vec<EntityId> {
            Ok(ranked(&world).into_iter().map(|(id, _)| id).collect::<Vec<_>>())
        }),
    ),
];

/// What the plugin links.
static RACE_LIBRARIES: [&NativeLibrary; 1] = [&RACE];

/// The race kit's library.
pub static RACE: NativeLibrary = NativeLibrary {
    path: "viso::game::race",
    version: 1,
    functions: &RACE_FUNCTIONS,
    types: &[],
    traits: &[],
    derives: &[],
    widgets: &[],
    session: None,
};
