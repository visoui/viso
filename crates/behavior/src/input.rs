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
    /// An axis of the move vector: `move_x` is right, `move_z` forward.
    InputAxis = "viso::input::InputAxis" { MoveX = "move_x", MoveZ = "move_z" }
}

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
