import viso::game::{Startup, GameStart, Bundle, GameTag}
import viso::game::kit::{CameraRig, Terrain, Prefab}
import viso::game::scene::Scene
import viso::math::Vec3F32

const LAND: Scene = Scene::new()
    .terrain(Terrain::hills(96.0, 14.0).seed(11))
    .scatter(Prefab::rock, Vec3F32::new(0.0f32, 0.0f32, 0.0f32), Vec3F32::new(80.0f32, 0.0f32, 80.0f32), 80, 4, 60.0f32)
    .scatter(Prefab::tree, Vec3F32::new(0.0f32, 0.0f32, 0.0f32), Vec3F32::new(80.0f32, 0.0f32, 80.0f32), 60, 12, 80.0f32)

export system Land implements Startup {
    state spawned = 0
    action startup(cx: GameStart) {
        spawned = cx.spawn_scene(LAND)
        let h = cx.spawn(Bundle::prefab(Prefab::hero).at(Vec3F32::new(0.0f32, 3.0f32, 0.0f32)).tag(GameTag::player))
        cx.kit.camera(CameraRig::third_person(h).distance(24.0))
    }
}
