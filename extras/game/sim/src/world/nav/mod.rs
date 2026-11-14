//! The nav server: where a character can walk, the paths between places,
//! and the agents it walks along them.
//!
//! The walkable surfaces are a grid of 16-metre tiles ([`grid`]), each
//! built from the solids that reach it the first time a path crosses it,
//! and kept until they change: the static cells' boxes, scattered copies
//! and terrain, and the block bodies, which make the obstacles a game adds,
//! moves or removes at run time. Paths are A* over the surfaces pulled taut
//! ([`search`]).
//!
//! An agent is a character with a [`NavAgent`]: `kit.go_to` asks for a
//! path, which the server finds in the step of that tick, before anything
//! moves, from the world as it stands; from then on it walks the character
//! along it each step, kept apart from the agents around it. The paths are
//! the [`Paths`] resource, so they save, restore and replay with the world;
//! the tiles are derived and rebuilt as needed.
//!
//! Agents follow the regions' activity: a dormant region's stand, a
//! reduced region's are walked on the ticks its rows run, that many ticks'
//! worth at once, so a crowd costs the agents that are active.

mod baked;
mod grid;
mod search;

use alloc::collections::BTreeMap;
use alloc::sync::Arc;
use alloc::vec::Vec;

#[cfg(not(feature = "std"))]
use viso_behavior::FloatMath as _;
use viso_behavior::codec::{read_list, write_list};
use viso_behavior::native::NativeError;
use viso_ende::{Decoder, Encoder};
use viso_math::Vec3;

pub(crate) use baked::{Pool as NavPool, bake as bake_nav};
pub use grid::NavAgentShape;
use grid::{Ground, Solid, TILE, Tile, split};
use search::{Link, NO_LINK, Node, Reach, Surfaces, smooth, snap};

use super::{Body, BodyKind, Character, Collider, EntityId, GameWorld, ResidentStatic, Transform};
use crate::level::Bounds;
use crate::level::{HeightTile, StaticCell};
use crate::storage::{Activities, Activity, ComponentId, Store, TableId};

crate::component! {
    "viso::game::nav::NavAgent",
    /// A character the nav server walks to `goal` at `speed` m/s. `state`
    /// is a [`NavState`] index; the path is the [`Paths`] entry `path` (0
    /// none), and `next` the waypoint it walks to; `short` when the path
    /// ends where the goal could not be reached, as near it as it gets.
    pub struct NavAgent {
        pub goal: Vec3,
        pub speed: f32,
        pub state: u32,
        pub path: u32,
        pub next: u32,
        pub short: bool
    }
}

/// Where an agent is in its walk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum NavState {
    /// Going nowhere.
    Idle = 0,
    /// A goal given: the path is found in the next step.
    Asked = 1,
    Walking = 2,
    /// At the goal, or as near it as the grid lets it.
    Arrived = 3,
}

impl NavAgent {
    /// Asking for a path to `goal` at `speed`.
    pub fn to(goal: Vec3, speed: f32) -> NavAgent {
        NavAgent {
            goal,
            speed,
            state: NavState::Asked as u32,
            path: 0,
            next: 0,
            short: false,
        }
    }
}

/// How near a waypoint an agent counts as past it, and the goal as there.
const PASS: f32 = 0.35;
const ARRIVE: f32 = 0.1;
/// Every how many ticks the paths no agent walks any more (despawned,
/// stopped) are let go.
const SWEEP_EVERY: u64 = 256;
/// The nodes a step's searches expand before the paths still asked for
/// wait for the next step: a search started is finished.
const STEP_BUDGET: u64 = 4 * search::MAX_EXPANDED as u64;
/// How far ahead, in seconds, a pushed agent's way is looked at.
const PUSH_AHEAD: f32 = 0.15;
/// The least of its walk an agent keeps behind another.
const MIN_KEEP: f32 = 0.2;
/// How many radii apart agents keep.
const SPACE: f32 = 3.0;
/// The most waypoints a path keeps.
const MAX_WAYPOINTS: usize = 256;

/// The agents' paths, by id less one: added when a path is found, removed
/// when its agent arrives or is given another goal.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Paths {
    entries: Vec<Option<Arc<[[f32; 3]]>>>,
    /// The free entries, the last freed taken first.
    free: Vec<u32>,
}

impl Paths {
    /// Moves every path by `by`.
    pub(crate) fn shift(&mut self, by: [f32; 3]) {
        for path in self.entries.iter_mut().flatten() {
            *path = path.iter().map(|&p| super::origin::moved(p, by)).collect();
        }
    }

    /// Path `id`, if held.
    pub fn get(&self, id: u32) -> Option<&[[f32; 3]]> {
        let e = self.entries.get(id.checked_sub(1)? as usize)?;
        e.as_deref()
    }

    /// The paths held.
    pub fn len(&self) -> usize {
        self.entries.len() - self.free.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn add(&mut self, path: Arc<[[f32; 3]]>) -> u32 {
        match self.free.pop() {
            Some(i) => {
                self.entries[i as usize] = Some(path);
                i + 1
            }
            None => {
                self.entries.push(Some(path));
                self.entries.len() as u32
            }
        }
    }

    fn remove(&mut self, id: u32) {
        if let Some(i) = id.checked_sub(1)
            && let Some(e) = self.entries.get_mut(i as usize)
            && e.take().is_some()
        {
            self.free.push(i);
        }
    }
}

impl crate::storage::Resource for Paths {
    const NAME: &'static str = "viso::game::nav::Paths";

    fn save(&self, out: &mut Vec<u8>) -> bool {
        let mut enc = Encoder::appending(core::mem::take(out));
        write_list(&mut enc, &self.entries, |enc, e| match e {
            None => enc.write_u8(0),
            Some(path) => {
                enc.write_u8(1);
                write_list(enc, path, |enc, p| {
                    p.iter()
                        .for_each(|&c| enc.write_u32(viso_behavior::codec::canonical_f32_bits(c)));
                });
            }
        });
        write_list(&mut enc, &self.free, |enc, &i| enc.write_u32(i));
        *out = enc.into_bytes();
        true
    }

    fn load(bytes: &[u8]) -> Option<Paths> {
        let mut dec = Decoder::new(bytes);
        let entries = read_list(&mut dec, |dec| {
            Ok(match dec.read_u8()? {
                0 => None,
                _ => {
                    let path: Vec<[f32; 3]> = read_list(dec, |dec| {
                        let mut f = || dec.read_u32().map(f32::from_bits);
                        Ok([f()?, f()?, f()?])
                    })?;
                    Some(Arc::<[[f32; 3]]>::from(path))
                }
            })
        })
        .ok()?;
        let free: Vec<u32> = read_list(&mut dec, |dec| dec.read_u32()).ok()?;
        dec.finish().ok()?;
        let held = entries.iter().filter(|e| e.is_some()).count();
        // Each free entry empty, and named once.
        let mut named = alloc::vec![false; entries.len()];
        (free.iter().all(|&i| {
            entries.get(i as usize).is_some_and(Option::is_none)
                && !core::mem::replace(&mut named[i as usize], true)
        }) && held + free.len() == entries.len())
        .then_some(Paths { entries, free })
    }
}

/// What the nav server counted.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NavStats {
    /// Tiles built, since the world was made.
    pub tiles_built: u64,
    /// Tiles taken from those the resident cells baked, since the world
    /// was made.
    pub tiles_baked: u64,
    /// Baked tiles the resident cells offer now.
    pub offered: usize,
    /// Tiles held now.
    pub tiles: usize,
    pub searches: u64,
    /// Nodes the searches expanded, since the world was made.
    pub expanded: u64,
    /// Agents walked in the last step.
    pub walked: u32,
    /// Agents whose path the last step left to the next, its searches
    /// having spent the step's budget.
    pub deferred: u32,
}

/// The ground the static cells' terrain makes.
struct Terrain<'a>(&'a [&'a HeightTile]);

impl Ground for Terrain<'_> {
    fn height_at(&self, x: f32, z: f32) -> Option<f32> {
        self.0
            .iter()
            .filter_map(|t| t.height_at(x, z))
            .reduce(f32::max)
    }
}

/// The nav server's derived state: the solids, and the tiles built from
/// them, each with the hash of the solids it was built from.
/// The static cells' epoch, the world's restores, and each block page's
/// place and stamps.
type SolidsKey = (u64, u64, Vec<(u32, u32, u64, u64)>);

/// How an off-mesh link is taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavLinkKind {
    /// Walked: a door, a gap the grid does not see through.
    Walk,
    /// Jumped toward its end.
    Jump,
    /// Put at its end: a teleporter, a ladder climbed at once.
    Teleport,
}

/// A way between two surfaces the grid does not join, a game lays: from
/// `from` to `to` (and back when `two_way`), costing `cost` metres of walk
/// to a path (its length when 0).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NavLink {
    pub from: Vec3,
    pub to: Vec3,
    pub cost: f32,
    pub two_way: bool,
    pub kind: NavLinkKind,
}

/// A link one way, its ends snapped to the class's surfaces when found.
#[derive(Debug, Clone, Copy)]
struct Way {
    from: [f32; 3],
    to: [f32; 3],
    cost: f32,
    kind: NavLinkKind,
}

pub(crate) struct NavCache {
    /// The agent sizes the grid is built for, by class, smallest first: an
    /// agent walks the grid of the first its collider fits.
    shapes: Vec<NavAgentShape>,
    /// The links the game laid, each way it goes.
    ways: Vec<Way>,
    /// The static cells' solids, then the block bodies'.
    solids: Vec<Solid>,
    /// How many of `solids` the static cells give.
    static_solids: usize,
    /// The solids reaching each tile, by index.
    by_tile: BTreeMap<(i32, i32), Vec<u32>>,
    /// What the solids were read from: the static cells' epoch, the
    /// world's restores, and each block page's place and stamps.
    key: Option<SolidsKey>,
    /// The static cells with terrain, and each of their height tiles' xz
    /// reach and content hash, in order.
    terrain: Vec<Arc<StaticCell>>,
    grounds: Vec<(Bounds, u64)>,
    /// The tiles the resident cells baked.
    pub(crate) pool: NavPool,
    /// The tiles built, by class and place.
    tiles: BTreeMap<(u8, (i32, i32)), (u64, Tile)>,
    stats: NavStats,
    /// Scratch of the step.
    agents: Vec<StepAgent>,
}

impl Default for NavCache {
    fn default() -> NavCache {
        NavCache {
            shapes: alloc::vec![NavAgentShape::default()],
            ways: Vec::new(),
            solids: Vec::new(),
            static_solids: 0,
            by_tile: BTreeMap::new(),
            key: None,
            terrain: Vec::new(),
            grounds: Vec::new(),
            pool: NavPool::default(),
            tiles: BTreeMap::new(),
            stats: NavStats::default(),
            agents: Vec::new(),
        }
    }
}

/// An agent the step walks.
struct StepAgent {
    id: EntityId,
    table: TableId,
    page: usize,
    row: usize,
    at: [f32; 3],
    agent: NavAgent,
    /// Ticks' worth of walk it takes this step.
    scale: f32,
    walk: [f32; 2],
    /// Its size class, and its collider's half height.
    class: u8,
    half_y: f32,
    on_floor: bool,
    /// A jump, or a move to a link's end, the walk asks of it.
    jump: f32,
    put: Option<[f32; 3]>,
}

/// The content hash of a height tile.
fn hash_height_tile(t: &HeightTile) -> u64 {
    let mut enc = Encoder::new();
    t.write(&mut enc);
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for &b in enc.as_bytes() {
        h = (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// The hashes of the height tiles of `grounds` (each its reach and hash)
/// whose reach meets tile `t`, sorted: the ground the tile stands on.
fn hash_tile_ground(t: (i32, i32), grounds: impl Iterator<Item = (Bounds, u64)>) -> Vec<u64> {
    let (x0, z0) = (t.0 as f32 * TILE, t.1 as f32 * TILE);
    let (x1, z1) = (x0 + TILE, z0 + TILE);
    let mut out: Vec<u64> = grounds
        .filter(|(b, _)| b.max[0] >= x0 && b.min[0] <= x1 && b.max[2] >= z0 && b.min[2] <= z1)
        .map(|(_, h)| h)
        .collect();
    out.sort_unstable();
    out
}

/// The tiles the box `min..max` reaches, grown by `r`.
fn tiles_of(min: [f32; 3], max: [f32; 3], r: f32) -> impl Iterator<Item = (i32, i32)> {
    let lo = |v: f32| ((v - r) / TILE).floor() as i32;
    let hi = |v: f32| ((v + r) / TILE).floor() as i32;
    let (x0, x1, z0, z1) = (lo(min[0]), hi(max[0]), lo(min[2]), hi(max[2]));
    // A solid wider than a world is clamped: it reaches what it reaches.
    let (x1, z1) = (
        x1.min(x0.saturating_add(4096)),
        z1.min(z0.saturating_add(4096)),
    );
    (z0..=z1).flat_map(move |z| (x0..=x1).map(move |x| (x, z)))
}

/// The ids the step reads the agents and bodies by.
#[derive(Clone, Copy)]
pub(crate) struct NavIds {
    pub(crate) nav: ComponentId,
    pub(crate) character: ComponentId,
    pub(crate) transform: ComponentId,
    pub(crate) body: ComponentId,
    pub(crate) collider: ComponentId,
}

impl NavCache {
    /// Forgets everything read from the world but the agent's shape and the
    /// counts: after a rebase every tile, solid and offer stood elsewhere.
    pub(crate) fn rebased(&mut self) {
        let shapes = core::mem::take(&mut self.shapes);
        let ways = core::mem::take(&mut self.ways);
        let stats = self.stats;
        *self = NavCache {
            shapes,
            ways,
            stats,
            ..NavCache::default()
        };
    }

    /// The links moved by `by` with the world's origin.
    pub(crate) fn shift_links(&mut self, by: [f32; 3]) {
        for w in &mut self.ways {
            w.from = super::origin::moved(w.from, by);
            w.to = super::origin::moved(w.to, by);
        }
    }

    /// The class an agent of collider half extents `half` walks as: the
    /// first shape it fits, else the largest.
    fn class_of(&self, half: [f32; 3]) -> u8 {
        let (r, h) = (half[0].max(half[2]), 2.0 * half[1]);
        let fits = self
            .shapes
            .iter()
            .position(|s| s.radius + 1e-4 >= r && s.height + 1e-4 >= h);
        fits.unwrap_or(self.shapes.len() - 1) as u8
    }

    /// The widest radius of the classes: how far a solid reaches a tile.
    fn reach(&self) -> f32 {
        self.shapes.iter().map(|s| s.radius).fold(0.0, f32::max)
    }

    pub(crate) fn stats(&self) -> NavStats {
        NavStats {
            tiles: self.tiles.len(),
            offered: self.pool.len(),
            ..self.stats
        }
    }

    /// The key of tile `t` of `class` over the solids and ground it now
    /// reaches.
    fn key_of(&self, class: u8, t: (i32, i32)) -> u64 {
        let ids = self.by_tile.get(&t).map_or(&[][..], |v| &v[..]);
        let ground = hash_tile_ground(t, self.grounds.iter().copied());
        baked::tile_key(
            t,
            self.shapes[usize::from(class)],
            ids.iter().map(|&i| &self.solids[i as usize]),
            &ground,
        )
    }

    /// Reads the solids again when what they come from changed, and drops
    /// the tiles whose solids differ.
    fn refresh(
        &mut self,
        store: &Store,
        ids: NavIds,
        statics: &[ResidentStatic],
        epoch: u64,
        restores: u64,
    ) {
        let mut pages = Vec::new();
        for t in store.matching(&[ids.body, ids.collider, ids.transform], &[ids.character]) {
            let table = store.table(t);
            for p in 0..table.pages() {
                let stamp = |c| table.stamp(c, p).map_or(0, |s| s.0);
                pages.push((
                    t.0,
                    p as u32,
                    table.rows_stamp(p).0 ^ stamp(ids.transform).rotate_left(21),
                    stamp(ids.collider) ^ stamp(ids.body).rotate_left(21),
                ));
            }
        }
        if self
            .key
            .as_ref()
            .is_some_and(|k| k.0 == epoch && k.1 == restores && k.2 == pages)
        {
            return;
        }
        // The static cells' solids are read again only when they change: a
        // restore or a block moving reads the blocks alone.
        let statics_same = self.key.as_ref().is_some_and(|k| k.0 == epoch);
        self.key = Some((epoch, restores, pages));
        let r = self.reach();
        let mut terrain = Vec::new();
        if statics_same {
            self.solids.truncate(self.static_solids);
            terrain.clone_from(&self.terrain);
        } else {
            self.solids.clear();
            for cell in statics {
                self.solids
                    .extend(baked::solids_of(&cell.data, |i| cell.removed.contains(i)));
                if !cell.data.terrain.is_empty() {
                    terrain.push(cell.data.clone());
                }
            }
            self.static_solids = self.solids.len();
        }
        // The height tiles hashed again only when the cells holding them
        // change.
        let same = terrain.len() == self.terrain.len()
            && terrain
                .iter()
                .zip(&self.terrain)
                .all(|(a, b)| Arc::ptr_eq(a, b));
        if !same {
            self.grounds = terrain
                .iter()
                .flat_map(|c| &c.terrain)
                .map(|t| (t.bounds(), hash_height_tile(t)))
                .collect();
            self.terrain = terrain;
        }
        for t in store.matching(&[ids.body, ids.collider, ids.transform], &[ids.character]) {
            let table = store.table(t);
            for p in 0..table.pages() {
                let (Some(body), Some(collider), Some(transform)) = (
                    table.column::<Body>(p),
                    table.column::<Collider>(p),
                    table.column::<Transform>(p),
                ) else {
                    continue;
                };
                for r in 0..table.page_len(p) {
                    if BodyKind::from_index(i64::from(body[r].kind)) != Some(BodyKind::Block) {
                        continue;
                    }
                    let half = turned_half(transform[r].rot, collider[r].half.to_array());
                    let at = transform[r].at.to_array();
                    self.solids.push(Solid {
                        min: core::array::from_fn(|i| at[i] - half[i]),
                        max: core::array::from_fn(|i| at[i] + half[i]),
                    });
                }
            }
        }
        self.by_tile.clear();
        for (i, s) in self.solids.iter().enumerate() {
            for t in tiles_of(s.min, s.max, r) {
                self.by_tile.entry(t).or_default().push(i as u32);
            }
        }
        let mut tiles = core::mem::take(&mut self.tiles);
        tiles.retain(|&(class, t), (key, _)| *key == self.key_of(class, t));
        self.tiles = tiles;
    }

    /// The path from `from` to `to`: its waypoints after `from`, and
    /// whether it stops short of `to`; `None` when no surface is near
    /// `from` or `to`.
    fn path(&mut self, class: u8, from: [f32; 3], to: [f32; 3]) -> Option<(Vec<[f32; 3]>, bool)> {
        self.stats.searches += 1;
        let shape = self.shapes[usize::from(class)];
        let climb = shape.climb;
        let mut map = TileMap { cache: self, class };
        let a = snap(&mut map, from, climb)?;
        let b = snap(&mut map, to, climb)?;
        // The links whose ends stand on this class's surfaces.
        let ways = map.cache.ways.clone();
        let mut links = Vec::new();
        let mut ends = Vec::new();
        for w in &ways {
            if let (Some(f), Some(t)) = (snap(&mut map, w.from, climb), snap(&mut map, w.to, climb))
            {
                let cost = if w.cost > 0.0 {
                    w.cost
                } else {
                    planar(w.from, w.to)
                };
                links.push(Link {
                    from: f,
                    to: t,
                    cost,
                });
                ends.push(*w);
            }
        }
        let reach = Reach {
            climb,
            drop: shape.drop,
            jump: shape.jump,
            links: &links,
        };
        let (raw, expanded) = search::route_with(&mut map, a, b, &reach);
        map.cache.stats.expanded += expanded as u64;
        // A goal in a solid snaps to the walkable sample nearest it: a path
        // there stops short of the goal, as one ending on another surface of
        // its sample, a floor above or below it.
        let moved = b.g != grid::sample_of(to[0], to[2]);
        let short = moved || raw.last().is_none_or(|n| n.g != b.g || n.h != b.h);
        let taut = smooth(&mut map, &raw, climb);
        let mut out: Vec<[f32; 3]> = taut
            .iter()
            .skip(1)
            .map(|n: &Node| {
                let [x, z] = grid::centre(n.g);
                [x, n.h, z]
            })
            .collect();
        // A link's ends where it lies, so the walk knows it there.
        for (k, n) in taut.iter().enumerate().skip(1) {
            if n.link == NO_LINK {
                continue;
            }
            let w = ends[usize::from(n.link)];
            out[k - 1] = w.to;
            if k >= 2 {
                out[k - 2] = w.from;
            }
        }
        // The goal itself, not its sample's centre, when reached.
        match out.last_mut() {
            Some(last) if !short => *last = [to[0], b.h, to[2]],
            None if !short => out.push([to[0], b.h, to[2]]),
            _ => {}
        }
        out.truncate(MAX_WAYPOINTS);
        Some((out, short))
    }
}

/// The half extents of a box of half extents `half` turned by `rot`, as an
/// axis-aligned box.
fn turned_half(rot: viso_math::Quat, half: [f32; 3]) -> [f32; 3] {
    if rot == viso_math::Quat::IDENTITY {
        return half;
    }
    let axes = [
        rot.rotate(Vec3::new(half[0], 0.0, 0.0)),
        rot.rotate(Vec3::new(0.0, half[1], 0.0)),
        rot.rotate(Vec3::new(0.0, 0.0, half[2])),
    ];
    [
        axes[0].x.abs() + axes[1].x.abs() + axes[2].x.abs(),
        axes[0].y.abs() + axes[1].y.abs() + axes[2].y.abs(),
        axes[0].z.abs() + axes[1].z.abs() + axes[2].z.abs(),
    ]
}

/// The tiles of a class as the search reads them, built when first
/// reached.
struct TileMap<'a> {
    cache: &'a mut NavCache,
    class: u8,
}

impl Surfaces for TileMap<'_> {
    fn surfaces(&mut self, g: (i64, i64)) -> &[f32] {
        let (t, i, j) = split(g);
        let c = &mut *self.cache;
        let class = self.class;
        if !c.tiles.contains_key(&(class, t)) {
            let key = c.key_of(class, t);
            // Baked with a cell from what reaches it now, or built.
            let tile = match c.pool.take(t, key) {
                Some(tile) => {
                    c.stats.tiles_baked += 1;
                    tile
                }
                None => {
                    let ids = c.by_tile.get(&t).map_or(&[][..], |v| &v[..]);
                    let solids: Vec<Solid> = ids.iter().map(|&i| c.solids[i as usize]).collect();
                    let terrain: Vec<&HeightTile> =
                        c.terrain.iter().flat_map(|cell| &cell.terrain).collect();
                    c.stats.tiles_built += 1;
                    let shape = c.shapes[usize::from(class)];
                    Tile::build(t, &solids, &Terrain(&terrain), shape)
                }
            };
            c.tiles.insert((class, t), (key, tile));
        }
        c.tiles[&(class, t)].1.at(i, j)
    }
}

impl GameWorld {
    /// The path a character at `from` walks to `to`, its waypoints after
    /// `from`; empty when no surface is near either. When `to` cannot be
    /// reached, it ends as near it as the grid lets it.
    pub fn find_path(&self, from: Vec3, to: Vec3) -> Vec<Vec3> {
        self.resolve_statics();
        let store = self.store.borrow();
        let statics = self.statics.borrow();
        let mut nav = self.nav.borrow_mut();
        nav.refresh(
            &store,
            self.ids.nav_ids(),
            &statics.resident,
            statics.epoch,
            self.restores.get(),
        );
        nav.path(0, from.to_array(), to.to_array())
            .map(|(p, _)| p.into_iter().map(Vec3::from_array).collect())
            .unwrap_or_default()
    }

    /// [`find_path`](Self::find_path) for an agent of collider half
    /// extents `half`: on the grid of the size it fits.
    pub fn find_path_for(&self, half: Vec3, from: Vec3, to: Vec3) -> Vec<Vec3> {
        self.resolve_statics();
        let store = self.store.borrow();
        let statics = self.statics.borrow();
        let mut nav = self.nav.borrow_mut();
        nav.refresh(
            &store,
            self.ids.nav_ids(),
            &statics.resident,
            statics.epoch,
            self.restores.get(),
        );
        let class = nav.class_of(half.to_array());
        nav.path(class, from.to_array(), to.to_array())
            .map(|(p, _)| p.into_iter().map(Vec3::from_array).collect())
            .unwrap_or_default()
    }

    /// Has the nav server build its grid for each of `shapes`, smallest
    /// first (sorted here; none keeps the default), each agent walking the
    /// first its collider fits. Between ticks, alike on every peer of a
    /// session: the tiles are built again.
    pub fn set_nav_shapes(&self, shapes: &[NavAgentShape]) {
        let mut nav = self.nav.borrow_mut();
        let mut sorted: Vec<NavAgentShape> = shapes.iter().copied().take(255).collect();
        sorted.sort_by(|a, b| {
            a.radius
                .total_cmp(&b.radius)
                .then(a.height.total_cmp(&b.height))
        });
        if sorted.is_empty() {
            sorted.push(NavAgentShape::default());
        }
        nav.shapes = sorted;
        nav.tiles.clear();
    }

    /// Has the nav server join its surfaces by `links` too, in place of
    /// those laid before. Between ticks, alike on every peer of a session,
    /// as content: they are no part of a revision.
    pub fn set_nav_links(&self, links: &[NavLink]) {
        let mut nav = self.nav.borrow_mut();
        nav.ways.clear();
        for l in links {
            let (from, to) = (l.from.to_array(), l.to.to_array());
            if !from.iter().chain(&to).all(|c| c.is_finite()) {
                continue;
            }
            let cost = l.cost.max(0.0);
            nav.ways.push(Way {
                from,
                to,
                cost,
                kind: l.kind,
            });
            if l.two_way {
                nav.ways.push(Way {
                    from: to,
                    to: from,
                    cost,
                    kind: l.kind,
                });
            }
        }
    }

    /// Sends `id` walking to `goal` at `speed`: the path is found in the
    /// step of this tick. A body without a `Character` does not walk.
    pub(crate) fn go_to(&self, id: EntityId, goal: Vec3, speed: f32) -> Result<(), NativeError> {
        let writer = self.writer()?;
        if !goal.to_array().iter().all(|c| c.is_finite()) {
            return Err(NativeError::new("a goal is finite"));
        }
        let ids = self.ids;
        if !self.store.borrow().has_component(id, ids.character) {
            self.skip();
            return Ok(());
        }
        let pending = self
            .with_commands(writer, |c| Ok(c.pending_part::<NavAgent>(id).is_some()))
            .unwrap_or(false);
        // The path it walks is let go when the new one is found.
        let asked = |n: &mut NavAgent| {
            *n = NavAgent {
                path: n.path,
                ..NavAgent::to(goal, speed)
            }
        };
        if !pending && self.write(id, ids.nav, asked) {
            return Ok(());
        }
        self.with_commands(writer, |c| {
            c.insert(id, NavAgent::to(goal, speed));
            Ok(())
        })
    }

    /// Stops `id` walking a path, if it does.
    pub(crate) fn nav_stop(&self, id: EntityId) -> Result<(), NativeError> {
        self.writer()?;
        let nav = self.ids.nav;
        if self.store.borrow().has_component(id, nav) {
            self.write(id, nav, |n: &mut NavAgent| n.state = NavState::Idle as u32);
        }
        Ok(())
    }

    /// Whether `id` walks no path: it arrived, as near as it could get, or
    /// was never sent.
    pub fn nav_arrived(&self, id: EntityId) -> bool {
        self.store.borrow().get::<NavAgent>(id).is_none_or(|n| {
            n.state != NavState::Asked as u32 && n.state != NavState::Walking as u32
        })
    }

    /// What the nav server counted.
    pub fn nav_stats(&self) -> NavStats {
        self.nav.borrow().stats()
    }

    /// Has `cell` offer the nav tiles baked with it, in place of what it
    /// offered before: a tile the server needs is taken from them when it
    /// was built from what reaches it now.
    pub fn offer_nav(&self, cell: super::StaticCellKey, tiles: &[crate::level::NavTile]) {
        self.nav.borrow_mut().pool.offer(cell, tiles);
    }

    /// Has `cell` offer no nav tiles any more.
    pub fn withdraw_nav(&self, cell: super::StaticCellKey) {
        self.nav.borrow_mut().pool.withdraw(cell);
    }

    /// Finds the paths asked for and walks the agents of the regions that
    /// run this tick, before the physics step: their walks add to what
    /// their systems committed.
    pub(crate) fn nav_step(
        &self,
        store: &mut Store,
        statics: &[ResidentStatic],
        epoch: u64,
        dt: f32,
    ) {
        let ids = self.ids.nav_ids();
        let mut nav = self.nav.borrow_mut();
        let mut agents = core::mem::take(&mut nav.agents);
        agents.clear();
        let tick = self.tick.get();
        let activity = store.resource::<Activities>();
        for t in store.matching(&[ids.nav, ids.character, ids.transform], &[]) {
            let table = store.table(t);
            let scale = match activity {
                None => 1.0,
                Some(a) => {
                    if !a.yields(table.region(), tick, 1, 0) {
                        continue;
                    }
                    match a.of(table.region()) {
                        Activity::Reduced => a.reduced_every() as f32,
                        _ => 1.0,
                    }
                }
            };
            for p in 0..table.pages() {
                let (Some(agent), Some(transform)) =
                    (table.column::<NavAgent>(p), table.column::<Transform>(p))
                else {
                    continue;
                };
                let collider = table.column::<Collider>(p);
                let character = table.column::<Character>(p);
                for r in 0..table.page_len(p) {
                    let half = collider.map_or([0.4, 0.9, 0.4], |c| c[r].half.to_array());
                    // Standing agents too: the walking keep off them.
                    agents.push(StepAgent {
                        id: table.entities(p)[r],
                        table: t,
                        page: p,
                        row: r,
                        at: transform[r].at.to_array(),
                        agent: agent[r],
                        scale,
                        walk: [0.0; 2],
                        class: nav.class_of(half),
                        half_y: half[1],
                        on_floor: character.is_some_and(|c| c[r].on_floor),
                        jump: 0.0,
                        put: None,
                    });
                }
            }
        }
        let moving = |a: &StepAgent| {
            a.agent.state == NavState::Asked as u32 || a.agent.state == NavState::Walking as u32
        };
        nav.stats.walked = agents.iter().filter(|a| moving(a)).count() as u32;
        if tick.is_multiple_of(SWEEP_EVERY) {
            sweep(store, ids.nav);
        }
        if nav.stats.walked == 0 {
            nav.agents = agents;
            return;
        }
        // The paths asked for.
        if agents
            .iter()
            .any(|a| a.agent.state == NavState::Asked as u32)
        {
            nav.refresh(store, ids, statics, epoch, self.restores.get());
            let start = nav.stats.expanded;
            nav.stats.deferred = 0;
            for a in &mut agents {
                if a.agent.state != NavState::Asked as u32 {
                    continue;
                }
                // Past the step's budget, the rest ask again next step, in
                // the same order: a crowd asking at once spreads over ticks.
                if nav.stats.expanded - start >= STEP_BUDGET {
                    nav.stats.deferred += 1;
                    continue;
                }
                if a.agent.path != 0 {
                    let paths = paths_mut(store);
                    paths.remove(a.agent.path);
                }
                let found = nav.path(a.class, a.at, a.agent.goal.to_array());
                a.agent = match found {
                    Some((path, short)) if !path.is_empty() => NavAgent {
                        state: NavState::Walking as u32,
                        path: paths_mut(store).add(path.into()),
                        next: 0,
                        short,
                        ..a.agent
                    },
                    found => NavAgent {
                        state: NavState::Arrived as u32,
                        path: 0,
                        next: 0,
                        short: found.is_none_or(|f| f.1),
                        ..a.agent
                    },
                };
            }
        }
        // Along the paths: past a link's start its way is taken, and an
        // agent that jumps does over a gap ahead.
        let leaps = !nav.ways.is_empty() || nav.shapes.iter().any(|s| s.jump > 0.0);
        if leaps {
            nav.refresh(store, ids, statics, epoch, self.restores.get());
        }
        {
            let none = Paths::default();
            let paths = store.resource::<Paths>().unwrap_or(&none);
            for a in &mut agents {
                if a.agent.state != NavState::Walking as u32 {
                    continue;
                }
                let Some(path) = paths.get(a.agent.path).filter(|p| !p.is_empty()) else {
                    a.agent.state = NavState::Arrived as u32;
                    continue;
                };
                // A waypoint past the path's end is its last.
                let mut next = (a.agent.next as usize).min(path.len() - 1);
                while next + 1 < path.len() && planar(a.at, path[next]) <= PASS {
                    if let Some(w) = nav.way(path[next], path[next + 1]) {
                        match w.kind {
                            NavLinkKind::Walk => {}
                            NavLinkKind::Jump => {
                                a.jump = jump_speed(planar(w.from, w.to), a.agent.speed)
                            }
                            NavLinkKind::Teleport => {
                                a.put = Some([w.to[0], w.to[1] + a.half_y, w.to[2]]);
                                a.at = a.put.expect("just put");
                            }
                        }
                    }
                    next += 1;
                }
                let last = next + 1 == path.len();
                if last && planar(a.at, path[next]) <= ARRIVE {
                    a.agent.state = NavState::Arrived as u32;
                    continue;
                }
                a.agent.next = next as u32;
                a.walk = toward(a.at, path[next], a.agent.speed, dt * a.scale, last);
                let shape = nav.shapes[usize::from(a.class)];
                if shape.jump > 0.0 && a.on_floor && a.jump == 0.0 && a.put.is_none() {
                    // A gap one sample ahead, and the waypoint not below
                    // it as a drop is: a jump.
                    let feet = a.at[1] - a.half_y;
                    let (wx, wz) = (a.walk[0], a.walk[1]);
                    let speed = (wx * wx + wz * wz).sqrt();
                    if speed > 0.0 && path[next][1] >= feet - shape.climb {
                        let ahead = grid::STEP / speed;
                        let g = grid::sample_of(a.at[0] + wx * ahead, a.at[2] + wz * ahead);
                        let mut map = TileMap {
                            cache: &mut nav,
                            class: a.class,
                        };
                        if search::surface_near(&mut map, g, feet, shape.climb).is_none() {
                            a.jump = jump_speed(shape.jump, a.agent.speed);
                        }
                    }
                }
            }
        }
        let r = nav.reach();
        // Apart from each other: a push from each agent nearer than three
        // radii, by how much nearer, up to its speed, found in a grid of
        // cells that wide.
        let cell = SPACE * r;
        let mut order: Vec<(i64, i64, u32)> = agents
            .iter()
            .enumerate()
            .map(|(i, a)| {
                let (x, z) = (
                    (a.at[0] / cell).floor() as i64,
                    (a.at[2] / cell).floor() as i64,
                );
                (x, z, i as u32)
            })
            .collect();
        order.sort_unstable();
        let mut push = alloc::vec![[0.0f32; 2]; agents.len()];
        // How much of its walk each keeps: less behind one too near ahead,
        // so a crowd queues at a narrowing; never none, so two that each
        // have the other ahead still part.
        let mut keep = alloc::vec![1.0f32; agents.len()];
        for &(x, z, i) in &order {
            let a = &agents[i as usize];
            if a.agent.state != NavState::Walking as u32 {
                continue;
            }
            for dx in -1..=1 {
                let lo = order.partition_point(|e| (e.0, e.1) < (x + dx, z - 1));
                for &(ox, oz, j) in &order[lo..] {
                    if (ox, oz) > (x + dx, z + 1) {
                        break;
                    }
                    if j == i {
                        continue;
                    }
                    let b = &agents[j as usize];
                    let (ddx, ddz) = (a.at[0] - b.at[0], a.at[2] - b.at[2]);
                    let d2 = ddx * ddx + ddz * ddz;
                    if d2 >= cell * cell || (b.at[1] - a.at[1]).abs() > 1.0 {
                        continue;
                    }
                    let d = d2.sqrt();
                    let (ux, uz) = if d > 1e-4 {
                        (ddx / d, ddz / d)
                    } else if i < j {
                        (1.0, 0.0)
                    } else {
                        (-1.0, 0.0)
                    };
                    let k = (cell - d) / cell * a.agent.speed;
                    push[i as usize][0] += ux * k;
                    push[i as usize][1] += uz * k;
                    // Ahead: toward where it walks.
                    if a.walk[0] * -ddx + a.walk[1] * -ddz > 0.0 {
                        let near = 2.0 * nav.shapes[usize::from(a.class)].radius;
                        let f = ((d - near) / (cell - near)).clamp(MIN_KEEP, 1.0);
                        keep[i as usize] = keep[i as usize].min(f);
                    }
                }
            }
        }
        // A push off the grid is no push: the walls stand.
        if push.iter().any(|p| *p != [0.0; 2]) {
            nav.refresh(store, ids, statics, epoch, self.restores.get());
            for (a, p) in agents.iter().zip(&mut push) {
                if *p == [0.0; 2] {
                    continue;
                }
                let shape = nav.shapes[usize::from(a.class)];
                let mut map = TileMap {
                    cache: &mut nav,
                    class: a.class,
                };
                let ahead = PUSH_AHEAD;
                let x = a.at[0] + (a.walk[0] + p[0]) * ahead;
                let z = a.at[2] + (a.walk[1] + p[1]) * ahead;
                // Its feet: its centre is half its collider up.
                let feet = a.at[1] - a.half_y;
                let g = grid::sample_of(x, z);
                if search::surface_near(&mut map, g, feet, shape.climb + 0.5).is_none() {
                    *p = [0.0; 2];
                }
            }
        }
        // The walks and the agents written.
        for ((a, push), keep) in agents.iter_mut().zip(&push).zip(&keep) {
            let walk = [
                (a.walk[0] * keep + push[0]) * a.scale,
                (a.walk[1] * keep + push[1]) * a.scale,
            ];
            if walk != [0.0; 2] || a.jump > 0.0 {
                let jump = a.jump;
                match store.column_mut::<Character>(a.table, a.page) {
                    Some(c) => {
                        c[a.row].walk.x += walk[0];
                        c[a.row].walk.z += walk[1];
                        c[a.row].jump += jump;
                    }
                    // A tracked column is written through its guard.
                    None => {
                        if let Some(mut c) = store.get_mut::<Character>(a.id) {
                            c.walk.x += walk[0];
                            c.walk.z += walk[1];
                            c.jump += jump;
                        }
                    }
                }
            }
            if let Some(to) = a.put {
                if let Some(mut t) = store.get_mut::<Transform>(a.id) {
                    t.at = Vec3::from_array(to);
                }
                self.break_at(a.id);
            }
            if a.agent.state == NavState::Arrived as u32 && a.agent.path != 0 {
                paths_mut(store).remove(a.agent.path);
                a.agent.path = 0;
                a.agent.next = 0;
            }
            let before = store
                .table(a.table)
                .column::<NavAgent>(a.page)
                .map(|c| c[a.row]);
            if before != Some(a.agent) {
                match store.column_mut::<NavAgent>(a.table, a.page) {
                    Some(n) => n[a.row] = a.agent,
                    None => {
                        if let Some(mut n) = store.get_mut::<NavAgent>(a.id) {
                            *n = a.agent;
                        }
                    }
                }
            }
        }
        nav.agents = agents;
    }
}

/// The paths for a write, held from the first.
fn paths_mut(store: &mut Store) -> &mut Paths {
    if store.resource::<Paths>().is_none() {
        store.insert_resource(Paths::default());
    }
    store.resource_mut::<Paths>().expect("just held")
}

/// Lets go of the paths no agent names.
fn sweep(store: &mut Store, nav: ComponentId) {
    let Some(paths) = store.resource::<Paths>() else {
        return;
    };
    if paths.is_empty() {
        return;
    }
    let mut named = alloc::vec![false; paths.entries.len()];
    for t in store.matching(&[nav], &[]) {
        let table = store.table(t);
        for p in 0..table.pages() {
            for a in table.column::<NavAgent>(p).unwrap_or_default() {
                if let Some(i) = a.path.checked_sub(1)
                    && let Some(n) = named.get_mut(i as usize)
                {
                    *n = true;
                }
            }
        }
    }
    let stale: Vec<u32> = paths
        .entries
        .iter()
        .zip(&named)
        .enumerate()
        .filter(|(_, (e, named))| e.is_some() && !**named)
        .map(|(i, _)| i as u32 + 1)
        .collect();
    if !stale.is_empty() {
        let paths = paths_mut(store);
        for id in stale {
            paths.remove(id);
        }
    }
}

/// The speed up a jump `wide` metres at `speed` along takes off at: enough
/// to clear a little more than half a metre, and to stay up the time the
/// way across takes.
fn jump_speed(wide: f32, speed: f32) -> f32 {
    let clear = (2.0 * super::GRAVITY * 0.6).sqrt();
    let across = if speed > 0.0 {
        super::GRAVITY * (wide + 0.5) / (2.0 * speed)
    } else {
        clear
    };
    clear.max(across)
}

impl NavCache {
    /// The link from `from` to `to`, the ends of a path's two waypoints,
    /// if they are one's.
    fn way(&self, from: [f32; 3], to: [f32; 3]) -> Option<Way> {
        if self.ways.is_empty() {
            return None;
        }
        let same = |a: [f32; 3], b: [f32; 3]| a.map(f32::to_bits) == b.map(f32::to_bits);
        self.ways
            .iter()
            .find(|w| same(w.from, from) && same(w.to, to))
            .copied()
    }
}

/// The horizontal distance from `a` to `b`.
fn planar(a: [f32; 3], b: [f32; 3]) -> f32 {
    let (dx, dz) = (b[0] - a[0], b[2] - a[2]);
    (dx * dx + dz * dz).sqrt()
}

/// The walk from `at` toward `to` at `speed`; on the last leg, slowing to
/// land on it within `dt`.
fn toward(at: [f32; 3], to: [f32; 3], speed: f32, dt: f32, last: bool) -> [f32; 2] {
    let (dx, dz) = (to[0] - at[0], to[2] - at[2]);
    let distance = (dx * dx + dz * dz).sqrt();
    if distance <= 0.0 || dt <= 0.0 {
        return [0.0; 2];
    }
    let speed = if last {
        speed.min(distance / dt)
    } else {
        speed
    };
    [dx / distance * speed, dz / distance * speed]
}

#[cfg(test)]
mod tests {
    use alloc::vec;
    use alloc::vec::Vec;

    use super::{Paths, tiles_of};
    use crate::storage::Resource;

    /// `entries` empty paths and the free list `free`, saved and loaded.
    fn round(entries: usize, free: Vec<u32>) -> Option<Paths> {
        let paths = Paths {
            entries: vec![None; entries],
            free,
        };
        let mut bytes = Vec::new();
        assert!(paths.save(&mut bytes));
        Paths::load(&bytes)
    }

    #[test]
    fn paths_load_a_free_list_naming_each_empty_entry_once() {
        assert!(round(2, vec![1, 0]).is_some());
        assert!(round(2, vec![0, 0]).is_none(), "an entry freed twice");
        assert!(
            round(2, vec![0]).is_none(),
            "an entry neither held nor free"
        );
    }

    #[test]
    fn a_solid_at_the_end_of_the_tiles_reaches_the_last() {
        let far = [1e30, 0.0, 1e30];
        assert_eq!(tiles_of(far, far, 0.0).count(), 1);
        let edge = [f32::INFINITY; 3];
        assert_eq!(
            tiles_of(edge, edge, 1.0).collect::<Vec<_>>(),
            [(i32::MAX, i32::MAX)]
        );
    }
}
