import viso::game::{Startup, GameStart, FixedUpdate, FixedFrame}

@derive(Component)
record Pos { x: F32; y: F32 }

@derive(Component)
record Vel { x: F32; y: F32 }

export system Herd implements Startup + FixedUpdate {
    action startup(cx: GameStart) {
        for i in 0..100000 {
            let id = cx.world.create()
            cx.world.set(id, Pos { x: i as F32, y: 0.0f32 })
            cx.world.set(id, Vel { x: 1.0f32, y: (i as F32) * 0.001f32 })
        }
    }

    action fixed_update(frame: FixedFrame) {
        for (id, v) in frame.world.each::<Vel>() {
            match frame.world.get::<Pos>(id) {
                Option::Some(p) => { frame.world.set(id, Pos { x: p.x + v.x, y: p.y + v.y }) }
                Option::None => {}
            }
        }
    }
}
