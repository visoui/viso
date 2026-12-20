import viso::game::{Startup, GameStart, Bundle}
import viso::game::scene::Scene
import viso::math::Vec3F32

const YARD: Scene = Scene::new()
    .static_model(asset("models/crate.glb"), Vec3F32::new(3.0f32, 0.5f32, 0.0f32), Vec3F32::new(1.0f32, 1.0f32, 1.0f32))
    .static_model(asset("models/crate.glb"), Vec3F32::new(-3.0f32, 0.5f32, 0.0f32), Vec3F32::new(1.0f32, 1.0f32, 1.0f32))

system Stand implements Startup {
    action startup(cx: GameStart) {
        cx.spawn(Bundle::block(Vec3F32::new(40.0f32, 1.0f32, 40.0f32)).at(Vec3F32::new(0.0f32, -0.5f32, 0.0f32)))
        cx.spawn(Bundle::block(Vec3F32::new(1.0f32, 1.0f32, 1.0f32)).asset(asset("models/crate.glb")))
        cx.spawn_scene(YARD)
    }
}

export component Yard {
    view {
        Column {
            width: 200dp
            height: 100dp
            GameViewport {}
        }
    }
}
