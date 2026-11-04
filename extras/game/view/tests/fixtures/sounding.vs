import viso::game::{FixedUpdate, FixedFrame}
import viso::input::InputAction
import viso::game::kit::{Sfx, Wave}

system Chime implements FixedUpdate {
    state ticks = 0

    action fixed_update(frame: FixedFrame) {
        ticks += 1
        if ticks == 2 {
            frame.kit.sound(Sfx::coin)
            frame.kit.beep(Wave::sine, 440.0, 880.0, 0.1)
        }
        if frame.input.pressed(InputAction::jump) {
            frame.kit.sound(Sfx::jump)
        }
    }
}

export component Chimes {
    view {
        Column { width: 100dp; height: 100dp }
    }
}
