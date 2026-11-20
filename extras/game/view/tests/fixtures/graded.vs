import viso::game::{Startup, GameStart, Bundle}
import viso::math::Vec3F32

system Stand implements Startup {
    action startup(cx: GameStart) {
        cx.spawn(Bundle::block(Vec3F32::new(40.0f32, 1.0f32, 40.0f32)).at(Vec3F32::new(0.0f32, -0.5f32, 0.0f32)))
    }
}

// The light tinted by an image of the game's own, `amount` of it.
shader Tint {
    instance amount: F32
    texture picture: Texture2D<Vec4F32>
    texture tint: Texture2D<Vec4F32>
    sampler linear: Sampler

    fragment () -> Vec4F32 {
        let light = sample(picture, linear, uv)
        return light * (1.0 - amount) + light * sample(tint, linear, uv) * amount
    }
}

export component Arena {
    view {
        Column {
            width: 200dp
            height: 100dp
            GameViewport {
                light_pass: Tint { amount: 0.5, tint: asset("sprites/quads.png") }
            }
        }
    }
}
