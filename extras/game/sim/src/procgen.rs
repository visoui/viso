//! Procedural content: trees grown by an L-system and interiors split into
//! rooms, written as [`SceneItem`]s, so a generated scene spawns and bakes
//! as a written one does. Everything is drawn from a seed with integer
//! hashing and plain single-precision arithmetic (turns are a fixed set of
//! angles from a constant table, no transcendental function), so a seed
//! gives the same scene on every platform, whether a constant evaluated it
//! while compiling or a start did while running.
//!
//! Static items are boxes along the axes, so a branch is laid as a run of
//! boxes its thickness wide along its path. A tree's trunk stands as a
//! block does, walked round; its branches and leaves, like a river's
//! water, are [`decor`](Bundle::decor), drawn only.

use alloc::vec::Vec;

use viso_behavior::native::NativeError;
use viso_math::Vec3;

use crate::kit::Model;
use crate::scene::SceneItem;
use crate::world::{BodyKind, Bundle};

/// The most boxes a tree is laid with.
pub const MAX_TREE_BOXES: usize = 768;
/// The most rooms an interior is split into.
pub const MAX_ROOMS: u32 = 64;
/// The tallest tree grown, in metres.
pub const MAX_TREE_HEIGHT: f32 = 40.0;

/// A seeded source of fractions: splitmix64.
struct Draw(u64);

impl Draw {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    /// A fraction in `[0, 1)`.
    fn unit(&mut self) -> f32 {
        (self.next() >> 40) as f32 / (1u32 << 24) as f32
    }

    /// One of `0..n`.
    fn below(&mut self, n: u32) -> u32 {
        (self.next() % u64::from(n.max(1))) as u32
    }
}

/// The cosine and sine of each of the eight turns about `y` a branch may
/// take, 45° apart.
const YAWS: [(f32, f32); 8] = [
    (1.0, 0.0),
    (
        core::f32::consts::FRAC_1_SQRT_2,
        core::f32::consts::FRAC_1_SQRT_2,
    ),
    (0.0, 1.0),
    (
        -core::f32::consts::FRAC_1_SQRT_2,
        core::f32::consts::FRAC_1_SQRT_2,
    ),
    (-1.0, 0.0),
    (
        -core::f32::consts::FRAC_1_SQRT_2,
        -core::f32::consts::FRAC_1_SQRT_2,
    ),
    (0.0, -1.0),
    (
        core::f32::consts::FRAC_1_SQRT_2,
        -core::f32::consts::FRAC_1_SQRT_2,
    ),
];

/// The cosine and sine of the pitch a branch leans out from its parent:
/// 30° and 45°.
const PITCHES: [(f32, f32); 2] = [
    (0.866_025_4, 0.5),
    (
        core::f32::consts::FRAC_1_SQRT_2,
        core::f32::consts::FRAC_1_SQRT_2,
    ),
];

/// A branch to grow: where it starts, its unit direction, length and
/// thickness, and how many times more it forks.
#[derive(Clone, Copy)]
struct Bud {
    from: [f32; 3],
    dir: [f32; 3],
    length: f32,
    thick: f32,
    forks: u32,
}

/// `v` scaled to unit length; up when it has none.
fn unit(v: [f32; 3]) -> [f32; 3] {
    let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if l > 1e-6 {
        [v[0] / l, v[1] / l, v[2] / l]
    } else {
        [0.0, 1.0, 0.0]
    }
}

/// The direction leaning `pitch` away from `dir` towards the horizontal
/// direction `yaw`: the L-system's `&` and `+` in one.
fn lean(dir: [f32; 3], (cy, sy): (f32, f32), (cp, sp): (f32, f32)) -> [f32; 3] {
    unit([dir[0] * cp + cy * sp, dir[1] * cp, dir[2] * cp + sy * sp])
}

/// The items of a tree `height` metres tall standing at `at`, grown from
/// `seed`: a trunk forking three or four times into branches that lean
/// out and shorten, each tip in a crown of leaves. Only the trunk
/// collides: the branches and leaves are [`decor`](Bundle::decor).
///
/// # Errors
///
/// A height not in `(0, 40]` metres.
pub fn tree(at: Vec3, height: f32, seed: u64) -> Result<Vec<SceneItem>, NativeError> {
    if !(height > 0.0 && height <= MAX_TREE_HEIGHT) {
        return Err(NativeError::new(
            "a tree is more than 0 and at most 40 m tall",
        ));
    }
    let mut draw = Draw(seed ^ 0x7265_6573);
    let forks = if height < 4.0 {
        2
    } else if height < 10.0 {
        3
    } else {
        4
    };
    // The lengths down a path from the root add to about the height.
    let trunk = height * 0.42;
    let mut buds = alloc::vec![Bud {
        from: [at.x, at.y, at.z],
        dir: [0.0, 1.0, 0.0],
        length: trunk,
        thick: (height * 0.05).clamp(0.12, 1.2),
        forks,
    }];
    let mut items = Vec::new();
    let mut boxes = 0usize;
    while let Some(bud) = buds.pop() {
        let to = [
            bud.from[0] + bud.dir[0] * bud.length,
            bud.from[1] + bud.dir[1] * bud.length,
            bud.from[2] + bud.dir[2] * bud.length,
        ];
        // The branch as boxes its thickness wide, a box a thickness along;
        // only the root's, the trunk's, collide.
        let decor = bud.forks != forks;
        let steps = ((bud.length / bud.thick).ceil() as usize).clamp(1, 64);
        for k in 0..steps {
            if boxes >= MAX_TREE_BOXES {
                break;
            }
            let t = (k as f32 + 0.5) / steps as f32;
            let c = [
                bud.from[0] + (to[0] - bud.from[0]) * t,
                bud.from[1] + (to[1] - bud.from[1]) * t,
                bud.from[2] + (to[2] - bud.from[2]) * t,
            ];
            items.push(piece(Model::Bark, c, [bud.thick; 3], decor));
            boxes += 1;
        }
        if bud.forks == 0 {
            // A crown of leaves at the tip.
            let r = (height * 0.12).clamp(0.4, 3.0) * (0.8 + 0.4 * draw.unit());
            if boxes < MAX_TREE_BOXES {
                items.push(piece(Model::Leaves, to, [r * 2.0, r * 1.6, r * 2.0], true));
                boxes += 1;
            }
            continue;
        }
        // Two or three branches, turned evenly about the parent from a
        // drawn start, and the parent going on a little shorter.
        let n = 2 + draw.below(2);
        let start = draw.below(8);
        for b in 0..n {
            let yaw = YAWS[((start + b * 8 / n) % 8) as usize];
            let pitch = PITCHES[draw.below(2) as usize];
            buds.push(Bud {
                from: to,
                dir: lean(bud.dir, yaw, pitch),
                length: bud.length * (0.62 + 0.16 * draw.unit()),
                thick: (bud.thick * 0.62).max(0.06),
                forks: bud.forks - 1,
            });
        }
    }
    Ok(items)
}

/// A static box of `model`, `size` across, centred at `c`; drawn only when
/// `decor`.
fn piece(model: Model, c: [f32; 3], size: [f32; 3], decor: bool) -> SceneItem {
    let bundle = Bundle::new(BodyKind::Block, Vec3::new(size[0], size[1], size[2]))
        .at(Vec3::new(c[0], c[1], c[2]))
        .model(model);
    SceneItem::Static(if decor { bundle.decor() } else { bundle })
}

/// A room of an interior: its floor's corners along `x` and `z`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Room {
    pub min: [f32; 2],
    pub max: [f32; 2],
}

impl Room {
    fn width(&self) -> f32 {
        self.max[0] - self.min[0]
    }

    fn depth(&self) -> f32 {
        self.max[1] - self.min[1]
    }

    /// Its centre on the floor.
    pub fn centre(&self) -> [f32; 2] {
        [
            (self.min[0] + self.max[0]) * 0.5,
            (self.min[1] + self.max[1]) * 0.5,
        ]
    }
}

/// The thickness of an interior's walls, in metres.
const WALL: f32 = 0.2;
/// A door's width: room for an agent of 0.4 m radius at any sample spacing.
const DOOR: f32 = 1.4;
/// The narrowest a room is split to.
const ROOM_MIN: f32 = 3.0;

/// An interior: its rooms and the items that build it.
#[derive(Debug, Clone)]
pub struct Interior {
    pub rooms: Vec<Room>,
    pub items: Vec<SceneItem>,
}

/// The interior of a building `size` across (`x` and `z`) and `size.y`
/// tall standing on `at`, its floor split into up to `rooms` rooms by
/// walls each with a door, drawn from `seed`: a floor, the outer walls,
/// and the walls between the rooms. Every room is reached from every
/// other: each split's wall has a door, and the halves either side are
/// themselves joined.
///
/// # Errors
///
/// A size under 3 m across or 2 m tall, or rooms not in `1..=64`.
pub fn interior(at: Vec3, size: Vec3, rooms: i64, seed: u64) -> Result<Interior, NativeError> {
    let rooms = u32::try_from(rooms)
        .ok()
        .filter(|r| (1..=MAX_ROOMS).contains(r))
        .ok_or_else(|| NativeError::new("an interior has from 1 to 64 rooms"))?;
    if !(size.x >= ROOM_MIN && size.z >= ROOM_MIN && size.y >= 2.0)
        || !(size.x.is_finite() && size.z.is_finite() && size.y.is_finite())
    {
        return Err(NativeError::new(
            "an interior is at least 3 m across each way and 2 m tall",
        ));
    }
    let mut draw = Draw(seed ^ 0x726f_6f6d);
    let whole = Room {
        min: [at.x - size.x * 0.5, at.z - size.z * 0.5],
        max: [at.x + size.x * 0.5, at.z + size.z * 0.5],
    };
    let mut items = Vec::new();
    // The floor, and the outer walls round it.
    items.push(piece(
        Model::Floor,
        [at.x, at.y - 0.1, at.z],
        [size.x, 0.2, size.z],
        false,
    ));
    outer_walls(&mut items, whole, at.y, size.y, None);
    let rooms = split(
        &mut items,
        whole,
        rooms,
        &mut Vec::new(),
        &mut draw,
        at.y,
        size.y,
    );
    Ok(Interior { rooms, items })
}

/// A door through a wall inside a building: the wall's line (its `x` when
/// it runs along `z`, else its `z`) and the door's centre along it.
#[derive(Debug, Clone, Copy)]
struct Door {
    along_z: bool,
    line: f32,
    at: f32,
}

/// How far a wall ending at another keeps from the other's doors: half a
/// door, half a wall and room for an agent to turn through.
const DOOR_CLEAR: f32 = DOOR * 0.5 + WALL * 0.5 + 0.6;

/// The walls round `whole`, from `y` up `h`, a door `DOOR` wide through
/// the `-z` wall at `x` when `door` is.
fn outer_walls(items: &mut Vec<SceneItem>, whole: Room, y: f32, h: f32, door: Option<f32>) {
    let wall_y = y + h * 0.5;
    let (x0, x1) = (whole.min[0] - WALL, whole.max[0] + WALL);
    let mut run = |a: f32, b: f32, z: f32| {
        if b - a > 0.01 {
            items.push(piece(
                Model::Brick,
                [(a + b) * 0.5, wall_y, z],
                [b - a, h, WALL],
                false,
            ));
        }
    };
    let near = whole.min[1] - WALL * 0.5;
    match door {
        Some(d) => {
            run(x0, d - DOOR * 0.5, near);
            run(d + DOOR * 0.5, x1, near);
        }
        None => run(x0, x1, near),
    }
    run(x0, x1, whole.max[1] + WALL * 0.5);
    let (cz, dz) = (
        (whole.min[1] + whole.max[1]) * 0.5,
        whole.max[1] - whole.min[1],
    );
    for x in [whole.min[0] - WALL * 0.5, whole.max[0] + WALL * 0.5] {
        items.push(piece(Model::Brick, [x, wall_y, cz], [WALL, h, dz], false));
    }
}

/// `whole` split into up to `rooms` rooms by walls from `y` up `h`, each
/// with a door: the largest room that still splits is split until there
/// are enough. Every room reaches every other: each split's wall has a
/// door, and the halves either side are themselves joined.
fn split(
    items: &mut Vec<SceneItem>,
    whole: Room,
    rooms: u32,
    doors: &mut Vec<Door>,
    draw: &mut Draw,
    y: f32,
    h: f32,
) -> Vec<Room> {
    let wall_y = y + h * 0.5;
    // Split the largest room that still splits until there are enough.
    let mut done: Vec<Room> = Vec::new();
    let mut open = alloc::vec![whole];
    while !open.is_empty() && (done.len() + open.len()) < rooms as usize {
        // The largest first, ties by order.
        let (k, _) = open.iter().enumerate().fold((0, -1.0f32), |best, (i, r)| {
            let area = r.width() * r.depth();
            if area > best.1 { (i, area) } else { best }
        });
        let room = open.remove(k);
        let along_x = if room.width() >= 2.0 * ROOM_MIN && room.depth() >= 2.0 * ROOM_MIN {
            // Across the longer side, or either when near square.
            if room.width() > room.depth() * 1.25 {
                true
            } else if room.depth() > room.width() * 1.25 {
                false
            } else {
                draw.below(2) == 0
            }
        } else if room.width() >= 2.0 * ROOM_MIN {
            true
        } else if room.depth() >= 2.0 * ROOM_MIN {
            false
        } else {
            done.push(room);
            continue;
        };
        let (lo, hi) = if along_x {
            (room.min[0], room.max[0])
        } else {
            (room.min[1], room.max[1])
        };
        // The wall along the cut, a door through it at a drawn place. Its
        // ends meet the walls either side of the room, so it keeps clear of
        // their doors; a room no draw cuts clear of them stays whole.
        let (s0, s1) = if along_x {
            (room.min[1], room.max[1])
        } else {
            (room.min[0], room.max[0])
        };
        let blocks = |cut: f32| {
            doors.iter().any(|d| {
                d.along_z != along_x
                    && ((d.line - s0).abs() <= WALL || (d.line - s1).abs() <= WALL)
                    && (d.at - cut).abs() < DOOR_CLEAR
            })
        };
        let Some(cut) = (0..8)
            .map(|_| lo + ROOM_MIN + (hi - lo - 2.0 * ROOM_MIN) * draw.unit())
            .find(|&c| !blocks(c))
        else {
            done.push(room);
            continue;
        };
        let span = s1 - s0;
        let door = s0 + 0.3 + DOOR * 0.5 + (span - 0.6 - DOOR) * draw.unit();
        doors.push(Door {
            along_z: along_x,
            line: cut,
            at: door,
        });
        for (a, b) in [(s0, door - DOOR * 0.5), (door + DOOR * 0.5, s1)] {
            if b - a <= 0.01 {
                continue;
            }
            let mid = (a + b) * 0.5;
            let (c, s) = if along_x {
                ([cut, mid], [WALL, b - a])
            } else {
                ([mid, cut], [b - a, WALL])
            };
            items.push(piece(
                Model::Brick,
                [c[0], wall_y, c[1]],
                [s[0], h, s[1]],
                false,
            ));
        }
        let (a, b) = if along_x {
            (
                Room {
                    min: room.min,
                    max: [cut, room.max[1]],
                },
                Room {
                    min: [cut, room.min[1]],
                    max: room.max,
                },
            )
        } else {
            (
                Room {
                    min: room.min,
                    max: [room.max[0], cut],
                },
                Room {
                    min: [room.min[0], cut],
                    max: room.max,
                },
            )
        };
        open.push(a);
        open.push(b);
    }
    done.extend(open);
    done
}

/// The most storeys a building has.
pub const MAX_STOREYS: u32 = 8;
/// The most places a road network joins.
pub const MAX_ROAD_POINTS: usize = 256;
/// The most points along a river.
pub const MAX_RIVER_POINTS: usize = 2048;

/// A stair lane's width: room for an agent of 0.4 m radius beside a wall.
const LANE: f32 = 1.6;
/// A landing's depth at either end of a flight.
const LANDING: f32 = 1.6;
/// A step's depth.
const TREAD: f32 = 0.5;
/// The highest a step rises.
const RISE: f32 = 0.25;
/// A floor slab's thickness.
const SLAB: f32 = 0.2;
/// How much higher a layer of a roof is than the one under it, and how
/// far in from it on each side.
const ROOF_STEP: (f32, f32) = (0.3, 0.45);

/// A flight of stairs: where it starts, on the landing at its foot, and
/// where it arrives, on the landing at its head a storey up.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Flight {
    pub foot: [f32; 3],
    pub head: [f32; 3],
}

/// A building: each storey's rooms, the flights between the storeys, the
/// way in, and the items that build it.
#[derive(Debug, Clone)]
pub struct Building {
    pub storeys: Vec<Vec<Room>>,
    pub flights: Vec<Flight>,
    /// Just outside the door, on the ground.
    pub entrance: [f32; 3],
    pub items: Vec<SceneItem>,
}

/// A building `size` across (`x` and `z`) of `storeys` storeys each
/// `size.y` tall standing on `at`, each storey split into up to `rooms`
/// rooms, drawn from `seed`, under a pitched roof.
///
/// Along its `-x` side a stairwell of two lanes runs its depth, a wall
/// with a door at each landing between it and the rooms; a door in the
/// `-z` wall leads into it. The flights turn back each storey: up `+z` in
/// the outer lane from even storeys, up `-z` in the inner lane from odd
/// ones, so a flight arrives on the landing the next one starts from, and
/// each floor is open over the flight that rises through it. A step rises
/// at most 0.25 m and is 0.5 m deep, so the stairs are walked.
///
/// # Errors
///
/// Storeys not in `1..=8`, rooms not in `1..=64`, a storey under 2.4 m
/// tall, or a footprint without room for the stairwell and a room beside
/// it (6.6 m along `x`) or for a flight and its landings along `z`.
pub fn building(
    at: Vec3,
    size: Vec3,
    storeys: i64,
    rooms: i64,
    seed: u64,
) -> Result<Building, NativeError> {
    let storeys = u32::try_from(storeys)
        .ok()
        .filter(|s| (1..=MAX_STOREYS).contains(s))
        .ok_or_else(|| NativeError::new("a building has from 1 to 8 storeys"))?;
    let rooms = u32::try_from(rooms)
        .ok()
        .filter(|r| (1..=MAX_ROOMS).contains(r))
        .ok_or_else(|| NativeError::new("a building has from 1 to 64 rooms a storey"))?;
    let h = size.y;
    let steps = (h / RISE).ceil();
    let run = steps * TREAD;
    let well = 2.0 * LANE;
    if !((2.4..=10.0).contains(&h) && size.x.is_finite() && size.z.is_finite())
        || size.x < well + WALL + ROOM_MIN
        || size.z < run + 2.0 * LANDING
        || !(at.x.is_finite() && at.y.is_finite() && at.z.is_finite())
    {
        return Err(NativeError::new(
            "a building's storeys are from 2.4 to 10 m tall, and it is wide enough for its \
             stairwell and a room (6.6 m along x) and deep enough for a flight and its landings",
        ));
    }
    let steps = steps as u32;
    let rise = h / steps as f32;
    let mut draw = Draw(seed ^ 0x6275_696c);
    let whole = Room {
        min: [at.x - size.x * 0.5, at.z - size.z * 0.5],
        max: [at.x + size.x * 0.5, at.z + size.z * 0.5],
    };
    let (x0, z0, z1) = (whole.min[0], whole.min[1], whole.max[1]);
    // The lanes along x, the flights' run and the landings along z.
    let outer = (x0, x0 + LANE);
    let inner = (x0 + LANE, x0 + well);
    let (r0, r1) = (z0 + LANDING, z0 + LANDING + run);
    let rest = Room {
        min: [x0 + well + WALL, z0],
        max: whole.max,
    };
    let lane_of = |s: u32| if s.is_multiple_of(2) { outer } else { inner };
    let mut items = Vec::new();
    let mut plan = Vec::with_capacity(storeys as usize);
    let mut flights = Vec::new();
    let slab = |items: &mut Vec<SceneItem>, (a, b): (f32, f32), (c, d): (f32, f32), top: f32| {
        if b - a > 0.01 && d - c > 0.01 {
            items.push(piece(
                Model::Floor,
                [(a + b) * 0.5, top - SLAB * 0.5, (c + d) * 0.5],
                [b - a, SLAB, d - c],
                false,
            ));
        }
    };
    let door_x = (inner.0 + inner.1) * 0.5;
    for s in 0..storeys {
        let y = at.y + s as f32 * h;
        // The floor, open over the flight from the storey below.
        let rooms_side = (inner.1, whole.max[0]);
        match s {
            0 => slab(&mut items, (x0, whole.max[0]), (z0, z1), y),
            _ => {
                let open = lane_of(s - 1);
                let shut = if open == outer { inner } else { outer };
                slab(&mut items, rooms_side, (z0, z1), y);
                slab(&mut items, shut, (z0, z1), y);
                slab(&mut items, open, (z0, r0), y);
                slab(&mut items, open, (r1, z1), y);
            }
        }
        outer_walls(&mut items, whole, y, h, (s == 0).then_some(door_x));
        // The wall between the stairwell and the rooms, a door at each
        // landing.
        let wx = inner.1 + WALL * 0.5;
        let doors = [z0 + LANDING * 0.5, r1 + LANDING * 0.5];
        let mut through: Vec<Door> = doors
            .iter()
            .map(|&at| Door {
                along_z: true,
                line: wx,
                at,
            })
            .collect();
        let mut from = z0;
        for d in doors.into_iter().chain([f32::INFINITY]) {
            let to = (d - DOOR * 0.5).min(z1);
            if to - from > 0.01 {
                items.push(piece(
                    Model::Brick,
                    [wx, y + h * 0.5, (from + to) * 0.5],
                    [WALL, h, to - from],
                    false,
                ));
            }
            from = d + DOOR * 0.5;
        }
        plan.push(split(
            &mut items,
            rest,
            rooms,
            &mut through,
            &mut draw,
            y,
            h,
        ));
        // The flight up to the next storey, a solid step at a time.
        if s + 1 < storeys {
            let lane = lane_of(s);
            let up = s.is_multiple_of(2);
            let cx = (lane.0 + lane.1) * 0.5;
            for k in 0..steps {
                let (a, b) = match up {
                    true => (r0 + k as f32 * TREAD, r0 + (k + 1) as f32 * TREAD),
                    false => (r1 - (k + 1) as f32 * TREAD, r1 - k as f32 * TREAD),
                };
                let top = y + (k + 1) as f32 * rise;
                items.push(piece(
                    Model::Floor,
                    [cx, (y + top) * 0.5, (a + b) * 0.5],
                    [LANE, top - y, b - a],
                    false,
                ));
            }
            let (foot, head) = match up {
                true => (r0 - LANDING * 0.5, r1 + LANDING * 0.5),
                false => (r1 + LANDING * 0.5, r0 - LANDING * 0.5),
            };
            flights.push(Flight {
                foot: [cx, y, foot],
                head: [cx, y + h, head],
            });
        }
    }
    // The roof: a slab over the top storey, then layers stepping in from
    // either side to a ridge along x.
    let top = at.y + storeys as f32 * h;
    let eaves = (x0 - WALL, whole.max[0] + WALL);
    let (mut c, mut d) = (z0 - WALL, z1 + WALL);
    items.push(piece(
        Model::Roof,
        [at.x, top + SLAB * 0.5, at.z],
        [eaves.1 - eaves.0, SLAB, d - c],
        false,
    ));
    let mut y = top + SLAB;
    while d - c > 2.0 * ROOF_STEP.1 {
        items.push(piece(
            Model::Roof,
            [at.x, y + ROOF_STEP.0 * 0.5, (c + d) * 0.5],
            [eaves.1 - eaves.0, ROOF_STEP.0, d - c],
            false,
        ));
        y += ROOF_STEP.0;
        c += ROOF_STEP.1;
        d -= ROOF_STEP.1;
    }
    Ok(Building {
        storeys: plan,
        flights,
        entrance: [door_x, at.y, z0 - WALL - 1.0],
        items,
    })
}

/// A road network: which places each road joins, and the items that lay
/// it.
#[derive(Debug, Clone)]
pub struct Roads {
    pub links: Vec<(usize, usize)>,
    pub items: Vec<SceneItem>,
}

/// The road thickness: under a step, so a road is walked onto.
const ROAD: f32 = 0.1;

/// Roads `width` wide joining `points`: the shortest network reaching
/// every one (a minimum spanning tree on the ground plane, ties to the
/// lower index), each link laid as two straight runs along the axes,
/// turning at a corner `seed` picks, each run a slab its width wide at its
/// end's height, its top 5 cm above it.
///
/// # Errors
///
/// From 2 to 256 points, finite, and a width from 1 to 20 m.
pub fn roads(points: &[Vec3], width: f32, seed: u64) -> Result<Roads, NativeError> {
    if !(2..=MAX_ROAD_POINTS).contains(&points.len())
        || !(1.0..=20.0).contains(&width)
        || points
            .iter()
            .any(|p| !(p.x.is_finite() && p.y.is_finite() && p.z.is_finite()))
    {
        return Err(NativeError::new(
            "roads join from 2 to 256 finite points and are from 1 to 20 m wide",
        ));
    }
    let n = points.len();
    let far = |a: usize, b: usize| {
        let (dx, dz) = (points[a].x - points[b].x, points[a].z - points[b].z);
        dx * dx + dz * dz
    };
    // Prim's: the nearest point not yet reached to any reached one.
    let mut reached = alloc::vec![false; n];
    let mut best: Vec<(f32, usize)> = (0..n).map(|b| (far(0, b), 0)).collect();
    reached[0] = true;
    let mut links = Vec::with_capacity(n - 1);
    for _ in 1..n {
        let mut next = usize::MAX;
        for b in 0..n {
            if !reached[b] && (next == usize::MAX || best[b].0 < best[next].0) {
                next = b;
            }
        }
        reached[next] = true;
        links.push((best[next].1, next));
        for b in 0..n {
            let d = far(next, b);
            if !reached[b] && d < best[b].0 {
                best[b] = (d, next);
            }
        }
    }
    let mut draw = Draw(seed ^ 0x726f_6164);
    let mut items = Vec::with_capacity(2 * links.len());
    let half = width * 0.5;
    for &(a, b) in &links {
        let (p, q) = (points[a], points[b]);
        let x_first = draw.below(2) == 0;
        let corner = match x_first {
            true => Vec3::new(q.x, p.y, p.z),
            false => Vec3::new(p.x, p.y, q.z),
        };
        // From `p` to the corner at `p`'s height, then on at `q`'s, each
        // run reaching half a width past its ends so the turns join; a run
        // of no length is the other's end, unless both are.
        let runs = [(p, corner, p.y), (corner, q, q.y)];
        let long = |r: &(Vec3, Vec3, f32)| r.0.x != r.1.x || r.0.z != r.1.z;
        let any = runs.iter().any(long);
        for run in runs.iter().filter(|r| !any || long(r)) {
            let (from, to, y) = *run;
            let (lo, hi) = (
                [from.x.min(to.x) - half, from.z.min(to.z) - half],
                [from.x.max(to.x) + half, from.z.max(to.z) + half],
            );
            items.push(piece(
                Model::Road,
                [
                    (lo[0] + hi[0]) * 0.5,
                    y + 0.05 - ROAD * 0.5,
                    (lo[1] + hi[1]) * 0.5,
                ],
                [hi[0] - lo[0], ROAD, hi[1] - lo[1]],
                false,
            ));
            if !any {
                break;
            }
        }
    }
    Ok(Roads { links, items })
}

/// A river: its course, each point with its water's height, and the items
/// that carve and fill it.
#[derive(Debug, Clone)]
pub struct River {
    pub course: Vec<[f32; 3]>,
    pub items: Vec<SceneItem>,
}

/// A river `width` wide and `depth` deep across `terrain` from `from` to
/// `to` (on the ground plane), meandering as `seed` draws: its course a
/// point every half width, swinging side to side and back to the line at
/// either end. Its water never rises downstream: each point's is the
/// lower of the last one's and `0.4 · depth` under the bank, the terrain's
/// height there as generated. The channel is carved by sculpt strokes to
/// `0.6 · depth` under the water, however high the bank, and filled with
/// [`decor`](Bundle::decor) water: a character wades across on its bed,
/// and what the water does to it (slows, floats, drowns) is the game's.
///
/// # Errors
///
/// A width from 1 to 50 m, a depth from 0.2 to 20 m, ends apart and
/// finite, a course of at most 2048 points, or a terrain that is not one.
pub fn river(
    terrain: &crate::kit::Terrain,
    from: Vec3,
    to: Vec3,
    width: f32,
    depth: f32,
    seed: u64,
) -> Result<River, NativeError> {
    let (dx, dz) = (to.x - from.x, to.z - from.z);
    let length = (dx * dx + dz * dz).sqrt();
    let spacing = width * 0.5;
    if !(1.0..=50.0).contains(&width)
        || !(0.2..=20.0).contains(&depth)
        || !(length.is_finite() && length > width)
        || !(from.x.is_finite() && from.z.is_finite())
    {
        return Err(NativeError::new(
            "a river is from 1 to 50 m wide and 0.2 to 20 m deep, between finite ends more \
             than its width apart",
        ));
    }
    let count = (length / spacing).ceil() as usize + 1;
    if count > MAX_RIVER_POINTS {
        return Err(NativeError::new(
            "a river's course is at most 2048 points, a point every half width",
        ));
    }
    let ground = terrain.surface()?;
    let (ux, uz) = (dx / length, dz / length);
    let (px, pz) = (-uz, ux);
    let mut draw = Draw(seed ^ 0x7269_7665);
    let mut swing = 0.0f32;
    let mut course = Vec::with_capacity(count);
    let mut banks = Vec::with_capacity(count);
    let mut level = f32::INFINITY;
    for k in 0..count {
        let t = k as f32 / (count - 1) as f32;
        swing = (swing * 0.92 + (draw.unit() - 0.5) * width * 0.6).clamp(-4.0 * width, 4.0 * width);
        // Back to the line at either end.
        let offset = swing * (4.0 * t * (1.0 - t)).min(1.0);
        let (x, z) = (from.x + dx * t + px * offset, from.z + dz * t + pz * offset);
        let bank = ground.height_at(x, z).unwrap_or(0.0);
        level = level.min(bank - 0.4 * depth);
        course.push([x, level, z]);
        banks.push(bank);
    }
    // Strokes a half width apart, each reaching three quarters of a width:
    // what each lowers is shared out by how many reach a point on the
    // course, so the bed lies where it is asked.
    let reach = width * 0.75;
    let mut shared = 0.0f32;
    let mut j = 0.0f32;
    while j * spacing < reach {
        let w = smooth(1.0 - j * spacing / reach);
        shared += if j == 0.0 { w } else { 2.0 * w };
        j += 1.0;
    }
    let mut items = Vec::with_capacity(2 * count);
    for (p, bank) in course.iter().zip(&banks) {
        let bed = p[1] - 0.6 * depth;
        items.push(SceneItem::Sculpt(crate::kit::Sculpt::new(
            [p[0], p[2]],
            reach,
            -(bank - bed) / shared,
        )?));
    }
    // The water, a square at each point filling the channel's middle.
    let side = width * 0.6;
    for p in &course {
        let bottom = p[1] - 0.6 * depth;
        items.push(piece(
            Model::Water,
            [p[0], (bottom + p[1]) * 0.5, p[2]],
            [side, p[1] - bottom, side],
            true,
        ));
    }
    Ok(River { course, items })
}

/// Hermite easing of `t` in `[0, 1]`.
fn smooth(t: f32) -> f32 {
    t * t * (3.0 - 2.0 * t)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn boxes(items: &[SceneItem]) -> Vec<([f32; 3], [f32; 3], Model)> {
        items
            .iter()
            .map(|i| {
                let b = i.bundle().expect("a static box");
                (
                    b.placed().expect("placed"),
                    b.half_extents().expect("sized"),
                    b.drawn_as(),
                )
            })
            .collect()
    }

    #[test]
    fn a_tree_grows_the_same_from_a_seed_and_another_from_another() {
        let at = Vec3::new(4.0, 0.0, -2.0);
        let a = tree(at, 8.0, 7).unwrap();
        assert_eq!(a, tree(at, 8.0, 7).unwrap(), "a seed's tree");
        assert_ne!(a, tree(at, 8.0, 8).unwrap(), "another seed's");
        let parts = boxes(&a);
        assert!(
            parts.len() > 20 && parts.len() <= MAX_TREE_BOXES,
            "{}",
            parts.len()
        );
        let leaves = parts.iter().filter(|p| p.2 == Model::Leaves).count();
        assert!(leaves >= 8, "{leaves} crowns");
        // It stands on its place: the lowest box at the root, nothing
        // under the ground, the top near its height.
        let low = parts
            .iter()
            .map(|p| p.0[1] - p.1[1])
            .fold(f32::MAX, f32::min);
        let top = parts
            .iter()
            .map(|p| p.0[1] + p.1[1])
            .fold(f32::MIN, f32::max);
        assert!(low > -0.5 && low < 0.5, "{low}");
        assert!(top > 5.0 && top < 12.0, "{top}");
        // Only the trunk collides.
        let solid: Vec<_> = a
            .iter()
            .filter_map(|i| i.bundle())
            .filter(|b| !b.is_decor())
            .collect();
        assert!(
            !solid.is_empty() && solid.len() * 4 < parts.len(),
            "{}",
            solid.len()
        );
        assert!(solid.iter().all(|b| b.drawn_as() == Model::Bark));
        let root = parts.iter().find(|p| p.2 == Model::Bark).unwrap();
        assert!((root.0[0] - 4.0).abs() < 1e-4 && (root.0[2] + 2.0).abs() < 1e-4);
        assert!(tree(at, 0.0, 1).is_err() && tree(at, 41.0, 1).is_err());
        // The tallest stays within its boxes.
        assert!(tree(at, 40.0, 3).unwrap().len() <= MAX_TREE_BOXES);
    }

    #[test]
    fn an_interior_splits_into_the_rooms_asked_and_covers_its_floor() {
        let at = Vec3::new(0.0, 0.0, 0.0);
        let size = Vec3::new(20.0, 3.0, 14.0);
        let a = interior(at, size, 6, 11).unwrap();
        assert_eq!(a.rooms.len(), 6);
        let area: f32 = a.rooms.iter().map(|r| r.width() * r.depth()).sum();
        assert!((area - 280.0).abs() < 0.01, "{area}");
        for r in &a.rooms {
            assert!(
                r.width() >= ROOM_MIN - 1e-4 && r.depth() >= ROOM_MIN - 1e-4,
                "{r:?}"
            );
        }
        let b = interior(at, size, 6, 11).unwrap();
        assert_eq!(a.items, b.items, "a seed's interior");
        assert_ne!(a.items, interior(at, size, 6, 12).unwrap().items);
        // A small house holds what fits.
        assert!(
            interior(at, Vec3::new(5.0, 3.0, 5.0), 9, 1)
                .unwrap()
                .rooms
                .len()
                == 1
        );
        assert!(interior(at, size, 0, 1).is_err());
        assert!(interior(at, Vec3::new(2.0, 3.0, 9.0), 2, 1).is_err());
    }

    #[test]
    fn a_building_stacks_its_storeys_with_a_flight_between_each() {
        let at = Vec3::new(2.0, 1.0, -3.0);
        let size = Vec3::new(14.0, 3.0, 10.0);
        let a = building(at, size, 3, 3, 5).unwrap();
        assert_eq!(a.storeys.len(), 3);
        assert!(a.storeys.iter().all(|s| !s.is_empty() && s.len() <= 3));
        assert_eq!(a.flights.len(), 2);
        for (s, f) in a.flights.iter().enumerate() {
            assert_eq!(f.foot[1], 1.0 + s as f32 * 3.0);
            assert_eq!(f.head[1], f.foot[1] + 3.0);
        }
        // A flight arrives where the next one starts.
        assert_eq!(a.flights[0].head[2], a.flights[1].foot[2]);
        let parts = boxes(&a.items);
        // Twelve steps a flight, none rising more than 0.25 m.
        let steps: Vec<_> = parts
            .iter()
            .filter(|p| p.2 == Model::Floor && p.1[2] == 0.25)
            .collect();
        assert_eq!(steps.len(), 24);
        let top = parts
            .iter()
            .map(|p| p.0[1] + p.1[1])
            .fold(f32::MIN, f32::max);
        assert!(top > 10.2 && top < 14.0, "the ridge at {top}");
        assert!(parts.iter().any(|p| p.2 == Model::Roof));
        let b = building(at, size, 3, 3, 5).unwrap();
        assert_eq!(a.items, b.items, "a seed's building");
        assert_ne!(a.items, building(at, size, 3, 3, 6).unwrap().items);
        assert!(building(at, size, 0, 3, 1).is_err());
        assert!(building(at, size, 9, 3, 1).is_err());
        assert!(building(at, Vec3::new(14.0, 2.0, 10.0), 2, 3, 1).is_err());
        assert!(building(at, Vec3::new(6.0, 3.0, 10.0), 2, 3, 1).is_err());
        assert!(building(at, Vec3::new(14.0, 3.0, 8.0), 2, 3, 1).is_err());
        // One storey has no stairs.
        assert!(building(at, size, 1, 2, 1).unwrap().flights.is_empty());
    }

    #[test]
    fn roads_join_every_point_by_the_shortest_network() {
        let points = [
            Vec3::new(0.0, 0.0, 0.0),
            Vec3::new(30.0, 0.0, 4.0),
            Vec3::new(-20.0, 0.0, 25.0),
            Vec3::new(28.0, 0.0, 30.0),
            Vec3::new(5.0, 0.0, -40.0),
        ];
        let a = roads(&points, 4.0, 9).unwrap();
        assert_eq!(a.links.len(), points.len() - 1);
        // Every point is reached from the first along the links.
        let mut seen = [false; 5];
        seen[0] = true;
        for _ in 0..5 {
            for &(x, y) in &a.links {
                if seen[x] || seen[y] {
                    seen[x] = true;
                    seen[y] = true;
                }
            }
        }
        assert!(seen.iter().all(|&s| s));
        // The nearest pair is linked, and every point stands on a road.
        assert!(a.links.contains(&(0, 1)));
        let parts = boxes(&a.items);
        for p in &points {
            assert!(
                parts.iter().any(|b| (p.x - b.0[0]).abs() <= b.1[0]
                    && (p.z - b.0[2]).abs() <= b.1[2]
                    && b.0[1] + b.1[1] > 0.0),
                "{p:?} is off the roads"
            );
        }
        assert_eq!(a.items, roads(&points, 4.0, 9).unwrap().items);
        assert!(roads(&points[..1], 4.0, 1).is_err());
        assert!(roads(&points, 0.5, 1).is_err());
    }

    #[test]
    fn a_river_runs_between_its_ends_its_water_never_rising_downstream() {
        let hills = crate::kit::Terrain::hills(128.0, 10.0).seed(4);
        let from = Vec3::new(-50.0, 0.0, -20.0);
        let to = Vec3::new(50.0, 0.0, 30.0);
        let a = river(&hills, from, to, 4.0, 1.5, 7).unwrap();
        let first = a.course[0];
        let last = *a.course.last().unwrap();
        assert!((first[0] + 50.0).abs() < 1e-3 && (first[2] + 20.0).abs() < 1e-3);
        assert!((last[0] - 50.0).abs() < 1e-3 && (last[2] - 30.0).abs() < 1e-3);
        assert!(a.course.windows(2).all(|w| w[1][1] <= w[0][1]));
        // It meanders: some point is off the straight line.
        let off = a
            .course
            .iter()
            .map(|p| {
                let (ux, uz) = (100.0 / 111.803_4, 50.0 / 111.803_4);
                ((p[0] + 50.0) * uz - (p[2] + 20.0) * ux).abs()
            })
            .fold(0.0f32, f32::max);
        assert!(off > 2.0, "{off}");
        let sculpts = a
            .items
            .iter()
            .filter(|i| matches!(i, SceneItem::Sculpt(_)))
            .count();
        assert_eq!(sculpts, a.course.len());
        // Its water is drawn only: what stands is the bed.
        let water: Vec<_> = a.items.iter().filter_map(SceneItem::bundle).collect();
        assert_eq!(water.len(), a.course.len());
        assert!(
            water
                .iter()
                .all(|b| b.is_decor() && b.drawn_as() == Model::Water)
        );
        assert_eq!(a.items, river(&hills, from, to, 4.0, 1.5, 7).unwrap().items);
        assert_ne!(a.items, river(&hills, from, to, 4.0, 1.5, 8).unwrap().items);
        assert!(river(&hills, from, from, 4.0, 1.5, 1).is_err());
        assert!(river(&hills, from, to, 0.5, 1.5, 1).is_err());
    }
}
