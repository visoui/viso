import viso::game::{Startup, GameStart, FixedUpdate, FixedFrame, Bundle}
import viso::game::kit::{CameraRig, Sprite}
import viso::game::scene::Scene
import viso::math::{Vec3F32, Vec4F32}

const SHEET: Sprite = Sprite::sheet(asset("sprites/quads.png"), 2, 2)

// A floor of solid tiles and a sprite-drawn character standing on it.
const ROOM: Scene = Scene::new()
    .tiles(SHEET.layer(-1), Vec3F32::new(-4.0f32, 0.0f32, 0.0f32), 1.0f32, [
        "........",
        "3......3",
        "00000000",
    ], "0", "")

system Stand implements Startup + FixedUpdate {
    action startup(cx: GameStart) {
        cx.spawn_scene(ROOM)
        cx.spawn(Bundle::character(Vec3F32::new(0.8f32, 0.8f32, 0.8f32))
            .at(Vec3F32::new(0.0f32, 2.0f32, 0.0f32))
            .sprite(SHEET.animate(1, 2, 4.0).size(1.0, 1.0).tint(Vec4F32::new(1.0f32, 1.0f32, 1.0f32, 0.5f32))))
        // Two pictures alike but for their cells, behind everything.
        cx.spawn(Bundle::empty().at(Vec3F32::new(-2.0f32, 2.0f32, 0.0f32)).sprite(SHEET.frame(2).layer(-5)))
        cx.spawn(Bundle::empty().at(Vec3F32::new(2.0f32, 2.0f32, 0.0f32)).sprite(SHEET.frame(3).layer(-5)))
        cx.kit.camera(CameraRig::fixed(Vec3F32::new(0.0f32, 0.0f32, 20.0f32), Vec3F32::new(0.0f32, 0.0f32, 0.0f32)).ortho(8.0).flat())
        cx.kit.ambient(Vec3F32::new(0.2f32, 0.2f32, 0.3f32))
        cx.kit.light_at(Vec3F32::new(2.0f32, 1.0f32, 0.0f32), Vec3F32::new(1.0f32, 0.8f32, 0.5f32), 1.0, 3.0)
    }

    action fixed_update(frame: FixedFrame) {
        if frame.tick() == 30 {
            for id in frame.world.entities() {
                frame.kit.sprite_frame(id, 3, true)
            }
        }
    }
}

export component Room {
    view {
        Column {
            width: 160dp
            height: 160dp
            GameViewport {}
        }
    }
}
