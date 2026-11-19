import viso::game::{FixedUpdate, FixedFrame}
import viso::game::kit::HapticSpot
import viso::input::InputAction

system Pad implements FixedUpdate {
    state jumps = 0
    state landings = 0
    state right = 0

    action fixed_update(frame: FixedFrame) {
        if frame.input.pressed(InputAction::jump) {
            jumps += 1
            frame.kit.rumble(1.0, 0.5, 0.2)
        }
        if frame.input.released(InputAction::jump) {
            landings += 1
            frame.kit.force_spring(0.0, 0.5)
            frame.kit.haptic(HapticSpot::left_trigger, 0.4, 0.1, 0.1)
            frame.kit.haptic(HapticSpot::right_trigger, 1.5, 1.0, 0.0)
        }
        if frame.input.move_axes().x > 0.5 {
            right += 1
        }
    }
}

export component Arena {
    view {
        Column {
            if env.input.gamepad_available {
                Text("pad")
            } else {
                Text("keys")
            }
        }
    }
}
