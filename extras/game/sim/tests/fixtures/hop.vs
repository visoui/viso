import viso::game::{Startup, GameStart, FixedUpdate, FixedFrame, Bundle, EntityId}
import viso::math::Vec3F32

// A character under a one-way ledge jumps up through it, stands on it, then
// walks off its end and on through a one-way block standing on the floor.
system Hop implements Startup + FixedUpdate {
    state hero: Option<EntityId> = Option::None
    state top = 0.0
    state on_ledge = false

    action startup(cx: GameStart) {
        hero = Option::Some(cx.spawn(Bundle::player().at(Vec3F32::new(0.0f32, 0.9f32, 0.0f32))))
        cx.spawn(Bundle::block(Vec3F32::new(1.0f32, 1.8f32, 1.0f32)).at(Vec3F32::new(5.0f32, 0.9f32, 0.0f32)).one_way())
    }

    action fixed_update(frame: FixedFrame) {
        let id = match hero {
            Option::Some(id) => id
            Option::None => { return }
        }
        let t = frame.tick()
        if t == 5 {
            frame.physics.jump(id, 9.0f32)
        }
        if t == 110 {
            on_ledge = frame.world.on_floor(id) && frame.world.position(id).y > 2.0f32
        }
        if t >= 120 {
            frame.physics.walk(id, 4.0f32, 0.0f32)
        }
        let y = frame.world.position(id).y as F64
        if y > top {
            top = y
        }
    }
}
