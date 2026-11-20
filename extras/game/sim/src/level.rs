//! Levels: a [`Scene`](crate::Scene) baked into cells of `[world]
//! cell_size`, what a release game loads instead of running the scene.
//!
//! Each cell holds:
//! - a dynamic page image: the rows its entities spawn, in the runtime's
//!   tables and pages ([`Store::encode_rows`](crate::storage::Store)), with
//!   cell-local ids, checked against the build by the layouts' hash;
//! - a static cell: the static geometry as boxes, a collider each, and the
//!   batches drawing them, by mesh; its scatter, drawn and collided
//!   with by nothing, gone past its reach; and its terrain tiles;
//! - nav tile slots, empty until navigation bakes;
//! - its bounds, and an HLOD proxy: a box per batch.
//!
//! A cell is baked from its items alone, so the bake is incremental: a
//! [`BakeCache`] keeps each cell's encoding by the hash of what it is baked
//! from, and a scene changed in one cell bakes that cell again.
//!
//! A level's [`hash`](Level::hash) covers every cell's content and the
//! layouts. It names the content a run is played on, as the build hash names
//! its code: a tape and a rollback session carry it.

use alloc::collections::BTreeMap;
use alloc::vec::Vec;

use viso_behavior::native::ModelRef;
use viso_ende::{DecodeError, Decoder, Encoder};

use crate::EntityId;
use crate::kit::{Model, Sprite};
use crate::scene::SceneKey;
use crate::storage::Hasher;
use crate::world::Bundle;

mod bake;
mod height;
mod light;
mod sky;

#[cfg(feature = "std")]
pub use bake::bake_module;
pub use bake::{BakeError, bake, scenes};
pub use height::{GROUND_LAYERS, HeightTile, LAYERS, SunMap, ground_splat};
pub use sky::{SKY_REACH, ScatterSky};

const MAGIC: [u8; 4] = *b"VLV1";
const CELL_MAGIC: [u8; 4] = *b"VLC1";

/// The bake's own version: a change to what a cell holds bakes every cell
/// again.
pub(crate) const BAKE_VERSION: u64 = 10;

/// An axis-aligned box, by its corners.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bounds {
    pub min: [f32; 3],
    pub max: [f32; 3],
}

impl Bounds {
    /// The box holding nothing, which any box grows it to.
    pub const EMPTY: Bounds = Bounds {
        min: [f32::INFINITY; 3],
        max: [f32::NEG_INFINITY; 3],
    };

    /// The box of centre `at` and half extents `half`.
    pub fn around(at: [f32; 3], half: [f32; 3]) -> Bounds {
        Bounds {
            min: [at[0] - half[0], at[1] - half[1], at[2] - half[2]],
            max: [at[0] + half[0], at[1] + half[1], at[2] + half[2]],
        }
    }

    /// Whether it holds nothing.
    pub fn is_empty(&self) -> bool {
        (0..3).any(|i| self.min[i] > self.max[i])
    }

    /// Grown to hold `other` too.
    pub fn union(self, other: Bounds) -> Bounds {
        Bounds {
            min: core::array::from_fn(|i| self.min[i].min(other.min[i])),
            max: core::array::from_fn(|i| self.max[i].max(other.max[i])),
        }
    }

    fn write(&self, enc: &mut Encoder) {
        self.min
            .iter()
            .chain(&self.max)
            .for_each(|&v| enc.write_f32(v));
    }

    fn read(dec: &mut Decoder<'_>) -> Result<Bounds, DecodeError> {
        let mut v = [0.0f32; 6];
        for x in &mut v {
            *x = dec.read_f32()?;
        }
        Ok(Bounds {
            min: [v[0], v[1], v[2]],
            max: [v[3], v[4], v[5]],
        })
    }
}

/// What a static batch draws.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StaticMesh {
    /// A Kit model.
    Kit(Model),
    /// A glTF model.
    Asset(ModelRef),
}

impl StaticMesh {
    fn order(self) -> (u8, u64) {
        match self {
            StaticMesh::Kit(model) => (0, model as u64),
            StaticMesh::Asset(asset) => (1, asset.0),
        }
    }
}

impl Ord for StaticMesh {
    fn cmp(&self, other: &StaticMesh) -> core::cmp::Ordering {
        self.order().cmp(&other.order())
    }
}

impl PartialOrd for StaticMesh {
    fn partial_cmp(&self, other: &StaticMesh) -> Option<core::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

/// A static cell's boxes of one mesh.
#[derive(Debug, Clone, PartialEq)]
pub struct StaticBatch {
    pub mesh: StaticMesh,
    /// The boxes it draws, by index into [`StaticCell::boxes`], ascending.
    pub boxes: Vec<u32>,
}

/// A static item's box: its centre and half extents, its placement and its
/// collider, as a block body's; `one_way`, it stops only what comes down
/// onto its top; `decor`, it is drawn and nothing collides with it (a
/// tree's leaves and twigs).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StaticBox {
    pub at: [f32; 3],
    pub half: [f32; 3],
    pub one_way: bool,
    pub decor: bool,
}

impl StaticBox {
    /// Its corners.
    pub fn bounds(&self) -> Bounds {
        Bounds::around(self.at, self.half)
    }
}

/// One scattered copy of a model: where its centre stands, its turn about
/// `y` in radians and its scale.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScatterItem {
    pub at: [f32; 3],
    pub yaw: f32,
    pub scale: f32,
}

/// A static cell's scatter of one Kit model at one size: drawn only, no
/// collider and no entity, and only within `reach` metres of the camera,
/// fading out before it.
#[derive(Debug, Clone, PartialEq)]
pub struct ScatterBatch {
    pub model: Model,
    /// The model's half extents at scale 1.
    pub half: [f32; 3],
    pub reach: f32,
    pub items: Vec<ScatterItem>,
}

impl ScatterBatch {
    /// The box holding every item, turned any way about `y`.
    pub fn bounds(&self) -> Bounds {
        let side = self.half[0].hypot(self.half[2]);
        self.items.iter().fold(Bounds::EMPTY, |acc, i| {
            let s = i.scale;
            acc.union(Bounds::around(i.at, [side * s, self.half[1] * s, side * s]))
        })
    }

    /// The box holding `item`, turned by its yaw.
    pub fn item_bounds(&self, item: &ScatterItem) -> Bounds {
        let (sin, cos) = item.yaw.sin_cos();
        let (sin, cos) = (sin.abs(), cos.abs());
        let [x, y, z] = self.half.map(|h| h * item.scale);
        Bounds::around(item.at, [cos * x + sin * z, y, sin * x + cos * z])
    }

    /// Whether items of `model` at `half` within `reach` draw with its own.
    fn draws_as(&self, model: Model, half: [f32; 3], reach: f32) -> bool {
        self.model == model
            && self.half.map(f32::to_bits) == half.map(f32::to_bits)
            && self.reach.to_bits() == reach.to_bits()
    }
}

/// A cell's static geometry: no entity, component or page. A world holds
/// the resident ones behind an `Arc`, by cell and [`hash`](Self::hash).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct StaticCell {
    /// Each static item's box, in scene order.
    pub boxes: Vec<StaticBox>,
    /// The boxes by mesh, ordered by mesh.
    pub batches: Vec<StaticBatch>,
    /// What is scattered over it, by model, size and reach, in the order
    /// first scattered.
    pub scatter: Vec<ScatterBatch>,
    /// Its pieces of terrain: drawn, collided with and stood on.
    pub terrain: Vec<HeightTile>,
    /// The tiles of tilemaps laid over it, drawn in a flat view; the solid
    /// ones are boxes too, drawn as nothing.
    pub tiles: Vec<TileLayer>,
}

/// The most columns or rows a tilemap has.
pub const MAX_TILEMAP: usize = 4096;

/// Tiles of a tilemap: cells of a sheet, each a square `size` metres
/// across, drawn in a flat view in the sheet's layer. Standing, columns run
/// along `+x` and rows down `-y` from the top left corner `corner`; lying,
/// rows run along `+z`.
#[derive(Debug, Clone, PartialEq)]
pub struct TileLayer {
    /// Its image, grid, layer and tint, as a sprite's; the cell is each
    /// tile's.
    pub sheet: Sprite,
    pub corner: [f32; 3],
    pub size: f32,
    pub lying: bool,
    /// Each tile: its column, row and cell of the sheet.
    pub tiles: Vec<[u16; 3]>,
}

impl TileLayer {
    /// The centre of the tile at column `col` and row `row`.
    pub fn centre(&self, col: u16, row: u16) -> [f32; 3] {
        let [x, y, z] = self.corner;
        let (c, r) = (
            (f32::from(col) + 0.5) * self.size,
            (f32::from(row) + 0.5) * self.size,
        );
        if self.lying {
            [x + c, y, z + r]
        } else {
            [x + c, y - r, z]
        }
    }

    /// Its tiles, split by the static cell each stands in.
    pub(crate) fn split(&self, cell_size: Option<f32>) -> BTreeMap<(i32, i32), TileLayer> {
        let mut out: BTreeMap<(i32, i32), TileLayer> = BTreeMap::new();
        for &t in &self.tiles {
            let key = crate::world::static_key(cell_size, self.centre(t[0], t[1]));
            out.entry(key)
                .or_insert_with(|| TileLayer {
                    tiles: Vec::new(),
                    ..self.clone()
                })
                .tiles
                .push(t);
        }
        out
    }

    /// The box holding its tiles, flat across their plane.
    pub fn bounds(&self) -> Bounds {
        let h = self.size * 0.5;
        let half = if self.lying { [h, 0.0, h] } else { [h, h, 0.0] };
        self.tiles.iter().fold(Bounds::EMPTY, |acc, t| {
            acc.union(Bounds::around(self.centre(t[0], t[1]), half))
        })
    }

    pub(crate) fn write(&self, enc: &mut Encoder) {
        self.sheet.write(enc);
        self.corner
            .iter()
            .chain([&self.size])
            .for_each(|&v| enc.write_f32(v));
        enc.write_bool(self.lying);
        enc.write_varint(self.tiles.len() as u64);
        for t in &self.tiles {
            t.iter().for_each(|&v| enc.write_varint(u64::from(v)));
        }
    }

    fn read(dec: &mut Decoder<'_>) -> Result<TileLayer, DecodeError> {
        let sheet = Sprite::read(dec)?;
        let mut v = [0.0f32; 4];
        for x in &mut v {
            *x = dec.read_f32()?;
        }
        let lying = dec.read_bool()?;
        let n = dec.read_count(usize::MAX)?;
        let mut tiles = Vec::with_capacity(n.min(1 << 16));
        for _ in 0..n {
            let mut t = [0u16; 3];
            for x in &mut t {
                let at = dec.position();
                *x = u16::try_from(dec.read_varint()?)
                    .map_err(|_| DecodeError::Malformed { offset: at })?;
            }
            tiles.push(t);
        }
        Ok(TileLayer {
            sheet,
            corner: [v[0], v[1], v[2]],
            size: v[3],
            lying,
            tiles,
        })
    }
}

impl StaticCell {
    /// The cell moved by `by`: every box, scattered copy, height tile and
    /// tilemap.
    pub fn shifted(&self, by: [f32; 3]) -> StaticCell {
        let add = |p: [f32; 3]| [p[0] + by[0], p[1] + by[1], p[2] + by[2]];
        let mut cell = self.clone();
        for b in &mut cell.boxes {
            b.at = add(b.at);
        }
        for batch in &mut cell.scatter {
            for item in &mut batch.items {
                item.at = add(item.at);
            }
        }
        for tile in &mut cell.terrain {
            tile.origin = [tile.origin[0] + by[0], tile.origin[1] + by[2]];
            if by[1] != 0.0 {
                tile.heights.iter_mut().for_each(|h| *h += by[1]);
            }
        }
        for layer in &mut cell.tiles {
            layer.corner = add(layer.corner);
        }
        cell
    }

    /// The nav tiles of this cell alone, for the default agent: what a bake
    /// keeps with it, for a world it is resident in to take
    /// ([`GameWorld::offer_nav`](crate::GameWorld::offer_nav)).
    pub fn bake_nav(&self) -> Vec<NavTile> {
        crate::world::nav::bake_nav(self, crate::world::NavAgentShape::default())
    }

    /// The static cell of `items`, in order: each a box of its place and
    /// half extents, batched by the mesh it draws.
    pub fn of<'a>(items: impl IntoIterator<Item = &'a Bundle>) -> StaticCell {
        StaticCell::default().with(items)
    }

    /// It with `items` after its own boxes, batched with them by mesh.
    pub fn with<'a>(&self, items: impl IntoIterator<Item = &'a Bundle>) -> StaticCell {
        let mut cell = StaticCell {
            boxes: self.boxes.clone(),
            batches: Vec::new(),
            scatter: self.scatter.clone(),
            terrain: self.terrain.clone(),
            tiles: self.tiles.clone(),
        };
        let mut by_mesh: BTreeMap<StaticMesh, Vec<u32>> = self
            .batches
            .iter()
            .map(|b| (b.mesh, b.boxes.clone()))
            .collect();
        let first = cell.boxes.len();
        for (i, bundle) in items.into_iter().enumerate() {
            let i = first + i;
            cell.boxes.push(StaticBox {
                at: bundle.placed().unwrap_or_default(),
                half: bundle.half_extents().unwrap_or([0.5; 3]),
                one_way: bundle.is_one_way(),
                decor: bundle.is_decor(),
            });
            let mesh = match bundle.asset_id() {
                0 => StaticMesh::Kit(bundle.drawn_as()),
                asset => StaticMesh::Asset(ModelRef(asset)),
            };
            by_mesh.entry(mesh).or_default().push(i as u32);
        }
        cell.batches = by_mesh
            .into_iter()
            .map(|(mesh, boxes)| StaticBatch { mesh, boxes })
            .collect();
        cell
    }

    /// It with `items` scattered after its own scatter: each a model at
    /// its half extents, the reach it is drawn within, and the item. A copy
    /// over its terrain stands on the terrain rather than its plane.
    pub fn with_scatter(
        &self,
        items: impl IntoIterator<Item = (Model, [f32; 3], f32, ScatterItem)>,
    ) -> StaticCell {
        let mut cell = self.clone();
        for (model, half, reach, mut item) in items {
            let [x, _, z] = item.at;
            if let Some(ground) = self.ground_over([x, z], [x, z]) {
                item.at[1] = ground + half[1] * item.scale;
            }
            match cell
                .scatter
                .iter_mut()
                .find(|b| b.draws_as(model, half, reach))
            {
                Some(batch) => batch.items.push(item),
                None => cell.scatter.push(ScatterBatch {
                    model,
                    half,
                    reach,
                    items: alloc::vec![item],
                }),
            }
        }
        cell
    }

    /// Whether it holds nothing: no box, scatter, terrain or tile.
    pub fn is_empty(&self) -> bool {
        self.boxes.is_empty()
            && self.scatter.is_empty()
            && self.terrain.is_empty()
            && self.tiles.is_empty()
    }

    /// It with `layers` after its own tiles.
    pub fn with_tiles(&self, layers: impl IntoIterator<Item = TileLayer>) -> StaticCell {
        let mut cell = self.clone();
        cell.tiles.extend(layers);
        cell
    }

    /// It with `tiles` after its own terrain.
    pub fn with_terrain(&self, tiles: impl IntoIterator<Item = HeightTile>) -> StaticCell {
        let mut cell = self.clone();
        cell.terrain.extend(tiles);
        cell
    }

    /// The boxes of what stands on its terrain, shading it: its boxes and
    /// its scattered copies' ([`HeightTile::occlusion_by`]).
    pub fn occluders(&self) -> Vec<Bounds> {
        let mut out: Vec<Bounds> = self.boxes.iter().map(StaticBox::bounds).collect();
        for batch in &self.scatter {
            out.extend(batch.items.iter().map(|i| batch.item_bounds(i)));
        }
        out
    }

    /// The highest of its terrain over the rectangle `lo..hi` in `x` and
    /// `z`, `None` where no tile lies under it.
    pub fn ground_over(&self, lo: [f32; 2], hi: [f32; 2]) -> Option<f32> {
        self.terrain
            .iter()
            .filter_map(|t| t.highest_over(lo, hi))
            .reduce(f32::max)
    }

    /// The box holding every box, everything scattered and its terrain.
    pub fn bounds(&self) -> Bounds {
        let boxes = self
            .boxes
            .iter()
            .fold(Bounds::EMPTY, |acc, b| acc.union(b.bounds()));
        let strewn = self
            .scatter
            .iter()
            .fold(boxes, |acc, b| acc.union(b.bounds()));
        let ground = self
            .terrain
            .iter()
            .fold(strewn, |acc, t| acc.union(t.bounds()));
        self.tiles
            .iter()
            .fold(ground, |acc, t| acc.union(t.bounds()))
    }

    /// The hash of its content: what a world's resident set names it by.
    ///
    /// A cell without scatter, terrain, tiles, one-way or decor boxes
    /// hashes by its boxes and batches alone.
    pub fn hash(&self) -> u64 {
        let mut enc = Encoder::new();
        self.write_boxes(&mut enc);
        let one_way = self.boxes.iter().any(|b| b.one_way);
        let decor = self.boxes.iter().any(|b| b.decor);
        if one_way
            || decor
            || !(self.scatter.is_empty() && self.terrain.is_empty() && self.tiles.is_empty())
        {
            self.write_rest(&mut enc);
        }
        if one_way || decor {
            self.write_one_way(&mut enc);
        }
        if decor {
            self.write_decor(&mut enc);
        }
        let mut h = Hasher::new(0x7374_6174_6963_7331);
        h.bytes(enc.as_bytes());
        h.finish()
    }

    fn write(&self, enc: &mut Encoder) {
        self.write_boxes(enc);
        self.write_rest(enc);
        self.write_one_way(enc);
        self.write_decor(enc);
    }

    /// Which of its boxes are decor, ascending.
    fn write_decor(&self, enc: &mut Encoder) {
        let n = self.boxes.iter().filter(|b| b.decor).count();
        enc.write_varint(n as u64);
        for (i, _) in self.boxes.iter().enumerate().filter(|(_, b)| b.decor) {
            enc.write_varint(i as u64);
        }
    }

    /// Which of its boxes are one-way, ascending.
    fn write_one_way(&self, enc: &mut Encoder) {
        let n = self.boxes.iter().filter(|b| b.one_way).count();
        enc.write_varint(n as u64);
        for (i, _) in self.boxes.iter().enumerate().filter(|(_, b)| b.one_way) {
            enc.write_varint(i as u64);
        }
    }

    /// Its boxes and batches.
    fn write_boxes(&self, enc: &mut Encoder) {
        enc.write_varint(self.boxes.len() as u64);
        for b in &self.boxes {
            b.at.iter().chain(&b.half).for_each(|&v| enc.write_f32(v));
        }
        enc.write_varint(self.batches.len() as u64);
        for batch in &self.batches {
            match batch.mesh {
                StaticMesh::Kit(model) => {
                    enc.write_u8(0);
                    enc.write_varint(model as u64);
                }
                StaticMesh::Asset(asset) => {
                    enc.write_u8(1);
                    enc.write_u64(asset.0);
                }
            }
            enc.write_varint(batch.boxes.len() as u64);
            batch
                .boxes
                .iter()
                .for_each(|&b| enc.write_varint(u64::from(b)));
        }
    }

    /// Its scatter, terrain and tiles.
    fn write_rest(&self, enc: &mut Encoder) {
        enc.write_varint(self.scatter.len() as u64);
        for batch in &self.scatter {
            enc.write_varint(batch.model as u64);
            batch.half.iter().for_each(|&v| enc.write_f32(v));
            enc.write_f32(batch.reach);
            enc.write_varint(batch.items.len() as u64);
            for i in &batch.items {
                i.at.iter()
                    .chain([&i.yaw, &i.scale])
                    .for_each(|&v| enc.write_f32(v));
            }
        }
        enc.write_varint(self.terrain.len() as u64);
        for t in &self.terrain {
            t.write(enc);
        }
        enc.write_varint(self.tiles.len() as u64);
        for t in &self.tiles {
            t.write(enc);
        }
    }

    fn read(dec: &mut Decoder<'_>) -> Result<StaticCell, DecodeError> {
        let n = dec.read_count(usize::MAX)?;
        let mut boxes = Vec::with_capacity(n.min(1 << 16));
        for _ in 0..n {
            let mut v = [0.0f32; 6];
            for x in &mut v {
                *x = dec.read_f32()?;
            }
            boxes.push(StaticBox {
                at: [v[0], v[1], v[2]],
                half: [v[3], v[4], v[5]],
                one_way: false,
                decor: false,
            });
        }
        let n = dec.read_count(usize::MAX)?;
        let mut batches = Vec::with_capacity(n.min(1024));
        for _ in 0..n {
            let at = dec.position();
            let mesh = match dec.read_u8()? {
                0 => {
                    let index = i64::try_from(dec.read_varint()?).unwrap_or(-1);
                    StaticMesh::Kit(
                        Model::from_index(index).ok_or(DecodeError::Malformed { offset: at })?,
                    )
                }
                1 => StaticMesh::Asset(ModelRef(dec.read_u64()?)),
                _ => return Err(DecodeError::Malformed { offset: at }),
            };
            let k = dec.read_count(boxes.len())?;
            let mut indices = Vec::with_capacity(k);
            for _ in 0..k {
                let at = dec.position();
                let b = u32::try_from(dec.read_varint()?)
                    .ok()
                    .filter(|&b| (b as usize) < boxes.len())
                    .ok_or(DecodeError::Malformed { offset: at })?;
                indices.push(b);
            }
            batches.push(StaticBatch {
                mesh,
                boxes: indices,
            });
        }
        let n = dec.read_count(usize::MAX)?;
        let mut scatter = Vec::with_capacity(n.min(1024));
        for _ in 0..n {
            let at = dec.position();
            let index = i64::try_from(dec.read_varint()?).unwrap_or(-1);
            let model = Model::from_index(index).ok_or(DecodeError::Malformed { offset: at })?;
            let mut v = [0.0f32; 4];
            for x in &mut v {
                *x = dec.read_f32()?;
            }
            let k = dec.read_count(usize::MAX)?;
            let mut items = Vec::with_capacity(k.min(1 << 16));
            for _ in 0..k {
                let mut i = [0.0f32; 5];
                for x in &mut i {
                    *x = dec.read_f32()?;
                }
                items.push(ScatterItem {
                    at: [i[0], i[1], i[2]],
                    yaw: i[3],
                    scale: i[4],
                });
            }
            scatter.push(ScatterBatch {
                model,
                half: [v[0], v[1], v[2]],
                reach: v[3],
                items,
            });
        }
        let n = dec.read_count(usize::MAX)?;
        let mut terrain = Vec::with_capacity(n.min(64));
        for _ in 0..n {
            terrain.push(HeightTile::read(dec)?);
        }
        let n = dec.read_count(usize::MAX)?;
        let mut tiles = Vec::with_capacity(n.min(64));
        for _ in 0..n {
            tiles.push(TileLayer::read(dec)?);
        }
        let n = dec.read_count(boxes.len())?;
        for _ in 0..n {
            let at = dec.position();
            let i = usize::try_from(dec.read_varint()?).unwrap_or(usize::MAX);
            boxes
                .get_mut(i)
                .ok_or(DecodeError::Malformed { offset: at })?
                .one_way = true;
        }
        let n = dec.read_count(boxes.len())?;
        for _ in 0..n {
            let at = dec.position();
            let i = usize::try_from(dec.read_varint()?).unwrap_or(usize::MAX);
            boxes
                .get_mut(i)
                .ok_or(DecodeError::Malformed { offset: at })?
                .decor = true;
        }
        Ok(StaticCell {
            boxes,
            batches,
            scatter,
            terrain,
            tiles,
        })
    }
}

/// A cell's entities as runtime pages.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PageImage {
    /// The rows, as [`Store::encode_rows`](crate::storage::Store::encode_rows)
    /// writes them: ids from 0, local to the cell.
    pub bytes: Vec<u8>,
    /// The entities it holds.
    pub entities: u32,
    /// The content hash of the store it restores into, which an unloaded
    /// cell's rows are compared with.
    pub hash: u64,
}

/// A navigation tile's baked data.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct NavTile {
    pub bytes: Vec<u8>,
}

/// One baked cell.
#[derive(Debug, Clone, PartialEq)]
pub struct LevelCell {
    /// The cell, `None` for the entities with no position.
    pub cell: Option<(i32, i32)>,
    /// The hash of what it was baked from: its cache key.
    pub input: u64,
    pub bounds: Bounds,
    pub image: PageImage,
    pub statics: StaticCell,
    pub nav: Vec<NavTile>,
    /// A box per static batch, drawn far away and before the cell is
    /// resident.
    pub hlod: Vec<Bounds>,
    /// The cell-local entity of each scene key it holds, by key.
    pub keys: Vec<(SceneKey, EntityId)>,
    /// The hash of its encoding.
    pub hash: u64,
}

impl LevelCell {
    /// The cell as a cache keeps it.
    pub fn encode(&self) -> Vec<u8> {
        let mut enc = Encoder::new();
        self.write(&mut enc);
        enc.into_bytes()
    }

    /// A cell [`encode`](LevelCell::encode) wrote.
    ///
    /// # Errors
    ///
    /// When the bytes are no cell.
    pub fn decode(bytes: &[u8]) -> Result<LevelCell, DecodeError> {
        let mut dec = Decoder::new(bytes);
        let cell = LevelCell::read(&mut dec, bytes)?;
        dec.finish()?;
        Ok(cell)
    }

    /// Its encoding, its hash set to the encoding's.
    pub(crate) fn seal(&mut self) -> Vec<u8> {
        let bytes = self.encode();
        let tail: [u8; 8] = bytes[bytes.len() - 8..].try_into().expect("8 bytes");
        self.hash = u64::from_le_bytes(tail);
        bytes
    }

    fn write(&self, enc: &mut Encoder) {
        enc.write_raw(&CELL_MAGIC);
        let start = enc.as_bytes().len();
        self.write_body(enc);
        // The hash closes the cell, over what came before it.
        let mut h = Hasher::new(BAKE_VERSION);
        h.bytes(&enc.as_bytes()[start..]);
        enc.write_u64(h.finish());
    }

    fn write_body(&self, enc: &mut Encoder) {
        match self.cell {
            Some((x, z)) => {
                enc.write_bool(true);
                enc.write_varint_signed(i64::from(x));
                enc.write_varint_signed(i64::from(z));
            }
            None => enc.write_bool(false),
        }
        enc.write_u64(self.input);
        self.bounds.write(enc);
        enc.write_varint(u64::from(self.image.entities));
        enc.write_u64(self.image.hash);
        enc.write_bytes(&self.image.bytes);
        self.statics.write(enc);
        enc.write_varint(self.nav.len() as u64);
        for tile in &self.nav {
            enc.write_bytes(&tile.bytes);
        }
        enc.write_varint(self.hlod.len() as u64);
        for b in &self.hlod {
            b.write(enc);
        }
        enc.write_varint(self.keys.len() as u64);
        for (key, id) in &self.keys {
            enc.write_u64(key.0);
            enc.write_varint(u64::from(id.index()));
            enc.write_varint(u64::from(id.generation()));
        }
    }

    fn read(dec: &mut Decoder<'_>, bytes: &[u8]) -> Result<LevelCell, DecodeError> {
        let offset = dec.position();
        if *dec.read_array::<4>()? != CELL_MAGIC {
            return Err(DecodeError::Malformed { offset });
        }
        let start = dec.position();
        let int = |dec: &mut Decoder<'_>| {
            let at = dec.position();
            i32::try_from(dec.read_varint_signed()?)
                .map_err(|_| DecodeError::Malformed { offset: at })
        };
        let u32_of = |dec: &mut Decoder<'_>| {
            let at = dec.position();
            u32::try_from(dec.read_varint()?).map_err(|_| DecodeError::Malformed { offset: at })
        };
        let cell = match dec.read_bool()? {
            true => Some((int(dec)?, int(dec)?)),
            false => None,
        };
        let input = dec.read_u64()?;
        let bounds = Bounds::read(dec)?;
        let entities = u32_of(dec)?;
        let image_hash = dec.read_u64()?;
        let image = dec.read_bytes()?.to_vec();
        let statics = StaticCell::read(dec)?;
        let n = dec.read_count(usize::MAX)?;
        let nav = (0..n)
            .map(|_| {
                Ok(NavTile {
                    bytes: dec.read_bytes()?.to_vec(),
                })
            })
            .collect::<Result<Vec<_>, DecodeError>>()?;
        let n = dec.read_count(usize::MAX)?;
        let hlod = (0..n)
            .map(|_| Bounds::read(dec))
            .collect::<Result<Vec<_>, _>>()?;
        let n = dec.read_count(usize::MAX)?;
        let mut keys = Vec::with_capacity(n.min(1024));
        for _ in 0..n {
            let key = SceneKey(dec.read_u64()?);
            keys.push((key, EntityId::new(u32_of(dec)?, u32_of(dec)?)));
        }
        let end = dec.position();
        let hash = dec.read_u64()?;
        let mut h = Hasher::new(BAKE_VERSION);
        h.bytes(&bytes[start..end]);
        if h.finish() != hash {
            return Err(DecodeError::Malformed { offset: end });
        }
        Ok(LevelCell {
            cell,
            input,
            bounds,
            image: PageImage {
                bytes: image,
                entities,
                hash: image_hash,
            },
            statics,
            nav,
            hlod,
            keys,
            hash,
        })
    }
}

/// A baked scene.
#[derive(Debug, Clone, PartialEq)]
pub struct Level {
    /// The side of its cells, `None` for a world without cells: one cell
    /// holds everything.
    pub cell_size: Option<f32>,
    /// The hash of the layouts its page images are written in.
    pub layouts: u64,
    /// Its cells, by cell (the cell without position first).
    pub cells: Vec<LevelCell>,
    hash: u64,
}

impl Level {
    /// The level of `cells`, sorted by cell.
    pub(crate) fn new(cell_size: Option<f32>, layouts: u64, mut cells: Vec<LevelCell>) -> Level {
        cells.sort_by_key(|c| c.cell);
        let mut h = Hasher::new(BAKE_VERSION);
        h.word(u64::from(cell_size.map_or(0, f32::to_bits)));
        h.word(layouts);
        for c in &cells {
            h.word(c.hash);
        }
        Level {
            cell_size,
            layouts,
            cells,
            hash: h.finish(),
        }
    }

    /// The hash of its content: the same for the same scene, layouts and
    /// cell size on every platform.
    pub fn hash(&self) -> u64 {
        self.hash
    }

    /// The cell holding `key`'s entity and the entity's cell-local id.
    pub fn key(&self, key: SceneKey) -> Option<(usize, EntityId)> {
        self.cells.iter().enumerate().find_map(|(i, c)| {
            let at = c.keys.binary_search_by_key(&key, |&(k, _)| k).ok()?;
            Some((i, c.keys[at].1))
        })
    }

    /// The level as a level asset holds it.
    pub fn encode(&self) -> Vec<u8> {
        let mut enc = Encoder::new();
        enc.write_raw(&MAGIC);
        enc.write_u32(self.cell_size.map_or(0, f32::to_bits));
        enc.write_u64(self.layouts);
        enc.write_varint(self.cells.len() as u64);
        for c in &self.cells {
            c.write(&mut enc);
        }
        enc.into_bytes()
    }

    /// A level [`encode`](Level::encode) wrote.
    ///
    /// # Errors
    ///
    /// When the bytes are no level, or a cell's hash does not match it.
    pub fn decode(bytes: &[u8]) -> Result<Level, DecodeError> {
        let mut dec = Decoder::new(bytes);
        if *dec.read_array::<4>()? != MAGIC {
            return Err(DecodeError::Malformed { offset: 0 });
        }
        let bits = dec.read_u32()?;
        let cell_size = (bits != 0).then(|| f32::from_bits(bits));
        let layouts = dec.read_u64()?;
        let n = dec.read_count(usize::MAX)?;
        let cells = (0..n)
            .map(|_| LevelCell::read(&mut dec, bytes))
            .collect::<Result<Vec<_>, _>>()?;
        dec.finish()?;
        Ok(Level::new(cell_size, layouts, cells))
    }
}

/// Where a bake keeps the cells it baked, by the hash of what each is baked
/// from.
pub trait BakeCache {
    /// The cell baked from input `input`, as [`LevelCell::encode`] wrote it.
    fn get(&mut self, input: u64) -> Option<Vec<u8>>;
    /// Keeps `cell`, baked from input `input`.
    fn put(&mut self, input: u64, cell: Vec<u8>);
}

impl BakeCache for BTreeMap<u64, Vec<u8>> {
    fn get(&mut self, input: u64) -> Option<Vec<u8>> {
        BTreeMap::get(self, &input).cloned()
    }

    fn put(&mut self, input: u64, cell: Vec<u8>) {
        self.insert(input, cell);
    }
}

/// A cache keeping nothing: every cell bakes.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoCache;

impl BakeCache for NoCache {
    fn get(&mut self, _: u64) -> Option<Vec<u8>> {
        None
    }

    fn put(&mut self, _: u64, _: Vec<u8>) {}
}

/// A baked scene and how much of it the cache gave.
#[derive(Debug, Clone, PartialEq)]
pub struct Baked {
    pub level: Level,
    /// The cells baked.
    pub baked: u32,
    /// The cells the cache had.
    pub reused: u32,
}
