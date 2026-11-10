//! Baking: a scene's items split by cell, each cell's entities spawned into
//! a world of their own (so their ids are local to it) and its rows
//! encoded, its static items boxed and batched by mesh.

use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use viso_behavior::native::{NativeValue, Obj};
use viso_behavior::{ChunkKind, Instance, Module, Vm};
use viso_ende::Encoder;

use super::{
    BAKE_VERSION, BakeCache, Baked, Bounds, HeightTile, Level, LevelCell, PageImage, ScatterItem,
    StaticCell, TileLayer,
};
use crate::Keyed;
use crate::kit::Sculpt;
use crate::scene::{Scatter, Scene, SceneItem, SceneKey};
use crate::storage::Hasher;
use crate::world::{Bundle, GameWorld, static_key};

/// Why a scene did not bake.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BakeError {
    pub message: String,
}

impl core::fmt::Display for BakeError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(&self.message)
    }
}

impl core::error::Error for BakeError {}

fn failed(message: impl ToString) -> BakeError {
    BakeError {
        message: message.to_string(),
    }
}

/// The scenes of `vm`'s module: each `const` whose value is a [`Scene`], by
/// name, in declaration order.
pub fn scenes(vm: &mut Vm) -> Vec<(String, Scene)> {
    let module = vm.module().clone();
    let mut out = Vec::new();
    for (index, chunk) in module.chunks().iter().enumerate() {
        // Constants the compiler makes (vtables) name no scene.
        if chunk.kind != ChunkKind::Const || chunk.params != 0 || chunk.name.contains('#') {
            continue;
        }
        let Ok(outcome) = vm.call(&mut Instance::detached(), index as u32, &[]) else {
            continue;
        };
        if let Some(scene) = Obj::<Scene>::from_value(&outcome.value) {
            out.push((chunk.name.to_string(), (*scene).clone()));
        }
    }
    out
}

/// Bakes every scene of `module` ([`scenes`]), its natives linked with the
/// capabilities `grant`: each scene's name and level, in declaration order.
///
/// # Errors
///
/// When the natives do not link, or a scene does not bake.
#[cfg(feature = "std")]
pub fn bake_module(
    module: alloc::rc::Rc<Module>,
    grant: &[&str],
    cache: &mut dyn BakeCache,
) -> Result<Vec<(String, Baked)>, BakeError> {
    let mut vm = Vm::new(module.clone(), viso_behavior::Budget::default());
    vm.link(&crate::natives(), grant)
        .map_err(|e| failed(alloc::format!("the package's natives do not link: {e}")))?;
    scenes(&mut vm)
        .into_iter()
        .map(|(name, scene)| {
            let baked = bake(&module, &scene, cache)
                .map_err(|e| failed(alloc::format!("the scene `{name}` did not bake: {e}")))?;
            Ok((name, baked))
        })
        .collect()
}

/// The items of one cell, and the copies scattered over it.
#[derive(Default)]
struct CellItems<'s> {
    entities: Vec<&'s Bundle>,
    statics: Vec<&'s Bundle>,
    scatter: Vec<(&'s Scatter, ScatterItem)>,
    terrain: Vec<HeightTile>,
    tiles: Vec<TileLayer>,
}

/// Bakes `scene` for `module`: each cell from `cache` when it holds the
/// cell baked from the same items, else baked and kept there.
///
/// # Errors
///
/// When a component of the scene does not fit the module, or the module's
/// records do not bind.
pub fn bake(module: &Module, scene: &Scene, cache: &mut dyn BakeCache) -> Result<Baked, BakeError> {
    let cell_size = module.cell_size().map(viso_behavior::CellSize::get);
    let world = GameWorld::new(0);
    world.bind_records(module).map_err(failed)?;
    let layouts = world.layouts_hash();

    let all = scene.items();
    let sculpts: Vec<Sculpt> = all
        .iter()
        .filter_map(|item| match item {
            SceneItem::Sculpt(s) => Some(*s),
            _ => None,
        })
        .collect();
    let mut cells: BTreeMap<Option<(i32, i32)>, CellItems<'_>> = BTreeMap::new();
    for item in all.iter() {
        let (b, entity) = match item {
            SceneItem::Entity(b) => (b, true),
            SceneItem::Static(b) => (b, false),
            SceneItem::Scatter(s) => {
                for strewn in s.items() {
                    let cell = Some(static_key(cell_size, strewn.at));
                    cells.entry(cell).or_default().scatter.push((s, strewn));
                }
                continue;
            }
            SceneItem::Terrain(t) => {
                for (cell, tile) in t.tiles_with(cell_size, &sculpts).map_err(failed)? {
                    cells.entry(Some(cell)).or_default().terrain.push(tile);
                }
                continue;
            }
            SceneItem::Tiles(layer) => {
                for (cell, part) in layer.split(cell_size) {
                    cells.entry(Some(cell)).or_default().tiles.push(part);
                }
                continue;
            }
            SceneItem::Sculpt(_) => continue,
        };
        let cell = match b.placed() {
            None if entity => None,
            at => Some(static_key(cell_size, at.unwrap_or_default())),
        };
        let items = cells.entry(cell).or_default();
        if entity {
            items.entities.push(b);
        } else {
            items.statics.push(b);
        }
    }

    let (mut baked, mut reused) = (0, 0);
    let mut out = Vec::with_capacity(cells.len());
    for (cell, items) in &cells {
        let input = input_hash(layouts, cell_size, *cell, items);
        let cached = cache
            .get(input)
            .and_then(|bytes| LevelCell::decode(&bytes).ok())
            .filter(|c| c.input == input && c.cell == *cell);
        if let Some(c) = cached {
            reused += 1;
            out.push(c);
            continue;
        }
        let mut c = bake_cell(&world, module, *cell, input, items)?;
        cache.put(input, c.seal());
        baked += 1;
        out.push(c);
    }
    Ok(Baked {
        level: Level::new(cell_size, layouts, out),
        baked,
        reused,
    })
}

/// The hash of what a cell is baked from.
fn input_hash(
    layouts: u64,
    cell_size: Option<f32>,
    cell: Option<(i32, i32)>,
    items: &CellItems<'_>,
) -> u64 {
    let mut enc = Encoder::new();
    enc.write_u64(layouts);
    enc.write_u32(cell_size.map_or(0, f32::to_bits));
    match cell {
        Some((x, z)) => {
            enc.write_bool(true);
            enc.write_varint_signed(i64::from(x));
            enc.write_varint_signed(i64::from(z));
        }
        None => enc.write_bool(false),
    }
    for list in [&items.entities, &items.statics] {
        enc.write_varint(list.len() as u64);
        for b in list {
            b.write_canonical(&mut enc);
        }
    }
    enc.write_varint(items.scatter.len() as u64);
    for (s, i) in &items.scatter {
        enc.write_varint(s.model as u64);
        s.half
            .iter()
            .chain([&s.reach])
            .chain(&i.at)
            .chain([&i.yaw, &i.scale])
            .for_each(|&v| enc.write_f32(v));
    }
    enc.write_varint(items.terrain.len() as u64);
    for t in &items.terrain {
        t.write(&mut enc);
    }
    enc.write_varint(items.tiles.len() as u64);
    for t in &items.tiles {
        t.write(&mut enc);
    }
    let mut h = Hasher::new(BAKE_VERSION);
    // The engine's release: a cell baked by another bakes again.
    h.bytes(env!("CARGO_PKG_VERSION").as_bytes());
    h.bytes(enc.as_bytes());
    h.finish()
}

fn bake_cell(
    world: &GameWorld,
    module: &Module,
    cell: Option<(i32, i32)>,
    input: u64,
    items: &CellItems<'_>,
) -> Result<LevelCell, BakeError> {
    // A world of the cell's entities alone: ids from 0.
    world.reset(0);
    world.bind_records(module).map_err(failed)?;
    world.begin_start(0);
    let mark = world.open(0, 0);
    let mut bounds = Bounds::EMPTY;
    for &bundle in &items.entities {
        if let Err(e) = world.spawn(bundle.clone()) {
            world.close(mark, false);
            return Err(failed(e.message));
        }
        if let Some(at) = bundle.placed() {
            bounds = bounds.union(Bounds::around(
                at,
                bundle.half_extents().unwrap_or_default(),
            ));
        }
    }
    world.close(mark, true);
    world.commit();
    world.propagate();
    world.group(module.cell_size());
    // Taken out as a splice would take it again: ids in table and row
    // order, so an image unloaded unchanged is the image baked.
    let rows = world.store_mut().take_rows(None);
    let mut keys = Vec::new();
    rows.each::<Keyed>(|id, k| keys.push((SceneKey(k.key), id)));
    keys.sort_unstable_by_key(|&(k, _)| k);
    let image = PageImage {
        bytes: rows.encode_rows(),
        entities: rows.len() as u32,
        hash: rows.hash(),
    };

    let statics = StaticCell::of(items.statics.iter().copied())
        .with_terrain(items.terrain.iter().cloned())
        .with_tiles(items.tiles.iter().cloned())
        .with_scatter(
            items
                .scatter
                .iter()
                .map(|&(s, i)| (s.model, s.half, s.reach, i)),
        );
    bounds = bounds.union(statics.bounds());
    let hlod = statics
        .batches
        .iter()
        .map(|batch| {
            batch.boxes.iter().fold(Bounds::EMPTY, |acc, &b| {
                acc.union(statics.boxes[b as usize].bounds())
            })
        })
        .collect();
    Ok(LevelCell {
        cell,
        input,
        bounds,
        image,
        nav: statics.bake_nav(),
        statics,
        hlod,
        keys,
        hash: 0,
    })
}
