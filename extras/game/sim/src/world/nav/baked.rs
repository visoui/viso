//! Nav tiles baked with a level: each cell's tiles built from its own
//! solids and terrain, under the key of what they were built from. A tile
//! the server needs and has not built is taken from the tiles the resident
//! cells offer when its key is theirs, so it is the tile the server would
//! build: where another cell's solids, a block body or a removed box reach
//! it, the key differs and the server builds it.

use alloc::collections::BTreeMap;
use alloc::sync::Arc;
use alloc::vec::Vec;

use viso_ende::{Decoder, Encoder};

use super::grid::{LAYERS, NavAgentShape, SIDE, Solid, Tile};
use super::{Terrain, hash_tile_ground, tiles_of};
use crate::level::{HeightTile, NavTile, StaticCell};
use crate::world::StaticCellKey;

/// The key of the tile at `t` built for `shape` from `solids` over the
/// ground of the height tiles whose hashes are `grounds`, sorted.
pub(super) fn tile_key<'a>(
    t: (i32, i32),
    shape: NavAgentShape,
    solids: impl Iterator<Item = &'a Solid>,
    grounds: &[u64],
) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    let mut mix = |v: u64| h = (h ^ v).wrapping_mul(0x0100_0000_01b3);
    mix(u64::from(t.0.cast_unsigned()) | u64::from(t.1.cast_unsigned()) << 32);
    for v in [shape.radius, shape.height, shape.climb] {
        mix(u64::from(v.to_bits()));
    }
    for s in solids {
        for v in s.min.iter().chain(&s.max) {
            mix(u64::from(v.to_bits()));
        }
    }
    mix(grounds.len() as u64);
    for &g in grounds {
        mix(g);
    }
    h
}

/// The solids of `cell` as the server reads them, in its order: the boxes,
/// then the scattered copies.
pub(super) fn solids_of(cell: &StaticCell, removed: impl Fn(usize) -> bool) -> Vec<Solid> {
    let mut out = Vec::new();
    for (i, b) in cell.boxes.iter().enumerate() {
        if !removed(i) && !b.decor {
            let bounds = b.bounds();
            out.push(Solid {
                min: bounds.min,
                max: bounds.max,
            });
        }
    }
    for batch in &cell.scatter {
        for item in &batch.items {
            let bounds = batch.item_bounds(item);
            out.push(Solid {
                min: bounds.min,
                max: bounds.max,
            });
        }
    }
    out
}

/// The tiles of `cell` alone, for `shape`: each tile its solids or terrain
/// reach, by tile, with its key.
pub(crate) fn bake(cell: &StaticCell, shape: NavAgentShape) -> Vec<NavTile> {
    let solids = solids_of(cell, |_| false);
    let mut by_tile: BTreeMap<(i32, i32), Vec<u32>> = BTreeMap::new();
    for (i, s) in solids.iter().enumerate() {
        for t in tiles_of(s.min, s.max, shape.radius) {
            by_tile.entry(t).or_default().push(i as u32);
        }
    }
    let grounds: Vec<(&HeightTile, u64)> = cell
        .terrain
        .iter()
        .map(|t| (t, super::hash_height_tile(t)))
        .collect();
    for (t, _) in &grounds {
        let b = t.bounds();
        for tile in tiles_of(b.min, b.max, 0.0) {
            by_tile.entry(tile).or_default();
        }
    }
    let heights: Vec<&HeightTile> = grounds.iter().map(|g| g.0).collect();
    let mut out = Vec::with_capacity(by_tile.len());
    for (t, ids) in by_tile {
        let near: Vec<Solid> = ids.iter().map(|&i| solids[i as usize]).collect();
        let ground = hash_tile_ground(t, grounds.iter().map(|&(h, g)| (h.bounds(), g)));
        let key = tile_key(t, shape, near.iter(), &ground);
        let tile = Tile::build(t, &near, &Terrain(&heights), shape);
        out.push(encode(t, key, &tile));
    }
    out
}

/// Tile `t` of key `key`: its place and key, then its samples as runs of
/// equal ones, each a count and its surfaces.
fn encode(t: (i32, i32), key: u64, tile: &Tile) -> NavTile {
    let mut enc = Encoder::new();
    enc.write_varint_signed(i64::from(t.0));
    enc.write_varint_signed(i64::from(t.1));
    enc.write_u64(key);
    let n = SIDE * SIDE;
    let mut k = 0;
    while k < n {
        let same =
            |j: usize| tile.count[j] == tile.count[k] && tile.at_index(j) == tile.at_index(k);
        let mut run = 1;
        while k + run < n && same(k + run) {
            run += 1;
        }
        enc.write_varint(run as u64);
        enc.write_u8(tile.count[k]);
        for &h in tile.at_index(k) {
            enc.write_f32(h);
        }
        k += run;
    }
    NavTile {
        bytes: enc.into_bytes(),
    }
}

/// The place and key of a baked tile.
fn header(bytes: &[u8]) -> Option<((i32, i32), u64)> {
    let mut dec = Decoder::new(bytes);
    let x = i32::try_from(dec.read_varint_signed().ok()?).ok()?;
    let z = i32::try_from(dec.read_varint_signed().ok()?).ok()?;
    Some(((x, z), dec.read_u64().ok()?))
}

/// The tile a baked one holds; `None` when its bytes are no tile.
fn decode(bytes: &[u8]) -> Option<Tile> {
    let mut dec = Decoder::new(bytes);
    dec.read_varint_signed().ok()?;
    dec.read_varint_signed().ok()?;
    dec.read_u64().ok()?;
    let n = SIDE * SIDE;
    let mut tile = Tile {
        heights: alloc::vec![[0.0; LAYERS]; n],
        count: alloc::vec![0; n],
    };
    let mut k = 0;
    while k < n {
        let run = usize::try_from(dec.read_varint().ok()?).ok()?;
        let count = dec.read_u8().ok()?;
        if run == 0 || k + run > n || usize::from(count) > LAYERS {
            return None;
        }
        let mut heights = [0.0; LAYERS];
        for h in &mut heights[..usize::from(count)] {
            *h = dec.read_f32().ok()?;
        }
        for j in k..k + run {
            tile.heights[j] = heights;
            tile.count[j] = count;
        }
        k += run;
    }
    dec.finish().ok()?;
    Some(tile)
}

/// A baked tile offered: its place, its bytes and how many cells offer
/// it.
type Offered = ((i32, i32), Arc<[u8]>, u32);

/// The baked tiles the resident cells offer, by key, each with how many
/// cells offer it; and the keys each cell offered.
#[derive(Debug, Default)]
pub(crate) struct Pool {
    tiles: BTreeMap<u64, Offered>,
    offered: BTreeMap<StaticCellKey, Vec<u64>>,
}

impl Pool {
    /// `cell` offers `tiles`, in place of what it offered before.
    pub(crate) fn offer(&mut self, cell: StaticCellKey, tiles: &[NavTile]) {
        self.withdraw(cell);
        let mut keys = Vec::with_capacity(tiles.len());
        for tile in tiles {
            let Some((t, key)) = header(&tile.bytes) else {
                continue;
            };
            self.tiles
                .entry(key)
                .or_insert_with(|| (t, tile.bytes.as_slice().into(), 0))
                .2 += 1;
            keys.push(key);
        }
        if !keys.is_empty() {
            self.offered.insert(cell, keys);
        }
    }

    /// `cell` offers nothing any more.
    pub(crate) fn withdraw(&mut self, cell: StaticCellKey) {
        for key in self.offered.remove(&cell).unwrap_or_default() {
            if let Some(entry) = self.tiles.get_mut(&key) {
                entry.2 -= 1;
                if entry.2 == 0 {
                    self.tiles.remove(&key);
                }
            }
        }
    }

    /// The tile at `t` of key `key`, when a cell offers it.
    pub(super) fn take(&self, t: (i32, i32), key: u64) -> Option<Tile> {
        let (at, bytes, _) = self.tiles.get(&key)?;
        (*at == t).then(|| decode(bytes)).flatten()
    }

    /// How many baked tiles are offered.
    pub(crate) fn len(&self) -> usize {
        self.tiles.len()
    }
}
