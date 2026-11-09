import viso::game::{Startup, GameStart, FixedUpdate, FixedFrame}

@derive(Component)
record Pos { x: F32; y: F32 }

@derive(Component)
record Vel { x: F32; y: F32 }

fn wrap(x: F32) -> F32 {
    x - 200000.0f32
}

export system Herd implements Startup + FixedUpdate {
    action startup(cx: GameStart) {
        for i in 0..100000 {
            let id = cx.world.create()
            cx.world.set(id, Pos { x: i as F32, y: 0.0f32 })
            cx.world.set(id, Vel { x: 1.0f32, y: (i as F32) * 0.001f32 })
        }
    }

    action fixed_update(frame: FixedFrame) {
        for (id, (p, v)) in frame.world.query::<(Pos, Vel)>() {
            let x = p.x + v.x
            if x < -1.0f32 {
                break
            }
            if x > 100000.0f32 {
                frame.world.set(id, Pos { x: wrap(x), y: p.y + v.y })
            } else {
                frame.world.set(id, Pos { x: x, y: p.y + v.y })
            }
        }
    }
}
