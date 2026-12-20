//! A brains kit for a game, a plugin: characters that look about them and
//! choose, every tick, what to do by scoring each choice from what they see
//! and what they are: roam round home, chase the nearest foe in sight,
//! strike one within reach, flee one when too weak or timid to fight, or go
//! home when strayed. A game adds [`Brains`] and compiles against
//! `viso_game::natives_with` of it; `.vs` reaches it through
//! `viso::game::brains`:
//!
//! ```text
//! import viso::game::brains::{think, temper, health, mind};
//!
//! think(cx.world, guard, GameTag::player, 12.0f32, 3.0f32); // foes, sight, speed
//! temper(cx.world, guard, 0.3f32);                         // its courage
//! health(frame.world, guard, 0.2f32);                      // hurt, it flees
//! if mind(frame.world, guard) == 2 { … }                   // striking
//! ```
//!
//! Its confidence is its courage times its health. A foe in sight makes
//! chasing worth more the braver and nearer, fleeing worth more the
//! weaker and nearer; one within reach is struck by a brain confident
//! enough; a foe lost from sight is chased to where it was last seen for a
//! while; a brain strayed far from home goes back; with nothing else it
//! roams. The choice it holds counts a little more, so it does not flicker
//! between two of the same worth. What it chooses is a `walk` added in
//! `PrePhysics` to what its own systems committed, so any engine that walks
//! characters moves it. Everything is in the world (a [`Brain`] on the
//! character), its arithmetic plain single precision with no host
//! transcendental and a roamer's goals drawn from a hash of its id and the
//! tick, so brains save with the world, roll back and replay bit for bit.

use viso_behavior::native::{Determinism, NativeError, NativeFunction, NativeLibrary, Obj, Vec3};

use viso_game::schedule::{PrePhysics, Query, Res, Run};
use viso_game::{
    Character, EntityId, FixedTime, GameWorld, Plugin, PluginBuild, Tag, Tags, Transform,
};

/// What a brain does: [`Brain::mode`].
pub const ROAM: u32 = 0;
pub const CHASE: u32 = 1;
pub const STRIKE: u32 = 2;
pub const FLEE: u32 = 3;
pub const HOME: u32 = 4;

/// The ticks a foe lost from sight is still chased to where it was seen.
pub const MEMORY: u64 = 120;
/// How much more the choice held counts.
const STICK: f32 = 0.1;
/// How near a goal counts as there, in metres.
const ARRIVE: f32 = 0.3;
/// The id naming no entity.
const NOBODY: EntityId = EntityId::new(u32::MAX, 0);

viso_game::component! {
    "viso::game::brains::Brain",
    /// A character's brain: the tags of its foes, how far it sees and
    /// reaches, its top speed, its courage and health (0 to 1), its home
    /// and how far round it it roams; what it does (`mode`) since `since`,
    /// the foe it is after, where it walks to roaming, and where and when
    /// it last saw a foe.
    pub struct Brain {
        pub foes: u64,
        pub sight: f32,
        pub reach: f32,
        pub speed: f32,
        pub courage: f32,
        pub health: f32,
        pub home: Vec3,
        pub roam: f32,
        pub mode: u32,
        pub since: u64,
        pub target: EntityId,
        pub goal: Vec3,
        pub seen: Vec3,
        pub seen_at: u64
    }
}

impl Brain {
    /// A brain at `home` wary of the tags `foes`, seeing `sight` metres and
    /// moving at up to `speed`: brave and hale, reaching 1.5 m, roaming a
    /// quarter of its sight round home.
    pub fn new(home: Vec3, foes: u64, sight: f32, speed: f32) -> Brain {
        Brain {
            foes,
            sight,
            reach: 1.5,
            speed,
            courage: 1.0,
            health: 1.0,
            home,
            roam: sight * 0.25,
            mode: ROAM,
            since: 0,
            target: NOBODY,
            goal: home,
            seen: home,
            seen_at: 0,
        }
    }

    /// Whether it is after a foe.
    pub fn has_target(&self) -> bool {
        self.target != NOBODY
    }
}

/// The brains kit.
#[derive(Debug, Clone, Copy, Default)]
pub struct Brains;

impl Plugin for Brains {
    fn name(&self) -> &str {
        "brains"
    }

    fn natives(&self) -> &'static [&'static NativeLibrary] {
        &BRAINS_LIBRARIES
    }

    fn build(&self, game: &mut PluginBuild<'_>) {
        game.component::<Brain>()
            .add_systems(PrePhysics, run_brains);
    }

    fn fork(&self) -> Box<dyn Plugin> {
        Box::new(Brains)
    }
}

/// The ground distance from `a` to `b`.
/// The entities a tick's brains may see, by square of the ground they
/// stand on, for a brain to look round itself rather than at all of them.
struct Near {
    all: Vec<(EntityId, Vec3, u64)>,
    /// Each one's square and index into `all`, in order of square; empty
    /// for a few, all looked at then.
    squares: Vec<(i32, i32, u32)>,
}

/// A square's side, in metres.
const SQUARE: f32 = 16.0;

impl Near {
    fn new(all: impl Iterator<Item = (EntityId, Vec3, u64)>) -> Near {
        let all: Vec<_> = all.collect();
        let mut squares = Vec::new();
        if all.len() > 64 {
            squares.extend(all.iter().enumerate().map(|(k, (_, at, _))| {
                let (x, z) = Near::square(at.x, at.z);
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
    fn around(&self, at: Vec3, reach: f32, mut f: impl FnMut(EntityId, Vec3, u64)) {
        // A little over, so rounding of the distance leaves none out.
        let r = reach * 1.001 + 1e-3;
        let (x0, z0) = Near::square(at.x - r, at.z - r);
        let (x1, z1) = Near::square(at.x + r, at.z + r);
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

fn apart(a: Vec3, b: Vec3) -> f32 {
    let (dx, dz) = (b.x - a.x, b.z - a.z);
    (dx * dx + dz * dz).sqrt()
}

/// The `walk` from `at` toward `to` at `speed`, slowing to land on it.
fn toward(at: Vec3, to: Vec3, speed: f32, dt: f32) -> [f32; 2] {
    let (dx, dz) = (to.x - at.x, to.z - at.z);
    let d = (dx * dx + dz * dz).sqrt();
    if d <= 0.0 || dt <= 0.0 {
        return [0.0; 2];
    }
    let speed = speed.min(d / dt);
    [dx / d * speed, dz / d * speed]
}

/// 64 bits from `seed` and `n`: splitmix64.
fn mix(seed: u64, n: u64) -> u64 {
    let mut z = seed ^ n.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

/// A point within `range` of `home` on the ground, drawn for `id` at
/// `tick` by rejection.
fn pick(home: Vec3, range: f32, id: EntityId, tick: u64) -> Vec3 {
    let seed = (u64::from(id.index()) << 32 | u64::from(id.generation()))
        ^ tick.wrapping_mul(0xd6e8_feb8_6659_fd93);
    let unit = |n: u64| (mix(seed, n) >> 40) as f32 / (1u32 << 24) as f32;
    for k in 0..16 {
        let (x, z) = (unit(2 * k) * 2.0 - 1.0, unit(2 * k + 1) * 2.0 - 1.0);
        if x * x + z * z <= 1.0 {
            return Vec3::new(home.x + x * range, home.y, home.z + z * range);
        }
    }
    home
}

fn unit(v: f32) -> f32 {
    if v.is_finite() {
        v.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// What a brain at `at` scores each choice, seeing the foe `foe` (its
/// distance, id and place) at `tick`: the choice worth the most, the one it
/// holds counting a little more, the lower mode on a tie.
fn choose(b: &Brain, at: Vec3, foe: Option<(f32, EntityId, Vec3)>, tick: u64) -> u32 {
    let confidence = unit(b.courage) * unit(b.health);
    let near = foe.map(|(d, _, _)| 1.0 - d / b.sight.max(f32::MIN_POSITIVE));
    let remembered = b.mode == CHASE && b.has_target() && tick.saturating_sub(b.seen_at) <= MEMORY;
    let mut score = [0.0f32; 5];
    score[ROAM as usize] = 0.2;
    // Far from home it goes back, over roaming even while it roams.
    score[HOME as usize] = if apart(at, b.home) > b.roam * 1.5 + 1.0 {
        0.2 + 2.0 * STICK
    } else {
        0.0
    };
    score[CHASE as usize] = match near {
        Some(n) => confidence * (0.4 + 0.6 * n),
        None if remembered => 0.25 * confidence,
        None => 0.0,
    };
    score[STRIKE as usize] = match foe {
        // Within reach, striking outranks the chase it held.
        Some((d, _, _)) if d <= b.reach && confidence >= 0.25 => confidence + 2.0 * STICK,
        _ => 0.0,
    };
    score[FLEE as usize] = near.map_or(0.0, |n| (1.0 - confidence) * (0.3 + 0.7 * n));
    if let Some(held) = score.get_mut(b.mode as usize) {
        *held += STICK;
    }
    let mut best = ROAM;
    for (mode, &s) in score.iter().enumerate() {
        if s > score[best as usize] {
            best = mode as u32;
        }
    }
    best
}

/// Lets every brain look, choose and add its `walk`, from the positions the
/// tick's systems committed. Each brain's choice reads only the world as
/// committed and writes only itself, so the order brains are visited in
/// changes nothing.
fn run_brains(
    mut minds: Query<(EntityId, &Transform, &mut Character, &mut Brain)>,
    others: Query<(EntityId, &Transform, &Tags)>,
    time: Res<FixedTime>,
    run: Run,
) {
    let dt = time.dt as f32;
    // Only what bears a tag can be a foe.
    let near = Near::new(
        others
            .iter()
            .filter(|(_, _, tags)| tags.bits != 0)
            .map(|(other, o, tags)| (other, o.at, tags.bits)),
    );
    for (id, t, mut c, mut b) in minds.iter_mut() {
        let at = t.at;
        // The nearest foe in sight, the lower id on a tie, so the order
        // they are looked at in changes nothing.
        let mut foe: Option<(f32, EntityId, Vec3)> = None;
        near.around(at, b.sight, |other, place, bits| {
            if other == id || bits & b.foes == 0 {
                return;
            }
            let d = apart(at, place);
            let nearer = foe.is_none_or(|(best, by, _)| d < best || (d == best && other < by));
            if d <= b.sight && nearer {
                foe = Some((d, other, place));
            }
        });
        let mut next = *b;
        if let Some((_, other, place)) = foe {
            next.target = other;
            next.seen = place;
            next.seen_at = run.tick;
        }
        let mode = choose(&next, at, foe, run.tick);
        if mode != next.mode {
            next.mode = mode;
            next.since = run.tick;
            if mode == ROAM {
                next.goal = at;
            }
        }
        if !matches!(mode, CHASE | STRIKE) && foe.is_none() {
            next.target = NOBODY;
        }
        let walk = match mode {
            CHASE => toward(at, next.seen, next.speed, dt),
            FLEE => match foe {
                Some((d, _, from)) if d > 0.0 => [
                    (at.x - from.x) / d * next.speed,
                    (at.z - from.z) / d * next.speed,
                ],
                _ => [0.0; 2],
            },
            HOME => toward(at, next.home, next.speed, dt),
            STRIKE => [0.0; 2],
            _ => {
                if apart(at, next.goal) <= ARRIVE {
                    next.goal = pick(next.home, next.roam, id, run.tick);
                }
                toward(at, next.goal, next.speed * 0.5, dt)
            }
        };
        if next != *b {
            *b = next;
        }
        if walk != [0.0; 2] {
            c.walk.x += walk[0];
            c.walk.z += walk[1];
        }
    }
}

/// `v`, a finite amount in `[lo, hi]`.
fn within(what: &str, v: f32, lo: f32, hi: f32) -> Result<f32, NativeError> {
    if v.is_finite() && (lo..=hi).contains(&v) {
        Ok(v)
    } else {
        Err(NativeError::new(format!(
            "{what} is from {lo} to {hi}, not {v}"
        )))
    }
}

/// `id`'s brain changed by `change`; nothing for an entity with none.
fn update(
    world: &GameWorld,
    id: EntityId,
    change: impl FnOnce(&mut Brain),
) -> Result<(), NativeError> {
    let Some(mut b) = world.get::<Brain>(id) else {
        return Ok(());
    };
    change(&mut b);
    world.insert(id, b)
}

/// What every brains native is: reproducible across platforms, reading or
/// writing any entity.
const fn simulation(f: NativeFunction) -> NativeFunction {
    f.reproducible(Determinism::CrossPlatform).reaches_all()
}

static BRAINS_FUNCTIONS: [NativeFunction; 6] = [
    simulation(
        viso_behavior::native!(action "think" |_cx, world: Obj<GameWorld>, id: EntityId, foes: Tag, sight: f32, speed: f32| -> () {
            let sight = within("sight", sight, 0.1, 1000.0)?;
            let speed = within("speed", speed, 0.0, 100.0)?;
            let home = world.position(id).unwrap_or(Vec3::ZERO);
            let foes = 1u64.checked_shl(foes.0).unwrap_or(0);
            world.insert(id, Brain::new(home, foes, sight, speed))
        }),
    ),
    simulation(
        viso_behavior::native!(action "temper" |_cx, world: Obj<GameWorld>, id: EntityId, courage: f32| -> () {
            let courage = within("courage", courage, 0.0, 1.0)?;
            update(&world, id, |b| b.courage = courage)
        }),
    ),
    simulation(
        viso_behavior::native!(action "health" |_cx, world: Obj<GameWorld>, id: EntityId, health: f32| -> () {
            let health = within("health", health, 0.0, 1.0)?;
            update(&world, id, |b| b.health = health)
        }),
    ),
    simulation(
        viso_behavior::native!(action "reach" |_cx, world: Obj<GameWorld>, id: EntityId, reach: f32, roam: f32| -> () {
            let reach = within("reach", reach, 0.0, 100.0)?;
            let roam = within("roam", roam, 0.0, 1000.0)?;
            update(&world, id, |b| {
                b.reach = reach;
                b.roam = roam;
            })
        }),
    ),
    simulation(
        viso_behavior::native!(fn "mind" |_cx, world: Obj<GameWorld>, id: EntityId| -> i64 {
            Ok(world.get::<Brain>(id).map_or(-1, |b| i64::from(b.mode)))
        }),
    ),
    simulation(
        viso_behavior::native!(fn "after" |_cx, world: Obj<GameWorld>, id: EntityId, foe: EntityId| -> bool {
            Ok(world
                .get::<Brain>(id)
                .is_some_and(|b| b.target == foe && matches!(b.mode, CHASE | STRIKE)))
        }),
    ),
];

/// What the plugin links.
static BRAINS_LIBRARIES: [&NativeLibrary; 1] = [&BRAINS];

/// The brains kit's library.
pub static BRAINS: NativeLibrary = NativeLibrary {
    path: "viso::game::brains",
    version: 1,
    functions: &BRAINS_FUNCTIONS,
    types: &[],
    traits: &[],
    derives: &[],
    widgets: &[],
    session: None,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_brain_looking_round_itself_misses_none_in_reach() {
        let mut seed = 7u64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % 20_000) as f32 / 100.0 - 100.0
        };
        let all: Vec<(EntityId, Vec3, u64)> = (0..500)
            .map(|i| (EntityId::new(i, 0), Vec3::new(next(), 0.0, next()), 1))
            .collect();
        let near = Near::new(all.iter().copied());
        for _ in 0..200 {
            let at = Vec3::new(next(), 0.0, next());
            for reach in [0.0, 3.0, 16.0, 40.0, f32::INFINITY] {
                let mut seen = Vec::new();
                near.around(at, reach, |id, _, _| seen.push(id));
                for (id, place, _) in &all {
                    if apart(at, *place) <= reach {
                        assert!(seen.contains(id), "{at:?} {reach}");
                    }
                }
            }
        }
    }

    fn brain() -> Brain {
        Brain::new(Vec3::ZERO, 1, 10.0, 3.0)
    }

    #[test]
    fn a_brave_brain_chases_and_strikes_a_timid_one_flees() {
        let foe = |d: f32| Some((d, EntityId::new(1, 0), Vec3::new(d, 0.0, 0.0)));
        let b = brain();
        assert_eq!(choose(&b, Vec3::ZERO, None, 0), ROAM);
        assert_eq!(choose(&b, Vec3::ZERO, foe(6.0), 0), CHASE);
        assert_eq!(choose(&b, Vec3::ZERO, foe(1.0), 0), STRIKE);
        let timid = Brain {
            courage: 0.2,
            ..brain()
        };
        assert_eq!(choose(&timid, Vec3::ZERO, foe(6.0), 0), FLEE);
        let hurt = Brain {
            health: 0.1,
            ..brain()
        };
        assert_eq!(choose(&hurt, Vec3::ZERO, foe(1.0), 0), FLEE);
        // Far from home with nothing in sight, it goes back.
        assert_eq!(choose(&b, Vec3::new(20.0, 0.0, 0.0), None, 0), HOME);
    }

    #[test]
    fn a_foe_lost_from_sight_is_chased_a_while() {
        let b = Brain {
            mode: CHASE,
            target: EntityId::new(1, 0),
            seen_at: 100,
            ..brain()
        };
        assert_eq!(choose(&b, Vec3::ZERO, None, 100 + MEMORY), CHASE);
        assert_eq!(choose(&b, Vec3::ZERO, None, 101 + MEMORY), ROAM);
    }

    #[test]
    fn roam_goals_stay_round_home_and_differ_by_tick() {
        let home = Vec3::new(5.0, 0.0, -3.0);
        let id = EntityId::new(7, 1);
        let a = pick(home, 4.0, id, 10);
        let b = pick(home, 4.0, id, 11);
        assert!(apart(a, home) <= 4.0 && apart(b, home) <= 4.0);
        assert_ne!(a, b);
        assert_eq!(a, pick(home, 4.0, id, 10));
    }
}
