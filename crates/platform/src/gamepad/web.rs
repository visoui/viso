//! Gamepads on the web: the Gamepad API. `gamepadconnected` and
//! `gamepaddisconnected` (watched from the first poll) mark the list stale
//! and wake the loop; `navigator.getGamepads()` is called once a poll only
//! while a pad is connected or the list is stale, and a pad is read only
//! when its `timestamp` moved. Browsers expose a pad only after the page
//! has seen input from it, so a pad already plugged in connects at its
//! first press.
//!
//! A pad with the `"standard"` mapping has its buttons and axes where the
//! Gamepad API places them; any other is read by the same indices, the
//! closest guess the API allows. The standard y axes point down and are
//! turned up here. Rumble plays a `"dual-rumble"` effect on the pad's
//! `vibrationActuator`, where the browser has one, and a haptic at a
//! trigger a `"trigger-rumble"`.
//!
//! A device of no mapping that calls itself a wheel, a flight stick or a
//! joystick is one ([`kind_of`]), read by the indices browsers give them: a wheel
//! steers on axis 0 and has its pedals on axes 1, 2 and 5, each resting at
//! `1`; a stick rolls on 0, pitches on 1, yaws on 5 (else 2) and has its
//! throttle on 6 (else 2), forward open. Every button pressed is
//! numbered as the browser numbers it.

use super::{GamepadAxis, GamepadButton, GamepadKind, GamepadState};

/// What a pad of `mapping` that calls itself `id` is.
pub(crate) fn kind_of(id: &str, mapping: &str) -> GamepadKind {
    if mapping == "standard" {
        return GamepadKind::Gamepad;
    }
    let id = id.to_ascii_lowercase();
    let says = |words: &[&str]| words.iter().any(|w| id.contains(w));
    if says(&["wheel", "racing", "steering"]) {
        GamepadKind::Wheel
    } else if says(&["hotas", "flight", "throttle", "yoke", "t.16000"]) {
        GamepadKind::FlightStick
    } else if says(&["joystick", "stick"]) {
        GamepadKind::Joystick
    } else {
        GamepadKind::Gamepad
    }
}

/// The state of a wheel or a flight stick (`kind`) whose buttons with
/// index `i` are pressed where bit `i` of `pressed` is set and whose axes
/// read `axes`: its own axes, and the standard layout standing in.
pub(crate) fn joystick(kind: GamepadKind, pressed: u64, axes: &[f64]) -> GamepadState {
    use GamepadAxis as A;
    let at = |i: usize| axes.get(i).copied().unwrap_or(0.0) as f32;
    let has = |i: usize| i < axes.len();
    // A pedal rests at 1 and is down at -1.
    let pedal = |i: usize| if has(i) { (1.0 - at(i)) * 0.5 } else { 0.0 };
    let mut s = GamepadState {
        numbered: pressed,
        ..GamepadState::default()
    };
    let mut set = |a: A, v: f32| s.axes[a as usize] = v;
    match kind {
        GamepadKind::Wheel => {
            set(A::Steering, at(0));
            set(A::Gas, pedal(1));
            set(A::Brake, pedal(2));
            set(A::Clutch, pedal(5));
        }
        _ => {
            set(A::Roll, at(0));
            set(A::Pitch, -at(1));
            set(A::Yaw, if has(5) { at(5) } else { at(2) });
            set(A::Throttle, pedal(if has(6) { 6 } else { 2 }));
        }
    }
    match kind {
        GamepadKind::Wheel => {
            s.left_stick = [s.axis(A::Steering), 0.0];
            s.right_trigger = s.axis(A::Gas);
            s.left_trigger = s.axis(A::Brake);
        }
        _ => {
            s.left_stick = [s.axis(A::Roll), s.axis(A::Pitch)];
            s.right_stick = [s.axis(A::Yaw), 0.0];
            s.right_trigger = s.axis(A::Throttle);
        }
    }
    for (n, button) in [
        GamepadButton::South,
        GamepadButton::East,
        GamepadButton::West,
        GamepadButton::North,
        GamepadButton::LeftShoulder,
        GamepadButton::RightShoulder,
        GamepadButton::Select,
        GamepadButton::Start,
    ]
    .into_iter()
    .enumerate()
    {
        s.set(button, pressed & (1 << n) != 0);
    }
    s
}

/// The standard mapping's buttons, by index.
const BUTTONS: [GamepadButton; 17] = [
    GamepadButton::South,
    GamepadButton::East,
    GamepadButton::West,
    GamepadButton::North,
    GamepadButton::LeftShoulder,
    GamepadButton::RightShoulder,
    GamepadButton::LeftTrigger,
    GamepadButton::RightTrigger,
    GamepadButton::Select,
    GamepadButton::Start,
    GamepadButton::LeftThumb,
    GamepadButton::RightThumb,
    GamepadButton::DpadUp,
    GamepadButton::DpadDown,
    GamepadButton::DpadLeft,
    GamepadButton::DpadRight,
    GamepadButton::Home,
];

/// The standard state of a pad whose buttons with index `i` are pressed
/// where bit `i` of `pressed` is set, whose triggers (buttons 6 and 7) read
/// `triggers`, and whose first four axes read `axes`. The triggers' buttons
/// follow their values, not the browser's own threshold.
pub(crate) fn standard(pressed: u32, triggers: [f64; 2], axes: [f64; 4]) -> GamepadState {
    let mut state = GamepadState {
        left_stick: [axes[0] as f32, -axes[1] as f32],
        right_stick: [axes[2] as f32, -axes[3] as f32],
        left_trigger: triggers[0] as f32,
        right_trigger: triggers[1] as f32,
        ..GamepadState::default()
    };
    for (index, button) in BUTTONS.into_iter().enumerate() {
        let trigger = matches!(
            button,
            GamepadButton::LeftTrigger | GamepadButton::RightTrigger
        );
        if !trigger && pressed & (1 << index) != 0 {
            state.set(button, true);
        }
    }
    state
}

#[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
pub(crate) use native::Source;

#[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
mod native {
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    use js_sys::{Array, Function, Object, Reflect};
    use wasm_bindgen::JsCast;
    use wasm_bindgen::prelude::{Closure, JsValue, wasm_bindgen};
    use web_sys::Event;

    use super::super::{
        Caps, Force, GamepadEvent, GamepadId, GamepadKind, GamepadState, Haptic, HapticSpot, Pads,
        Rumble,
    };
    use super::{joystick, kind_of, standard};
    use crate::LoopWaker;

    #[wasm_bindgen]
    extern "C" {
        /// A `Gamepad`.
        type Pad;

        #[wasm_bindgen(method, getter)]
        fn index(this: &Pad) -> u32;

        #[wasm_bindgen(method, getter)]
        fn id(this: &Pad) -> String;

        #[wasm_bindgen(method, getter)]
        fn connected(this: &Pad) -> bool;

        #[wasm_bindgen(method, getter)]
        fn timestamp(this: &Pad) -> f64;

        #[wasm_bindgen(method, getter)]
        fn mapping(this: &Pad) -> String;

        #[wasm_bindgen(method, getter)]
        fn buttons(this: &Pad) -> Array;

        #[wasm_bindgen(method, getter)]
        fn axes(this: &Pad) -> Array;

        #[wasm_bindgen(method, getter, js_name = vibrationActuator)]
        fn vibration_actuator(this: &Pad) -> JsValue;

        /// A `GamepadButton`.
        type PadButton;

        #[wasm_bindgen(method, getter)]
        fn pressed(this: &PadButton) -> bool;

        #[wasm_bindgen(method, getter)]
        fn value(this: &PadButton) -> f64;

        /// A `GamepadHapticActuator`.
        type Actuator;

        #[wasm_bindgen(method, catch, js_name = playEffect)]
        fn play_effect(this: &Actuator, kind: &str, params: &JsValue) -> Result<JsValue, JsValue>;

        #[wasm_bindgen(method, catch)]
        fn reset(this: &Actuator) -> Result<JsValue, JsValue>;
    }

    /// A connected pad: its index in `getGamepads()` (its key) and the
    /// `timestamp` it was last read at.
    struct Slot {
        index: u32,
        timestamp: f64,
        kind: GamepadKind,
    }

    /// An event listener on the window, by its event's name.
    type Listener = (&'static str, Closure<dyn FnMut(Event)>);

    /// What the connection listeners hand the poll.
    #[derive(Default)]
    struct News {
        /// Read the list again.
        stale: Cell<bool>,
        /// The indices `gamepaddisconnected` reported, gone even if a new
        /// pad took the index before the poll.
        departed: RefCell<Vec<u32>>,
    }

    /// The pads the Gamepad API reports.
    pub(crate) struct Source {
        window: web_sys::Window,
        navigator: web_sys::Navigator,
        get: Function,
        pads: Pads,
        slots: Vec<Slot>,
        news: Rc<News>,
        listeners: [Listener; 2],
        /// Swallows a rejected rumble promise.
        ignore: Closure<dyn FnMut(JsValue)>,
    }

    impl Source {
        /// Watches the page's pads, kicking `waker` at each connection;
        /// `None` where the browser lacks the Gamepad API (or forbids it,
        /// outside a secure context).
        pub(crate) fn new(waker: LoopWaker) -> Option<Source> {
            let window = web_sys::window()?;
            let navigator = window.navigator();
            let get = Reflect::get(&navigator, &JsValue::from_str("getGamepads"))
                .ok()?
                .dyn_into::<Function>()
                .ok()?;
            let news = Rc::new(News {
                stale: Cell::new(true),
                departed: RefCell::new(Vec::with_capacity(4)),
            });
            let listener = |departs: bool| {
                let news = news.clone();
                let waker = waker.clone();
                Closure::<dyn FnMut(Event)>::new(move |event: Event| {
                    if departs {
                        let pad = Reflect::get(&event, &JsValue::from_str("gamepad"))
                            .ok()
                            .and_then(|p| Reflect::get(&p, &JsValue::from_str("index")).ok())
                            .and_then(|i| i.as_f64());
                        if let Some(index) = pad {
                            news.departed.borrow_mut().push(index as u32);
                        }
                    }
                    news.stale.set(true);
                    waker.wake();
                })
            };
            let listeners = [
                ("gamepadconnected", listener(false)),
                ("gamepaddisconnected", listener(true)),
            ];
            for (kind, callback) in &listeners {
                let _ = window
                    .add_event_listener_with_callback(kind, callback.as_ref().unchecked_ref());
            }
            Some(Source {
                window,
                navigator,
                get,
                pads: Pads::default(),
                slots: Vec::with_capacity(4),
                news,
                listeners,
                ignore: Closure::new(|_: JsValue| {}),
            })
        }

        /// `navigator.getGamepads()`, empty when it throws.
        fn list(&self) -> Array {
            self.get
                .call0(&self.navigator)
                .ok()
                .and_then(|list| list.dyn_into::<Array>().ok())
                .unwrap_or_default()
        }

        pub(crate) fn poll(&mut self, events: &mut Vec<GamepadEvent>) {
            let stale = self.news.stale.replace(false);
            if !stale && self.slots.is_empty() {
                return;
            }
            for index in self.news.departed.borrow_mut().drain(..) {
                if let Some(at) = self.slots.iter().position(|s| s.index == index) {
                    self.slots.swap_remove(at);
                    self.pads.disconnect(u64::from(index), events);
                }
            }
            let list = self.list();
            let pads = &mut self.pads;
            self.slots.retain_mut(|slot| {
                let Some(pad) = present(&list, slot.index) else {
                    pads.disconnect(u64::from(slot.index), events);
                    return false;
                };
                let timestamp = pad.timestamp();
                if timestamp != slot.timestamp || timestamp == 0.0 {
                    slot.timestamp = timestamp;
                    pads.update(u64::from(slot.index), &read(&pad, slot.kind), events);
                }
                true
            });
            if !stale {
                return;
            }
            for index in 0..list.length() {
                if self.slots.iter().any(|s| s.index == index) {
                    continue;
                }
                let Some(pad) = present(&list, index) else {
                    continue;
                };
                let actuator = pad.vibration_actuator();
                let rumble = !actuator.is_undefined() && !actuator.is_null();
                let name = pad.id();
                let kind = kind_of(&name, &pad.mapping());
                let caps = Caps {
                    kind,
                    ..Caps::pad(rumble)
                };
                self.pads.connect_as(u64::from(index), &name, caps, events);
                self.pads
                    .update(u64::from(index), &read(&pad, kind), events);
                self.slots.push(Slot {
                    index,
                    timestamp: pad.timestamp(),
                    kind,
                });
            }
        }

        /// The Gamepad API pushes no force.
        pub(crate) fn force(&mut self, _id: GamepadId, _force: Force) -> bool {
            false
        }

        /// A haptic at a trigger as a `"trigger-rumble"`, elsewhere as the
        /// rumble nearest it.
        pub(crate) fn haptic(&mut self, id: GamepadId, haptic: Haptic) -> bool {
            let trigger = match haptic.spot {
                HapticSpot::LeftTrigger => "leftTrigger",
                HapticSpot::RightTrigger => "rightTrigger",
                _ => return haptic.as_rumble().is_some_and(|r| self.rumble(id, r)),
            };
            let Some(actuator) = self.actuator(id) else {
                return false;
            };
            let ms = if haptic.duration.is_zero() {
                Haptic::TICK
            } else {
                haptic.duration
            };
            let params = Object::new();
            for (name, value) in [
                ("startDelay", 0.0),
                ("duration", ms.as_secs_f64() * 1000.0),
                ("strongMagnitude", 0.0),
                ("weakMagnitude", 0.0),
                (trigger, f64::from(haptic.intensity)),
            ] {
                let _ = Reflect::set(&params, &JsValue::from_str(name), &JsValue::from(value));
            }
            self.played(actuator.play_effect("trigger-rumble", &params))
        }

        /// Pad `id`'s haptic actuator, where it has one.
        fn actuator(&self, id: GamepadId) -> Option<Actuator> {
            let index = self.pads.key(id)?;
            let pad = present(&self.list(), index as u32)?;
            let actuator = pad.vibration_actuator();
            if actuator.is_undefined() || actuator.is_null() {
                return None;
            }
            Some(actuator.unchecked_into())
        }

        /// Whether an effect started, its rejection swallowed.
        fn played(&self, played: Result<JsValue, JsValue>) -> bool {
            match played {
                Ok(promise) => {
                    if let Ok(promise) = promise.dyn_into::<js_sys::Promise>() {
                        let _ = promise.catch(&self.ignore);
                    }
                    true
                }
                Err(_) => false,
            }
        }

        pub(crate) fn rumble(&mut self, id: GamepadId, rumble: Rumble) -> bool {
            let Some(index) = self.pads.key(id) else {
                return false;
            };
            let Some(pad) = present(&self.list(), index as u32) else {
                return false;
            };
            let actuator = pad.vibration_actuator();
            if actuator.is_undefined() || actuator.is_null() {
                return false;
            }
            let actuator: Actuator = actuator.unchecked_into();
            let rumble = rumble.clamped();
            let played = if (rumble.strong <= 0.0 && rumble.weak <= 0.0)
                || rumble.duration.is_zero()
            {
                actuator.reset()
            } else {
                let params = Object::new();
                for (name, value) in [
                    ("startDelay", 0.0),
                    ("duration", rumble.duration.as_secs_f64() * 1000.0),
                    ("strongMagnitude", f64::from(rumble.strong)),
                    ("weakMagnitude", f64::from(rumble.weak)),
                ] {
                    let _ = Reflect::set(&params, &JsValue::from_str(name), &JsValue::from(value));
                }
                actuator.play_effect("dual-rumble", &params)
            };
            match played {
                Ok(promise) => {
                    if let Ok(promise) = promise.dyn_into::<js_sys::Promise>() {
                        let _ = promise.catch(&self.ignore);
                    }
                    true
                }
                Err(_) => false,
            }
        }
    }

    impl Drop for Source {
        fn drop(&mut self) {
            for (kind, callback) in &self.listeners {
                let _ = self
                    .window
                    .remove_event_listener_with_callback(kind, callback.as_ref().unchecked_ref());
            }
        }
    }

    /// The connected pad at `index` of `list`.
    fn present(list: &Array, index: u32) -> Option<Pad> {
        let pad = list.get(index);
        if pad.is_undefined() || pad.is_null() {
            return None;
        }
        let pad: Pad = pad.unchecked_into();
        pad.connected().then_some(pad)
    }

    /// `pad`'s state, as a `kind` reads.
    fn read(pad: &Pad, kind: GamepadKind) -> GamepadState {
        let buttons = pad.buttons();
        if kind != GamepadKind::Gamepad {
            let mut pressed = 0u64;
            for index in 0..buttons.length().min(64) {
                let button = buttons.get(index);
                if !button.is_undefined()
                    && !button.is_null()
                    && button.unchecked_into::<PadButton>().pressed()
                {
                    pressed |= 1 << index;
                }
            }
            let list = pad.axes();
            let axes: Vec<f64> = (0..list.length().min(16))
                .map(|i| list.get(i).as_f64().unwrap_or(0.0))
                .collect();
            return joystick(kind, pressed, &axes);
        }
        let mut pressed = 0u32;
        let mut triggers = [0.0; 2];
        for index in 0..buttons.length().min(17) {
            let button = buttons.get(index);
            if button.is_undefined() || button.is_null() {
                continue;
            }
            let button: PadButton = button.unchecked_into();
            match index {
                6 | 7 => triggers[index as usize - 6] = button.value(),
                _ => {
                    if button.pressed() {
                        pressed |= 1 << index;
                    }
                }
            }
        }
        let list = pad.axes();
        let mut axes = [0.0; 4];
        for (index, axis) in axes.iter_mut().enumerate() {
            *axis = list.get(index as u32).as_f64().unwrap_or(0.0);
        }
        standard(pressed, triggers, axes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_standard_mappings_buttons_and_axes_read_as_the_standard_layout() {
        // South, North, Select, Home, d-pad left, and button 6 (a trigger,
        // left to its value).
        let pressed = 1 | 1 << 3 | 1 << 8 | 1 << 16 | 1 << 14 | 1 << 6;
        let state = standard(pressed, [0.0, 0.75], [-1.0, -1.0, 0.5, 1.0]);
        let held: Vec<_> = GamepadButton::ALL
            .into_iter()
            .filter(|b| state.held(*b))
            .collect();
        assert_eq!(
            held,
            [
                GamepadButton::South,
                GamepadButton::North,
                GamepadButton::Select,
                GamepadButton::Home,
                GamepadButton::DpadLeft
            ]
        );
        assert_eq!(state.left_stick, [-1.0, 1.0], "y is up");
        assert_eq!(state.right_stick, [0.5, -1.0]);
        assert_eq!((state.left_trigger, state.right_trigger), (0.0, 0.75));
    }

    #[test]
    fn a_wheel_and_a_stick_of_no_mapping_read_their_own_axes() {
        assert_eq!(
            kind_of("Logitech G29 Racing Wheel (Vendor: 046d)", ""),
            GamepadKind::Wheel
        );
        assert_eq!(
            kind_of("T.16000M Flight Stick", ""),
            GamepadKind::FlightStick
        );
        assert_eq!(kind_of("Racing wheel", "standard"), GamepadKind::Gamepad);
        assert_eq!(kind_of("USB pad", ""), GamepadKind::Gamepad);
        assert_eq!(kind_of("USB Joystick", ""), GamepadKind::Joystick);
        use GamepadAxis as A;
        let wheel = joystick(
            GamepadKind::Wheel,
            1 << 1 | 1 << 20,
            &[0.5, -1.0, 1.0, 0.0, 0.0, 0.0],
        );
        assert_eq!(wheel.axis(A::Steering), 0.5);
        assert_eq!(
            (
                wheel.axis(A::Gas),
                wheel.axis(A::Brake),
                wheel.axis(A::Clutch)
            ),
            (1.0, 0.0, 0.5)
        );
        assert_eq!((wheel.left_stick[0], wheel.right_trigger), (0.5, 1.0));
        assert!(wheel.held(GamepadButton::East));
        assert_eq!(wheel.numbered, 1 << 1 | 1 << 20);
        let stick = joystick(
            GamepadKind::FlightStick,
            1,
            &[-1.0, -1.0, 0.0, 0.0, 0.0, 0.25, -1.0],
        );
        assert_eq!(
            (
                stick.axis(A::Roll),
                stick.axis(A::Pitch),
                stick.axis(A::Yaw)
            ),
            (-1.0, 1.0, 0.25)
        );
        assert_eq!(stick.axis(A::Throttle), 1.0, "forward open");
        assert!(stick.held(GamepadButton::South));
    }
}
