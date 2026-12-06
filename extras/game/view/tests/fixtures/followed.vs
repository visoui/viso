import viso::game::{Startup, GameStart, FixedUpdate, FixedFrame, Bundle, EntityId}
import viso::game::kit::CameraRig
import viso::math::Vec3F32

system Hero implements Startup + FixedUpdate {
    state hero: Option<EntityId> = None
    @query fn hero_id() -> Option<EntityId> { hero }

    action startup(cx: GameStart) {
        cx.spawn(Bundle::block(Vec3F32::new(40.0f32, 1.0f32, 40.0f32)).at(Vec3F32::new(0.0f32, -0.5f32, 0.0f32)))
        hero = Some(cx.spawn(Bundle::player().at(Vec3F32::new(10.0f32, 0.9f32, 0.0f32))))
    }

    action fixed_update(frame: FixedFrame) {}
}

export component Followed {
    view {
        Column {
            width: 200dp
            height: 100dp
            GameViewport {
                camera: match game.hero_id() {
                    Some(id) => CameraRig::follow(id).distance(8.0)
                    None => CameraRig::fixed(Vec3F32::new(0.0f32, 5.0f32, 5.0f32), Vec3F32::new(0.0f32, 0.0f32, 0.0f32))
                }
            }
        }
    }
}
