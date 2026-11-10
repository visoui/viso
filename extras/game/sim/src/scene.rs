//! `viso::game::scene`: scenes, the content of a level written as `.vs`
//! constants. A [`Scene`] lists what to spawn, in order: entities (each a
//! [`Bundle`], under an optional stable [`SceneKey`]), Kit prefabs at a
//! place, static boxes, static prefabs and static glTF models
//! (`static_model`), scatter (`scatter`: copies of a static prefab strewn
//! over an area, drawn only), terrain (`terrain`: a Kit terrain's smooth
//! surface as height tiles), the editor's sculpting of those terrains
//! (`sculpt`), generated trees and interiors (`tree`, `interior`, see
//! [`procgen`](crate::procgen)), tilemaps standing or lying (`tiles`,
//! `ground_tiles`, see [`tilemap`](crate::tilemap)), and other scenes it
//! includes.
//! Its builders are `@const`, so a constant scene is evaluated while
//! compiling where the game's natives are linked, and a scene naming one key
//! twice is an error there.
//!
//! A start spawns a scene with `cx.spawn_scene(SCENE)`: its entities as
//! entities, its static items into the static cells they stand in. An entity spawned
//! under a key carries it ([`Keyed`](crate::Keyed)), and a World Rebuild
//! finds it by it: the rebuilt world's entity of a key takes the place and
//! motion of the running world's.

use alloc::collections::BTreeSet;
use alloc::rc::Rc;
use alloc::vec::Vec;
use core::cell::{Ref, RefCell};
use core::ops::Deref;

use viso_behavior::Value;
use viso_behavior::native::{
    ModelRef, NativeError, NativeFunction, NativeLibrary, NativeObject, NativeType, NativeValue,
    Obj, SchemaTy,
};
use viso_math::Vec3;

use crate::kit::{Model, Prefab, Sculpt, Sprite, Terrain};
use crate::level::{ScatterItem, TileLayer};
use crate::world::{BodyKind, Bundle};

/// The stable key of a scene object: a 64-bit hash of its name, the same on
/// every platform and in every build.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SceneKey(pub u64);

impl SceneKey {
    /// The full path of its native value type.
    pub const PATH: &'static str = "viso::game::scene::SceneKey";

    /// The key named `name`. Never 0, which stands for no key.
    pub const fn new(name: &str) -> SceneKey {
        let bytes = name.as_bytes();
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        let mut i = 0;
        while i < bytes.len() {
            h ^= bytes[i] as u64;
            h = h.wrapping_mul(0x0100_0000_01b3);
            i += 1;
        }
        SceneKey(if h == 0 { 1 } else { h })
    }
}

impl NativeValue for SceneKey {
    const TY: SchemaTy = SchemaTy::Value(SceneKey::PATH);

    fn from_value(value: &Value) -> Option<SceneKey> {
        let Value::Int(bits) = *value else {
            return None;
        };
        Some(SceneKey(bits.cast_unsigned()))
    }

    fn into_value(self) -> Value {
        Value::Int(self.0.cast_signed())
    }
}

/// What a scene spawns, in order.
#[derive(Debug, Clone, PartialEq)]
pub enum SceneItem {
    /// An entity.
    Entity(Bundle),
    /// Static geometry: a block, a static Kit prefab or model. A spawn and
    /// a bake put it into the static cell it stands in, no entity.
    Static(Bundle),
    /// Copies of a model strewn over an area: a spawn and a bake put each
    /// into the static cell it stands in, drawn only.
    Scatter(Scatter),
    /// A terrain's smooth surface: a spawn and a bake put a tile of it into
    /// each static cell it covers.
    Terrain(Terrain),
    /// A stroke of the editor's brush over the scene's terrains: each
    /// terrain's surface under it, wherever in the scene the terrain is
    /// added, is raised or lowered by it.
    Sculpt(Sculpt),
    /// A tilemap's tiles: a spawn and a bake put each into the static cell
    /// it stands in, drawn only; its solid tiles are static items beside
    /// it ([`tilemap`](crate::tilemap)).
    Tiles(TileLayer),
}

impl SceneItem {
    /// What it spawns as an entity or a static box; scatter is neither.
    pub fn bundle(&self) -> Option<&Bundle> {
        match self {
            SceneItem::Entity(b) | SceneItem::Static(b) => Some(b),
            SceneItem::Scatter(_)
            | SceneItem::Terrain(_)
            | SceneItem::Sculpt(_)
            | SceneItem::Tiles(_) => None,
        }
    }
}

/// The most copies one scatter strews.
pub const MAX_SCATTER: u32 = 1 << 16;

/// Copies of a Kit model strewn over an area, by a seed: the same copies
/// on every platform. Each stands on the terrain of the cell it falls in,
/// or without one on the plane at `centre`'s height, at a
/// place within `area` (its width along `x` and depth along `z`) about
/// `centre`, turned about `y` and scaled between 0.8 and 1.2, all drawn from
/// the seed; and is drawn within `reach` metres of the camera, fading out
/// before it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Scatter {
    pub model: Model,
    /// The model's half extents at scale 1.
    pub half: [f32; 3],
    pub centre: [f32; 3],
    pub area: [f32; 2],
    pub count: u32,
    pub seed: u64,
    pub reach: f32,
}

impl Scatter {
    /// Its copies, in order.
    pub fn items(&self) -> impl Iterator<Item = ScatterItem> + '_ {
        (0..u64::from(self.count)).map(move |i| {
            let mut state = self.seed ^ i.wrapping_mul(0x9e37_79b9_7f4a_7c15);
            let mut unit = || {
                // splitmix64, its top 24 bits a fraction in [0, 1).
                state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
                let mut z = state;
                z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
                z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
                ((z ^ (z >> 31)) >> 40) as f32 / (1u32 << 24) as f32
            };
            let (u, v, turn, size) = (unit(), unit(), unit(), unit());
            let scale = 0.8 + 0.4 * size;
            ScatterItem {
                at: [
                    self.centre[0] + (u - 0.5) * self.area[0],
                    self.centre[1] + self.half[1] * scale,
                    self.centre[2] + (v - 0.5) * self.area[1],
                ],
                yaw: turn * core::f32::consts::TAU,
                scale,
            }
        })
    }

    /// The scatter of `prefab`, or why it does not strew.
    fn of(
        prefab: Prefab,
        centre: Vec3,
        area: Vec3,
        count: i64,
        seed: i64,
        reach: f32,
    ) -> Result<Scatter, NativeError> {
        let bundle = static_prefab("scatter", prefab, centre)?;
        let count = u32::try_from(count)
            .ok()
            .filter(|&n| n <= MAX_SCATTER)
            .ok_or_else(|| NativeError::new("`scatter` strews from 0 to 65536 copies"))?;
        if !(reach > 0.0 && reach.is_finite()) || !(area.x.is_finite() && area.z.is_finite()) {
            return Err(NativeError::new(
                "`scatter` takes a finite area and a reach of more than 0 m",
            ));
        }
        Ok(Scatter {
            model: bundle.drawn_as(),
            half: bundle.half_extents().unwrap_or([0.5; 3]),
            centre: centre.to_array(),
            area: [area.x.abs(), area.z.abs()],
            count,
            seed: seed.cast_unsigned(),
            reach,
        })
    }
}

/// A scene, behind a `viso::game::scene::Scene` handle: its items in order,
/// the scenes it includes flattened in.
///
/// A scene is a value: adding to one makes another. The scenes of one chain
/// of additions share one list, each the length of it it holds, so a scene
/// built one call at a time costs what its items do; adding to a scene that
/// something already added to copies what it holds first.
#[derive(Debug, Clone, Default)]
pub struct Scene {
    log: Rc<RefCell<Log>>,
    len: usize,
}

/// The items a chain of scenes holds, and the keys among them.
#[derive(Debug, Default)]
struct Log {
    items: Vec<SceneItem>,
    keys: BTreeSet<SceneKey>,
}

impl PartialEq for Scene {
    fn eq(&self, other: &Scene) -> bool {
        *self.items() == *other.items()
    }
}

impl NativeObject for Scene {
    const PATH: &'static str = "viso::game::scene::Scene";
}

impl FromIterator<SceneItem> for Scene {
    /// The scene of `items`, in order: what a tool generating a scene
    /// builds. Keys are not checked.
    fn from_iter<I: IntoIterator<Item = SceneItem>>(items: I) -> Scene {
        let items: Vec<SceneItem> = items.into_iter().collect();
        let keys = keys_of(&items).collect();
        let len = items.len();
        Scene {
            log: Rc::new(RefCell::new(Log { items, keys })),
            len,
        }
    }
}

impl Scene {
    /// Its items, in spawn order.
    pub fn items(&self) -> impl Deref<Target = [SceneItem]> + '_ {
        Ref::map(self.log.borrow(), |log| &log.items[..self.len])
    }

    /// The keys its items carry, each once.
    pub fn keys(&self) -> Vec<SceneKey> {
        let mut seen = BTreeSet::new();
        keys_of(&self.items()).filter(|&k| seen.insert(k)).collect()
    }

    /// `self` with `items` after its own. A key already held is an error.
    fn with(&self, items: impl IntoIterator<Item = SceneItem>) -> Result<Obj<Scene>, NativeError> {
        let items: Vec<SceneItem> = items.into_iter().collect();
        let held = |log: &Log| {
            let mut fresh = BTreeSet::new();
            keys_of(&items).all(|k| !log.keys.contains(&k) && fresh.insert(k))
        };
        let shared = self.log.borrow().items.len() == self.len;
        let log = if shared {
            // The last of its chain: the others hold less of the list.
            self.log.clone()
        } else {
            let own = self.log.borrow();
            let items = own.items[..self.len].to_vec();
            let keys = keys_of(&items).collect();
            Rc::new(RefCell::new(Log { items, keys }))
        };
        if !held(&log.borrow()) {
            return Err(NativeError::new(
                "the scene already holds an object of this key: each `SceneKey` names one",
            ));
        }
        let len = {
            let mut l = log.borrow_mut();
            l.keys.extend(keys_of(&items));
            l.items.extend(items);
            l.items.len()
        };
        Ok(Obj::new(Scene { log, len }))
    }
}

fn keys_of(items: &[SceneItem]) -> impl Iterator<Item = SceneKey> + '_ {
    items
        .iter()
        .filter_map(|i| i.bundle().and_then(Bundle::scene_key))
}

/// A static prefab's bundle, or why `prefab` is none for native `name`.
fn static_prefab(name: &str, prefab: Prefab, at: Vec3) -> Result<Bundle, NativeError> {
    let bundle = prefab.bundle();
    match bundle.kind() {
        Some(BodyKind::Block) => Ok(bundle.at(at)),
        _ => Err(NativeError::new(alloc::format!(
            "`{name}` places a static prefab: `wall`, `platform`, `tree`, `rock` or `barrel`"
        ))),
    }
}

static SCENE_KEY_METHODS: [NativeFunction; 1] = [
    viso_behavior::native!(fn "new" |_cx, name: alloc::string::String| -> SceneKey {
        Ok(SceneKey::new(&name))
    })
    .constant(),
];

// A scatter's native takes its place, area, count, seed and reach.
#[allow(clippy::too_many_arguments)]
static SCENE_METHODS: [NativeFunction; 17] = [
    viso_behavior::native!(fn "new" |_cx| -> Obj<Scene> { Ok(Obj::new(Scene::default())) })
        .constant(),
    viso_behavior::native!(fn "entity" |_cx, this: Obj<Scene>, bundle: Bundle, key: SceneKey| -> Obj<Scene> {
        this.with([SceneItem::Entity(bundle.key(key))])
    })
    .constant(),
    viso_behavior::native!(fn "prefab" |_cx, this: Obj<Scene>, prefab: Prefab, at: Vec3| -> Obj<Scene> {
        this.with([SceneItem::Entity(prefab.bundle().at(at))])
    })
    .constant(),
    viso_behavior::native!(fn "static_mesh" |_cx, this: Obj<Scene>, prefab: Prefab, at: Vec3| -> Obj<Scene> {
        this.with([SceneItem::Static(static_prefab("static_mesh", prefab, at)?)])
    })
    .constant(),
    viso_behavior::native!(fn "static_box" |_cx, this: Obj<Scene>, at: Vec3, size: Vec3| -> Obj<Scene> {
        this.with([SceneItem::Static(Bundle::new(BodyKind::Block, size).at(at))])
    })
    .constant(),
    viso_behavior::native!(fn "static_model" |_cx, this: Obj<Scene>, model: ModelRef, at: Vec3, size: Vec3| -> Obj<Scene> {
        this.with([SceneItem::Static(Bundle::new(BodyKind::Block, size).at(at).asset(model))])
    })
    .constant(),
    viso_behavior::native!(fn "scatter" |_cx, this: Obj<Scene>, prefab: Prefab, centre: Vec3, area: Vec3, count: i64, seed: i64, reach: f32| -> Obj<Scene> {
        this.with([SceneItem::Scatter(Scatter::of(prefab, centre, area, count, seed, reach)?)])
    })
    .constant(),
    viso_behavior::native!(fn "terrain" |_cx, this: Obj<Scene>, terrain: Terrain| -> Obj<Scene> {
        terrain.field()?;
        this.with([SceneItem::Terrain(terrain)])
    })
    .constant(),
    viso_behavior::native!(fn "sculpt" |_cx, this: Obj<Scene>, at: Vec3, radius: f32, height: f32| -> Obj<Scene> {
        this.with([SceneItem::Sculpt(Sculpt::new([at.x, at.z], radius, height)?)])
    })
    .constant(),
    viso_behavior::native!(fn "tree" |_cx, this: Obj<Scene>, at: Vec3, height: f32, seed: i64| -> Obj<Scene> {
        this.with(crate::procgen::tree(at, height, seed.cast_unsigned())?)
    })
    .constant(),
    viso_behavior::native!(fn "interior" |_cx, this: Obj<Scene>, at: Vec3, size: Vec3, rooms: i64, seed: i64| -> Obj<Scene> {
        this.with(crate::procgen::interior(at, size, rooms, seed.cast_unsigned())?.items)
    })
    .constant(),
    viso_behavior::native!(fn "building" |_cx, this: Obj<Scene>, at: Vec3, size: Vec3, storeys: i64, rooms: i64, seed: i64| -> Obj<Scene> {
        this.with(crate::procgen::building(at, size, storeys, rooms, seed.cast_unsigned())?.items)
    })
    .constant(),
    viso_behavior::native!(fn "roads" |_cx, this: Obj<Scene>, points: Vec<Vec3>, width: f32, seed: i64| -> Obj<Scene> {
        this.with(crate::procgen::roads(&points, width, seed.cast_unsigned())?.items)
    })
    .constant(),
    viso_behavior::native!(fn "river" |_cx, this: Obj<Scene>, terrain: Terrain, from: Vec3, to: Vec3, width: f32, depth: f32, seed: i64| -> Obj<Scene> {
        this.with(crate::procgen::river(&terrain, from, to, width, depth, seed.cast_unsigned())?.items)
    })
    .constant(),
    viso_behavior::native!(fn "tiles" |_cx, this: Obj<Scene>, sheet: Sprite, corner: Vec3, size: f32, rows: Vec<alloc::string::String>, solid: alloc::string::String, one_way: alloc::string::String| -> Obj<Scene> {
        this.with(crate::tilemap::tilemap(sheet, corner, size, &rows, &solid, &one_way, false)?)
    })
    .constant(),
    viso_behavior::native!(fn "ground_tiles" |_cx, this: Obj<Scene>, sheet: Sprite, corner: Vec3, size: f32, rows: Vec<alloc::string::String>, solid: alloc::string::String| -> Obj<Scene> {
        this.with(crate::tilemap::tilemap(sheet, corner, size, &rows, &solid, "", true)?)
    })
    .constant(),
    viso_behavior::native!(fn "include" |_cx, this: Obj<Scene>, other: Obj<Scene>| -> Obj<Scene> {
        let items = other.items().to_vec();
        this.with(items)
    })
    .constant(),
];

/// The scene types.
pub static SCENE: NativeLibrary = NativeLibrary {
    path: "viso::game::scene",
    version: 1,
    functions: &[],
    types: &[
        NativeType::new("Scene", &SCENE_METHODS),
        NativeType::value("SceneKey", &SCENE_KEY_METHODS),
    ],
    traits: &[],
    derives: &[],
    widgets: &[],
    session: None,
};

#[cfg(test)]
mod tests {
    use super::*;

    fn boxes(scene: &Scene) -> Vec<f32> {
        let items = scene.items();
        items
            .iter()
            .map(|i| i.bundle().unwrap().placed().unwrap()[0])
            .collect()
    }

    fn at(x: f32) -> SceneItem {
        SceneItem::Static(Bundle::new(BodyKind::Block, Vec3::ONE).at(Vec3::new(x, 0.0, 0.0)))
    }

    fn keyed(name: &str) -> SceneItem {
        SceneItem::Entity(Bundle::player().key(SceneKey::new(name)))
    }

    /// A scene is a value: what is added to one is not in the others of
    /// its chain, nor in another added to it before.
    #[test]
    fn adding_to_a_scene_leaves_the_others_as_they_were() {
        let empty = Scene::default();
        let one = empty.with([at(1.0)]).unwrap();
        let two = one.with([at(2.0)]).unwrap();
        // `one` was added to already: this copies it.
        let other = one.with([at(3.0)]).unwrap();
        let three = two.with([at(4.0)]).unwrap();
        assert_eq!(boxes(&empty), [] as [f32; 0]);
        assert_eq!(boxes(&one), [1.0]);
        assert_eq!(boxes(&two), [1.0, 2.0]);
        assert_eq!(boxes(&other), [1.0, 3.0]);
        assert_eq!(boxes(&three), [1.0, 2.0, 4.0]);
        assert!(Rc::ptr_eq(&one.log, &three.log), "one list down the chain");
        assert!(!Rc::ptr_eq(&one.log, &other.log));
        // Including itself.
        let twice = two.with(two.items().to_vec()).unwrap();
        assert_eq!(boxes(&twice), [1.0, 2.0, 1.0, 2.0]);
        assert_eq!(boxes(&three), [1.0, 2.0, 4.0]);
    }

    /// A key is held once; a failed addition adds nothing, and a key added
    /// in another branch is not held.
    #[test]
    fn a_key_is_held_once_down_a_chain() {
        let a = Scene::default().with([keyed("a")]).unwrap();
        assert!(a.with([keyed("a")]).is_err());
        assert!(a.with([keyed("b"), keyed("b")]).is_err());
        let b = a.with([keyed("b")]).unwrap();
        assert_eq!(b.keys(), [SceneKey::new("a"), SceneKey::new("b")]);
        let c = a.with([keyed("c")]).unwrap();
        assert_eq!(c.keys(), [SceneKey::new("a"), SceneKey::new("c")]);
        assert!(c.with([keyed("b")]).is_ok(), "`b` is another branch's");
        assert!(b.with([keyed("c")]).is_ok());
        assert_eq!(a.items().len(), 1);
    }
}
