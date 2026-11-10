//! Procedural content: trees grown by an L-system and interiors split into
//! rooms, written as [`SceneItem`]s, so a generated scene spawns and bakes
//! as a written one does. Everything is drawn from a seed with integer
//! hashing and plain single-precision arithmetic (turns are a fixed set of
//! angles from a constant table, no transcendental function), so a seed
//! gives the same scene on every platform, whether a constant evaluated it
//! while compiling or a start did while running.
//!
//! Static items are boxes along the axes, so a branch is laid as a run of
//! boxes its thickness wide along its path, and a tree stands as blocks
//! do: walked round and stood on.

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
/// out and shorten, each tip in a crown of leaves.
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
        // The branch as boxes its thickness wide, a box a thickness along.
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
            items.push(piece(Model::Bark, c, [bud.thick; 3]));
            boxes += 1;
        }
        if bud.forks == 0 {
            // A crown of leaves at the tip.
            let r = (height * 0.12).clamp(0.4, 3.0) * (0.8 + 0.4 * draw.unit());
            if boxes < MAX_TREE_BOXES {
                items.push(piece(Model::Leaves, to, [r * 2.0, r * 1.6, r * 2.0]));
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

/// A static box of `model`, `size` across, centred at `c`.
fn piece(model: Model, c: [f32; 3], size: [f32; 3]) -> SceneItem {
    let bundle = Bundle::new(BodyKind::Block, Vec3::new(size[0], size[1], size[2]))
        .at(Vec3::new(c[0], c[1], c[2]))
        .model(model);
    SceneItem::Static(bundle)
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
    let (h, y) = (size.y, at.y);
    let whole = Room {
        min: [at.x - size.x * 0.5, at.z - size.z * 0.5],
        max: [at.x + size.x * 0.5, at.z + size.z * 0.5],
    };
    let mut items = Vec::new();
    // The floor, and the outer walls round it.
    items.push(piece(
        Model::Floor,
        [at.x, y - 0.1, at.z],
        [size.x, 0.2, size.z],
    ));
    let wall_y = y + h * 0.5;
    for (c, s) in [
        (
            [at.x, whole.min[1] - WALL * 0.5],
            [size.x + 2.0 * WALL, WALL],
        ),
        (
            [at.x, whole.max[1] + WALL * 0.5],
            [size.x + 2.0 * WALL, WALL],
        ),
        ([whole.min[0] - WALL * 0.5, at.z], [WALL, size.z]),
        ([whole.max[0] + WALL * 0.5, at.z], [WALL, size.z]),
    ] {
        items.push(piece(Model::Brick, [c[0], wall_y, c[1]], [s[0], h, s[1]]));
    }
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
        let cut = lo + ROOM_MIN + (hi - lo - 2.0 * ROOM_MIN) * draw.unit();
        // The wall along the cut, a door through it at a drawn place.
        let (s0, s1) = if along_x {
            (room.min[1], room.max[1])
        } else {
            (room.min[0], room.max[0])
        };
        let span = s1 - s0;
        let door = s0 + 0.3 + DOOR * 0.5 + (span - 0.6 - DOOR) * draw.unit();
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
            items.push(piece(Model::Brick, [c[0], wall_y, c[1]], [s[0], h, s[1]]));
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
    Ok(Interior { rooms: done, items })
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
}
