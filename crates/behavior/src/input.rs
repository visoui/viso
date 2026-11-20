//! Typed input: the schema enums of keys, pad buttons, sticks and touch
//! buttons, the action sets a package derives, and the `InputMap` a package
//! declares as a constant, binding devices to actions.
//!
//! The compiler folds an `InputMap` constant through these natives and checks
//! that every action reaches each kind of device the package targets; a host
//! samples the devices through the bindings.

use alloc::boxed::Box;
use alloc::format;
use alloc::vec;
use alloc::vec::Vec;

use crate::native::{
    NativeDerive, NativeError, NativeFunction, NativeLibrary, NativeObject, NativeType,
    NativeValue, Obj, SchemaTy,
};
use crate::value::Value;

/// The derive that makes a unit-only enum an action set an `InputMap` maps.
pub const INPUT_ACTION_DERIVE: &str = "InputAction";

/// The default radius below which a stick reads as centred.
pub const DEFAULT_DEAD_ZONE: f64 = 0.2;

/// A unit enum a native library declares as a schema enum at `path`: its
/// variants in index order, `PATH`, `VARIANTS`, `from_index` and its
/// [`NativeValue`](crate::native::NativeValue) as the variant index.
#[macro_export]
macro_rules! schema_enum {
    (@name $variant:ident) => { stringify!($variant) };
    (@name $variant:ident $schema:literal) => { $schema };
    (
        $(#[$meta:meta])*
        $name:ident = $path:literal {
            $($(#[$vmeta:meta])* $variant:ident $(= $schema:literal)?),* $(,)?
        }
    ) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        #[repr(u8)]
        pub enum $name {
            $($(#[$vmeta])* $variant),*
        }

        impl $name {
            /// Its schema path.
            pub const PATH: &'static str = $path;
            /// Its schema variant names, in index order.
            pub const VARIANTS: &'static [&'static str] =
                &[$($crate::schema_enum!(@name $variant $($schema)?)),*];
            const ALL: &'static [$name] = &[$($name::$variant),*];

            /// The variant at `index`.
            pub fn from_index(index: i64) -> Option<$name> {
                usize::try_from(index).ok().and_then(|i| Self::ALL.get(i)).copied()
            }
        }

        impl $crate::native::NativeValue for $name {
            const TY: $crate::native::SchemaTy = $crate::native::SchemaTy::Enum($path);

            fn from_value(value: &$crate::Value) -> Option<$name> {
                value.as_int().and_then($name::from_index)
            }

            fn into_value(self) -> $crate::Value {
                $crate::Value::Int(self as i64)
            }
        }
    };
}

schema_enum! {
    /// A keyboard key, by its position on a US layout.
    Key = "viso::input::Key" {
        A, B, C, D, E, F, G, H, I, J, K, L, M, N, O, P, Q, R, S, T, U, V, W, X, Y, Z,
        Digit0, Digit1, Digit2, Digit3, Digit4, Digit5, Digit6, Digit7, Digit8, Digit9,
        Space, Enter, Escape, Tab, Backspace,
        ArrowUp, ArrowDown, ArrowLeft, ArrowRight,
        ShiftLeft, ShiftRight, ControlLeft, ControlRight, AltLeft, AltRight,
    }
}

schema_enum! {
    /// A gamepad button, by its position: `South` is the bottom face button.
    PadButton = "viso::input::PadButton" {
        South, East, West, North,
        LeftShoulder, RightShoulder, LeftTrigger, RightTrigger,
        Select, Start, Home, LeftThumb, RightThumb,
        DpadUp, DpadDown, DpadLeft, DpadRight,
    }
}

impl PadButton {
    /// Its bit in a set of held buttons.
    pub const fn bit(self) -> u32 {
        1 << self as u32
    }
}

schema_enum! {
    /// A gamepad stick.
    PadStick = "viso::input::PadStick" { Left, Right }
}

schema_enum! {
    /// An on-screen touch button.
    TouchButton = "viso::input::TouchButton" { Primary, Secondary, Tertiary, Quaternary }
}

schema_enum! {
    /// The default action set, used when a package declares no `InputMap`.
    InputAction = "viso::input::InputAction" {
        Jump = "jump", Fire = "fire", Interact = "interact", Pause = "pause",
    }
}

schema_enum! {
    /// An input axis a tick reads: the move vector's `move_x` (right) and
    /// `move_z` (forward), then the analog axes: the right stick as `look_x`
    /// (right) and `look_y` (up), the triggers `0..=1`, a wheel's `steering`
    /// (`-1..=1`, right) and pedals `0..=1`, and a flight stick's `roll`,
    /// `pitch` and `yaw` (`-1..=1`) and `throttle` (`0..=1`).
    InputAxis = "viso::input::InputAxis" {
        MoveX = "move_x", MoveZ = "move_z", LookX = "look_x", LookY = "look_y",
        LeftTrigger = "left_trigger", RightTrigger = "right_trigger",
        Steering = "steering", Gas = "gas", Brake = "brake", Clutch = "clutch",
        Roll = "roll", Pitch = "pitch", Yaw = "yaw", Throttle = "throttle",
    }
}

impl InputAxis {
    /// How many analog axes follow the move vector's two.
    pub const ANALOG: usize = 12;

    /// The analog axis' index, `None` for the move vector's.
    pub fn analog(self) -> Option<usize> {
        (self as usize).checked_sub(2)
    }
}

const _: () = assert!(InputAxis::VARIANTS.len() == 2 + InputAxis::ANALOG);

const _: () = assert!(Key::VARIANTS.len() <= 64);
const _: () = assert!(PadButton::VARIANTS.len() <= 32);
const _: () = assert!(TouchButton::VARIANTS.len() <= 8);

/// An input action: a variant index of the package's action enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Action(pub u32);

impl NativeValue for Action {
    const TY: SchemaTy = SchemaTy::Action;

    fn from_value(value: &Value) -> Option<Action> {
        value
            .as_int()
            .and_then(|i| u32::try_from(i).ok())
            .map(Action)
    }

    fn into_value(self) -> Value {
        Value::Int(i64::from(self.0))
    }
}

/// Four keys read as a move vector, behind a `viso::input::KeySet` handle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeySet {
    /// Forward.
    pub up: Key,
    /// Left.
    pub left: Key,
    /// Back.
    pub down: Key,
    /// Right.
    pub right: Key,
}

impl KeySet {
    /// `W`, `A`, `S`, `D`.
    pub const WASD: KeySet = KeySet {
        up: Key::W,
        left: Key::A,
        down: Key::S,
        right: Key::D,
    };

    /// The arrow keys.
    pub const ARROWS: KeySet = KeySet {
        up: Key::ArrowUp,
        left: Key::ArrowLeft,
        down: Key::ArrowDown,
        right: Key::ArrowRight,
    };
}

impl NativeObject for KeySet {
    const PATH: &'static str = "viso::input::KeySet";
}

/// Where the move vector comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MoveSource {
    /// The keys.
    pub keys: KeySet,
    /// The stick.
    pub stick: PadStick,
}

/// What an `InputMap` maps: each binding names an action by variant index.
#[derive(Debug, Clone, PartialEq)]
pub struct InputBindings {
    /// Key bindings.
    pub keys: Vec<(Key, Action)>,
    /// Gamepad button bindings.
    pub pads: Vec<(PadButton, Action)>,
    /// Touch button bindings.
    pub touches: Vec<(TouchButton, Action)>,
    /// The move vector's source, if any.
    pub move_axes: Option<MoveSource>,
    /// The stick radius that reads as centred, in `[0, 1)`.
    pub dead_zone: f64,
}

impl InputBindings {
    /// No bindings and the default dead zone.
    pub fn new() -> InputBindings {
        InputBindings {
            keys: Vec::new(),
            pads: Vec::new(),
            touches: Vec::new(),
            move_axes: None,
            dead_zone: DEFAULT_DEAD_ZONE,
        }
    }

    /// The bindings of the default [`InputAction`] set.
    pub fn standard() -> InputBindings {
        let a = |action: InputAction| Action(action as u32);
        InputBindings {
            keys: vec![
                (Key::Space, a(InputAction::Jump)),
                (Key::J, a(InputAction::Fire)),
                (Key::E, a(InputAction::Interact)),
                (Key::Escape, a(InputAction::Pause)),
            ],
            pads: vec![
                (PadButton::South, a(InputAction::Jump)),
                (PadButton::West, a(InputAction::Fire)),
                (PadButton::North, a(InputAction::Interact)),
                (PadButton::Start, a(InputAction::Pause)),
            ],
            touches: vec![
                (TouchButton::Primary, a(InputAction::Jump)),
                (TouchButton::Secondary, a(InputAction::Fire)),
                (TouchButton::Tertiary, a(InputAction::Interact)),
                (TouchButton::Quaternary, a(InputAction::Pause)),
            ],
            move_axes: Some(MoveSource {
                keys: KeySet::WASD,
                stick: PadStick::Left,
            }),
            dead_zone: DEFAULT_DEAD_ZONE,
        }
    }

    /// Whether some key, pad button or touch button maps to `action`.
    pub fn is_bound(&self, action: Action) -> bool {
        self.keys.iter().any(|b| b.1 == action)
            || self.pads.iter().any(|b| b.1 == action)
            || self.touches.iter().any(|b| b.1 == action)
    }

    /// Whether `key` maps to an action or moves the move vector.
    pub fn binds_key(&self, key: Key) -> bool {
        self.keys.iter().any(|b| b.0 == key)
            || self.move_axes.is_some_and(|m| {
                let k = m.keys;
                [k.up, k.left, k.down, k.right].contains(&key)
            })
    }

    /// The largest action index any binding names.
    pub fn max_action(&self) -> Option<Action> {
        let keys = self.keys.iter().map(|b| b.1);
        let pads = self.pads.iter().map(|b| b.1);
        let touches = self.touches.iter().map(|b| b.1);
        keys.chain(pads).chain(touches).max()
    }
}

impl Default for InputBindings {
    fn default() -> InputBindings {
        InputBindings::new()
    }
}

/// A player's own bindings over a package's: for each action it names, the
/// keys and the pad buttons that take the place of the package's for it.
/// Touch buttons and the move vector stay the package's. What a game's
/// input records is actions, so tapes and netcode are the same under any.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Rebind {
    pub keys: Vec<(Action, Vec<Key>)>,
    pub pads: Vec<(Action, Vec<PadButton>)>,
}

/// Sets `action`'s inputs in `over` to `inputs`.
fn set_override<T: Clone>(over: &mut Vec<(Action, Vec<T>)>, action: Action, inputs: Vec<T>) {
    match over.iter_mut().find(|o| o.0 == action) {
        Some(o) => o.1 = inputs,
        None => over.push((action, inputs)),
    }
}

/// `base` with each action `over` names bound to its inputs alone.
fn overlay<T: Copy>(base: &[(T, Action)], over: &[(Action, Vec<T>)]) -> Vec<(T, Action)> {
    let mut out: Vec<(T, Action)> = base
        .iter()
        .copied()
        .filter(|b| !over.iter().any(|o| o.0 == b.1))
        .collect();
    for (action, inputs) in over {
        out.extend(inputs.iter().map(|&i| (i, *action)));
    }
    out
}

/// `action` alone on `input`: taken from every other action holding it.
fn rebound<T: Copy + PartialEq>(
    over: &mut Vec<(Action, Vec<T>)>,
    current: &[(T, Action)],
    action: Action,
    input: T,
) {
    let mut others: Vec<Action> = current
        .iter()
        .filter(|b| b.0 == input && b.1 != action)
        .map(|b| b.1)
        .collect();
    others.dedup();
    for other in others {
        let kept: Vec<T> = current
            .iter()
            .filter(|b| b.1 == other && b.0 != input)
            .map(|b| b.0)
            .collect();
        set_override(over, other, kept);
    }
    set_override(over, action, vec![input]);
}

impl Rebind {
    /// The bindings `base` becomes under it.
    pub fn apply(&self, base: &InputBindings) -> InputBindings {
        InputBindings {
            keys: overlay(&base.keys, &self.keys),
            pads: overlay(&base.pads, &self.pads),
            ..base.clone()
        }
    }

    /// Binds `action` to `key` alone over `base`; an action `key` was bound
    /// to loses it.
    pub fn key(&mut self, base: &InputBindings, action: Action, key: Key) {
        let current = self.apply(base).keys;
        rebound(&mut self.keys, &current, action, key);
    }

    /// Binds `action` to pad `button` alone over `base`, as [`key`](Self::key).
    pub fn pad(&mut self, base: &InputBindings, action: Action, button: PadButton) {
        let current = self.apply(base).pads;
        rebound(&mut self.pads, &current, action, button);
    }

    /// Whether it changes nothing.
    pub fn is_empty(&self) -> bool {
        self.keys.is_empty() && self.pads.is_empty()
    }

    /// It as text, a line an action and device: `key jump Space K`, by the
    /// names of the actions in `actions`, so a build that reorders them
    /// reads it the same.
    pub fn to_text(&self, actions: &[Box<str>]) -> alloc::string::String {
        let mut out = alloc::string::String::new();
        let name = |a: Action| actions.get(a.0 as usize).map(|n| &**n);
        for (action, keys) in &self.keys {
            if let Some(n) = name(*action) {
                out.push_str("key ");
                out.push_str(n);
                for k in keys {
                    out.push(' ');
                    out.push_str(Key::VARIANTS[*k as usize]);
                }
                out.push('\n');
            }
        }
        for (action, pads) in &self.pads {
            if let Some(n) = name(*action) {
                out.push_str("pad ");
                out.push_str(n);
                for p in pads {
                    out.push(' ');
                    out.push_str(PadButton::VARIANTS[*p as usize]);
                }
                out.push('\n');
            }
        }
        out
    }

    /// What [`to_text`](Self::to_text) wrote, its actions found by name in
    /// `actions`: a line naming an action, a key or a button the build does
    /// not have is skipped.
    pub fn from_text(text: &str, actions: &[Box<str>]) -> Rebind {
        let mut out = Rebind::default();
        for line in text.lines() {
            let mut words = line.split_ascii_whitespace();
            let (Some(kind), Some(name)) = (words.next(), words.next()) else {
                continue;
            };
            let Some(action) = actions.iter().position(|a| &**a == name) else {
                continue;
            };
            let action = Action(action as u32);
            let find = |names: &[&str], w: &str| names.iter().position(|n| *n == w);
            match kind {
                "key" => {
                    let keys = words
                        .filter_map(|w| find(Key::VARIANTS, w))
                        .filter_map(|i| Key::from_index(i as i64))
                        .collect();
                    set_override(&mut out.keys, action, keys);
                }
                "pad" => {
                    let pads = words
                        .filter_map(|w| find(PadButton::VARIANTS, w))
                        .filter_map(|i| PadButton::from_index(i as i64))
                        .collect();
                    set_override(&mut out.pads, action, pads);
                }
                _ => {}
            }
        }
        out
    }
}

/// The input schema of a module: its action names and their bindings.
#[derive(Debug, Clone, PartialEq)]
pub struct InputSchema {
    /// The action enum's name.
    pub name: Box<str>,
    /// Its variant names, the actions in index order.
    pub actions: Box<[Box<str>]>,
    /// The bindings.
    pub bindings: InputBindings,
}

impl InputSchema {
    /// The default [`InputAction`] set and its bindings.
    pub fn standard() -> InputSchema {
        InputSchema {
            name: "InputAction".into(),
            actions: InputAction::VARIANTS.iter().map(|&n| n.into()).collect(),
            bindings: InputBindings::standard(),
        }
    }
}

/// The bindings a `const` builds, behind a `viso::input::InputMap` handle.
#[derive(Debug, Clone, PartialEq)]
pub struct InputMap {
    /// What it maps.
    pub bindings: InputBindings,
}

impl NativeObject for InputMap {
    const PATH: &'static str = "viso::input::InputMap";
}

/// `map` with `edit` applied, as a new map.
fn edited(map: &InputMap, edit: impl FnOnce(&mut InputBindings)) -> Obj<InputMap> {
    let mut bindings = map.bindings.clone();
    edit(&mut bindings);
    Obj::new(InputMap { bindings })
}

/// Sets or clears bit `i` of `bits`.
pub fn set_bit<T>(bits: &mut T, i: u32, on: bool)
where
    T: Copy + From<u8> + core::ops::Shl<u32, Output = T> + core::ops::BitOrAssign,
    T: core::ops::BitAndAssign + core::ops::Not<Output = T>,
{
    let mask = T::from(1) << i;
    if on {
        *bits |= mask;
    } else {
        *bits &= !mask;
    }
}

static KEY_SET_METHODS: [NativeFunction; 3] = [
    crate::native!(fn "wasd" |_cx| -> Obj<KeySet> { Ok(Obj::new(KeySet::WASD)) }).constant(),
    crate::native!(fn "arrows" |_cx| -> Obj<KeySet> { Ok(Obj::new(KeySet::ARROWS)) }).constant(),
    crate::native!(fn "of" |_cx, up: Key, left: Key, down: Key, right: Key| -> Obj<KeySet> {
        Ok(Obj::new(KeySet { up, left, down, right }))
    })
    .constant(),
];

static INPUT_MAP_METHODS: [NativeFunction; 6] = [
    crate::native!(fn "new" |_cx| -> Obj<InputMap> {
        Ok(Obj::new(InputMap { bindings: InputBindings::new() }))
    })
    .constant(),
    crate::native!(fn "key" |_cx, this: Obj<InputMap>, key: Key, action: Action| -> Obj<InputMap> {
        Ok(edited(&this, |b| b.keys.push((key, action))))
    })
    .constant(),
    crate::native!(fn "pad" |_cx, this: Obj<InputMap>, button: PadButton, action: Action| -> Obj<InputMap> {
        Ok(edited(&this, |b| b.pads.push((button, action))))
    })
    .constant(),
    crate::native!(fn "touch" |_cx, this: Obj<InputMap>, button: TouchButton, action: Action| -> Obj<InputMap> {
        Ok(edited(&this, |b| b.touches.push((button, action))))
    })
    .constant(),
    crate::native!(fn "move_axes" |_cx, this: Obj<InputMap>, keys: Obj<KeySet>, stick: PadStick| -> Obj<InputMap> {
        let keys = *keys;
        Ok(edited(&this, |b| b.move_axes = Some(MoveSource { keys, stick })))
    })
    .constant(),
    crate::native!(fn "dead_zone" |_cx, this: Obj<InputMap>, radius: f64| -> Obj<InputMap> {
        if !(0.0..1.0).contains(&radius) {
            return Err(NativeError::new(format!(
                "a dead zone is a radius in [0, 1), not {radius}"
            )));
        }
        Ok(edited(&this, |b| b.dead_zone = radius))
    })
    .constant(),
];

/// `viso::input`: the device enums, the default action set and `InputMap`.
pub static INPUT: NativeLibrary = NativeLibrary {
    path: "viso::input",
    version: 1,
    functions: &[],
    types: &[
        NativeType::new("InputMap", &INPUT_MAP_METHODS),
        NativeType::new("KeySet", &KEY_SET_METHODS),
        NativeType::enumeration("Key", Key::VARIANTS),
        NativeType::enumeration("PadButton", PadButton::VARIANTS),
        NativeType::enumeration("PadStick", PadStick::VARIANTS),
        NativeType::enumeration("TouchButton", TouchButton::VARIANTS),
        NativeType::enumeration("InputAction", InputAction::VARIANTS),
        NativeType::enumeration("InputAxis", InputAxis::VARIANTS),
    ],
    traits: &[],
    derives: &[NativeDerive::unit(INPUT_ACTION_DERIVE)],
    widgets: &[],
    session: None,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rebind_moves_a_key_between_actions_and_reads_back_by_name() {
        let schema = InputSchema::standard();
        let base = &schema.bindings;
        let jump = Action(InputAction::Jump as u32);
        let fire = Action(InputAction::Fire as u32);
        let mut r = Rebind::default();
        // Fire takes Space from jump; jump then takes K.
        r.key(base, fire, Key::Space);
        let b = r.apply(base);
        assert!(b.keys.contains(&(Key::Space, fire)));
        assert!(
            !b.keys.iter().any(|k| k.1 == jump),
            "jump lost its only key"
        );
        assert!(!b.keys.contains(&(Key::J, fire)), "fire is on Space alone");
        r.key(base, jump, Key::K);
        r.pad(base, jump, PadButton::East);
        let b = r.apply(base);
        assert!(b.keys.contains(&(Key::K, jump)) && b.pads.contains(&(PadButton::East, jump)));
        assert!(!b.pads.contains(&(PadButton::South, jump)));
        // The touches and the move vector stay.
        assert_eq!(
            (b.touches.clone(), b.move_axes),
            (base.touches.clone(), base.move_axes)
        );
        let text = r.to_text(&schema.actions);
        assert_eq!(Rebind::from_text(&text, &schema.actions).apply(base), b);
        // Names the build lacks are skipped.
        let text = format!(
            "key glide Q\nkey {} Nope K\n",
            schema.actions[jump.0 as usize]
        );
        let other = Rebind::from_text(&text, &schema.actions);
        assert_eq!(other.keys, [(jump, vec![Key::K])]);
    }
}
