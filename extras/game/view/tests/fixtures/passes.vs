import viso::game::{Startup, GameStart, FixedUpdate, FixedFrame, Bundle}
import viso::math::Vec3F32

system Stand implements Startup {
    action startup(cx: GameStart) {
        cx.spawn(Bundle::block(Vec3F32::new(40.0f32, 1.0f32, 40.0f32)).at(Vec3F32::new(0.0f32, -0.5f32, 0.0f32)))
    }
}

// The picture as shown, `amount` of it.
shader Dim {
    instance amount: F32
    texture picture: Texture2D<Vec4F32>
    sampler linear: Sampler

    fragment () -> Vec4F32 {
        return sample(picture, linear, uv) * amount
    }
}

// The light, `keep` of it what it drew the last time.
shader Echo {
    instance keep: F32
    texture picture: Texture2D<Vec4F32>
    texture history: Texture2D<Vec4F32>
    sampler linear: Sampler

    fragment () -> Vec4F32 {
        return sample(picture, linear, uv) * (1.0 - keep) + sample(history, linear, uv) * keep
    }
}

export component Arena {
    view {
        Column {
            width: 200dp
            height: 100dp
            GameViewport {
                light_pass: Echo { keep: 0.5 }
                display_pass: Dim { amount: 0.75 }
            }
        }
    }
}
