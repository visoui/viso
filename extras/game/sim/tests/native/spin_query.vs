import viso::game::{Startup, GameStart, FixedUpdate, FixedFrame}
import viso::math::Vec3F32

@derive(Component)
record Spin { at: Vec3F32; rate: F32; on: Bool; n: I64; w: F64 }

@derive(Component)
record Pos { x: F32; y: F32 }

export system Spinners implements Startup + FixedUpdate {
    action startup(cx: GameStart) {
        for i in 0..1000 {
            let id = cx.world.create()
            cx.world.set(id, Spin { at: Vec3F32::new(i as F32, 1.0f32, 2.0f32), rate: 0.25f32, on: i % 2 == 0, n: i * 1000000000000, w: i as F64 })
            if i % 3 == 0 {
                cx.world.set(id, Pos { x: i as F32, y: -1.0f32 })
            }
        }
    }

    action fixed_update(frame: FixedFrame) {
        let dt = 0.5f32
        let lift = Vec3F32::new(0.0f32, dt, 0.0f32)
        frame.world.query::<Spin>().update(|s| Spin {
            at: s.at.add(lift).scale(if s.on { 1.0f32 } else { -0.5f32 }),
            rate: viso::math::sqrt(s.rate as F64 + 1.0) as F32,
            on: !s.on && s.n != 7,
            n: s.n * 2 + 1,
            w: viso::math::max(-s.w, viso::math::floor(s.w / 3.0))
        })
        frame.world.query::<(Pos, Spin)>().update(|(p, s)| Pos { x: p.x + s.at.x * dt, y: s.at.length() - p.y })
    }
}
