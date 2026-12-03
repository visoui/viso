// Ember Isle, step 1: an island of hills, trees and a pond, under a low
// evening sun.

import viso::game::{Startup, GameStart}
import viso::game::scene::Scene
import viso::game::kit::{CameraRig, Terrain, Prefab, Atmosphere}
import viso::math::Vec3F32

// The island: 120 m across, hills up to 12 m, lit by a low sun in the west.
const LAND: Terrain = Terrain::hills(120.0, 12.0)
    .seed(7)
    .feature(34.0)
    .sun(Vec3F32::new(-0.6f32, 0.35f32, 0.7f32))
// The sea's level.
const SEA: F64 = 0.2

fn at(x: F64, y: F64, z: F64) -> Vec3F32 {
    Vec3F32::new(x as F32, y as F32, z as F32)
}

// The height of the hills at `(x, z)`.
fn ground(x: F64, z: F64) -> F64 {
    LAND.smooth_at(x, z) as F64
}

// Where Pip starts: on the hill south of the pond.
fn home() -> Vec3F32 {
    at(-8.0, ground(-8.0, 22.0) + 1.5, 22.0)
}

export system Isle implements Startup {
    action startup(cx: GameStart) {
        let kit = cx.kit
        // The land, two big trees by the pond, and a scatter of trees and
        // rocks over the hills.
        cx.spawn_scene(
            Scene::new()
                .terrain(LAND)
                .tree(at(8.0, ground(8.0, -6.0), -6.0), 9.0f32, 3)
                .tree(at(-14.0, ground(-14.0, 10.0), 10.0), 11.0f32, 8)
                .scatter(Prefab::tree, at(0.0, 0.0, 0.0), at(100.0, 0.0, 100.0), 60, 12, 140.0f32)
                .scatter(Prefab::rock, at(0.0, 0.0, 0.0), at(100.0, 0.0, 100.0), 40, 4, 120.0f32)
        )
        // The sea fills every hollow below its level: the pond, and the
        // ocean around the island.
        kit.water(SEA, 0.3)
        // The sky lit by the same sun, and a light haze that thickens with
        // distance and thins with height.
        kit.sky(at(-0.6, 0.35, 0.7), 0.0)
        let haze = Atmosphere::new(at(0.78, 0.74, 0.72), 0.002f32, 40.0f32, at(0.62, 0.7, 0.86))
        kit.atmosphere(haze.thinning(20.0f32, 0.05f32))
        // A camera on a hill to the south, looking down at the pond.
        kit.camera(CameraRig::fixed(at(0.0, 36.0, 72.0), at(0.0, 2.0, 0.0)).fov(50.0))
    }
}

export component App {
    view {
        GameViewport { width: fill; height: fill; semantics.label: "Ember Isle" }
    }
}
