//! `viso::game::scene`: scenes, the content of a level written as `.vs`
//! constants. A [`Scene`] lists what to spawn, in order: entities (each a
//! [`Bundle`], under an optional stable [`SceneKey`]), Kit prefabs at a
//! place, static boxes, static prefabs and static glTF models
//! (`static_model`), and other scenes it includes.
//! Its builders are `@const`, so a constant scene is evaluated while
//! compiling where the game's natives are linked, and a scene naming one key
//! twice is an error there.
//!
//! A start spawns a scene with `cx.spawn_scene(SCENE)`: its entities as
//! entities, its static items into the static cells they stand in. An entity spawned
//! under a key carries it ([`Keyed`](crate::Keyed)), and a World Rebuild
//! finds it by it: the rebuilt world's entity of a key takes the place and
//! motion of the running world's.

use alloc::rc::Rc;
use alloc::vec::Vec;

use viso_behavior::Value;
use viso_behavior::native::{
    ModelRef, NativeError, NativeFunction, NativeLibrary, NativeObject, NativeType, NativeValue,
    Obj, SchemaTy,
};
use viso_math::Vec3;

use crate::kit::Prefab;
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
}

impl SceneItem {
    /// What it spawns.
    pub fn bundle(&self) -> &Bundle {
        match self {
            SceneItem::Entity(b) | SceneItem::Static(b) => b,
        }
    }
}

/// A scene, behind a `viso::game::scene::Scene` handle: its items in order,
/// the scenes it includes flattened in.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Scene {
    items: Rc<Vec<SceneItem>>,
}

impl NativeObject for Scene {
    const PATH: &'static str = "viso::game::scene::Scene";
}

impl FromIterator<SceneItem> for Scene {
    /// The scene of `items`, in order: what a tool generating a scene
    /// builds. Keys are not checked.
    fn from_iter<I: IntoIterator<Item = SceneItem>>(items: I) -> Scene {
        Scene {
            items: Rc::new(items.into_iter().collect()),
        }
    }
}

impl Scene {
    /// Its items, in spawn order.
    pub fn items(&self) -> &[SceneItem] {
        &self.items
    }

    /// The keys its items carry, each once.
    pub fn keys(&self) -> impl Iterator<Item = SceneKey> + '_ {
        keys_of(&self.items)
    }

    /// `self` with `items` after its own. A key already held is an error.
    fn with(&self, items: impl IntoIterator<Item = SceneItem>) -> Result<Obj<Scene>, NativeError> {
        let mut all: Vec<SceneItem> = (*self.items).clone();
        for item in items {
            if let Some(key) = item.bundle().scene_key()
                && keys_of(&all).any(|k| k == key)
            {
                return Err(NativeError::new(
                    "the scene already holds an object of this key: each `SceneKey` names one",
                ));
            }
            all.push(item);
        }
        Ok(Obj::new(Scene {
            items: Rc::new(all),
        }))
    }
}

fn keys_of(items: &[SceneItem]) -> impl Iterator<Item = SceneKey> + '_ {
    items.iter().filter_map(|i| i.bundle().scene_key())
}

/// A static prefab's bundle, or why `prefab` is none.
fn static_prefab(prefab: Prefab, at: Vec3) -> Result<Bundle, NativeError> {
    let bundle = prefab.bundle();
    match bundle.kind() {
        Some(BodyKind::Block) => Ok(bundle.at(at)),
        _ => Err(NativeError::new(
            "`static_mesh` places a static prefab: `wall`, `platform`, `tree`, `rock` or `barrel`",
        )),
    }
}

static SCENE_KEY_METHODS: [NativeFunction; 1] = [
    viso_behavior::native!(fn "new" |_cx, name: alloc::string::String| -> SceneKey {
        Ok(SceneKey::new(&name))
    })
    .constant(),
];

static SCENE_METHODS: [NativeFunction; 7] = [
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
        this.with([SceneItem::Static(static_prefab(prefab, at)?)])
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
    viso_behavior::native!(fn "include" |_cx, this: Obj<Scene>, other: Obj<Scene>| -> Obj<Scene> {
        this.with(other.items.iter().cloned())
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
