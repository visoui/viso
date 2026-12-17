//! The native bridge: Rust functions and handle types the DSL calls through a
//! typed schema.
//!
//! A [`NativeLibrary`] is static Rust data: its functions ([`NativeFunction`])
//! and handle types ([`NativeType`]), each carrying the schema the compiler
//! checks calls against — the effect kind ([`NativeKind`]), the thread domain,
//! the required capabilities, the parameter and return types ([`SchemaTy`]),
//! determinism, realtime safety and budget cost — and the thunk the
//! interpreter calls. The [`native!`](crate::native!) macro derives a
//! function's parameter and return types from its Rust signature, so the schema
//! cannot drift from the code.
//!
//! A library may declare the scheduler traits a `system` implements
//! ([`NativeTrait`]), each a set of hooks the system defines as actions, and
//! the derives a unit-only `enum` may name in `@derive(..)`.
//!
//! A [`NativeType`] with variants is a schema enum: its values are variant
//! indices, written `Key::Space`, not handles. A [`NativeType::value`] is a
//! value type: plain data its natives build, such as a game `Cooldown`. A
//! [`SchemaTy::Ticks`] parameter takes a constant `Duration` the compiler
//! converts to whole fixed-step ticks. A function marked
//! [`constant`](NativeFunction::constant) is `@const`: the compiler may run it
//! while it evaluates a `const`.
//!
//! A library also declares the widgets a view instantiates ([`NativeWidget`]):
//! their properties, events and slots, and the retained node each lowers to.
//!
//! A [`Natives`] registry collects libraries; the compiler resolves native
//! paths against it and a module records each native it calls as a
//! [`NativeImport`](crate::NativeImport) (path and signature hash). Linking a
//! [`Vm`](crate::Vm) to a registry resolves every import once, so a call is an
//! index into the linked table, never a string lookup.
//!
//! A thunk receives a [`NativeCx`] (the host services) and the argument values,
//! and returns a value or a [`NativeError`]; an error or a Rust panic becomes a
//! [`FaultKind::NativeFailure`](crate::FaultKind::NativeFailure) fault.

mod key_chord;
mod registry;
#[cfg(feature = "std")]
pub mod schema;
mod standard;
mod timers;
mod value;
mod vector;
mod widget;
mod widgets;

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::string::ToString;
use core::any::{Any, TypeId};
use core::fmt;
use core::future::Future;
use core::pin::Pin;

use crate::kernel::KernelCode;
use crate::value::Value;

pub use registry::{
    NativeEntry, NativeTraitEntry, NativeTypeEntry, NativeVariant, NativeWidgetEntry, Natives,
    SchemaConflict,
};
pub use standard::{
    Appearance, Clipboard, STANDARD, STANDARD_NAMES, Stopwatch, WindowMaterial, standard_name,
};

/// Each standard library by its Rust name ([`STANDARD_NAMES`]), for the code
/// a view compiles into to name only the libraries its module calls.
pub mod libraries {
    pub use super::standard::{APPEARANCE, CLIPBOARD, COLOR, MATH, TEXT, TIME};
    pub use super::widgets::WIDGETS;
    pub use crate::dialog::DIALOG;
    pub use crate::event::EVENT;
    pub use crate::i18n::I18N;
    pub use crate::input::INPUT;
    pub use crate::nav::NAV;
    pub use crate::shell::SHELL;
    pub use crate::url::URL;
}
pub use key_chord::{ChordKey, KeyChord};
pub use timers::Timers;
#[cfg(feature = "std")]
pub use timers::sleep;
pub use value::{
    Applied, Generic, ImageRef, KernelFn, LookRef, ModelRef, NativeData, NativeHandle,
    NativeObject, NativeValue, Obj, PackedColor, SoundRef, Ticks, TypeArg, TypeKey, TypeKeys,
};
pub use vector::{
    QUAT_PATH, Quat, VEC2_PATH, VEC3_PATH, VEC4_PATH, Vec2, Vec3, Vec4, axis_angle, compose, rotate,
};
pub use widget::{
    FlexAxis, MigratableState, NativeWidget, PropertyGroup, SlotCardinality, WidgetEvent,
    WidgetNode, WidgetProperty, WidgetSlot,
};
pub use widgets::COMPONENT;

/// A native function's effect kind, which fixes the contexts that may call it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NativeKind {
    /// A read-only function, callable from pure contexts when it is
    /// deterministic.
    Fn,
    /// A synchronous side effect, callable from action contexts.
    Action,
    /// An asynchronous, cancellable side effect, callable from tasks.
    Task,
}

impl NativeKind {
    /// Its keyword.
    pub fn keyword(self) -> &'static str {
        match self {
            NativeKind::Fn => "fn",
            NativeKind::Action => "action",
            NativeKind::Task => "task",
        }
    }
}

/// Where a native function runs and a native handle lives.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ThreadDomain {
    /// Any thread, the caller's.
    Any,
    /// The UI thread.
    Ui,
    /// A worker thread, off the UI thread.
    Worker,
}

impl ThreadDomain {
    /// Its schema name.
    pub fn name(self) -> &'static str {
        match self {
            ThreadDomain::Any => "any",
            ThreadDomain::Ui => "ui",
            ThreadDomain::Worker => "worker",
        }
    }
}

/// How reproducible a native's result and effects are, which fixes whether a
/// game's Simulation domain may call it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Determinism {
    /// It may differ between two runs: a wall clock, a random source, I/O.
    None,
    /// The same build on the same target reproduces it tick for tick: host
    /// floating-point functions such as `sin`.
    SameBinary,
    /// Every Tier-1 target reproduces it bit for bit.
    CrossPlatform,
}

impl Determinism {
    /// Its manifest name.
    pub fn name(self) -> &'static str {
        match self {
            Determinism::None => "none",
            Determinism::SameBinary => "same_binary",
            Determinism::CrossPlatform => "cross_platform",
        }
    }
}

/// Who may hold a native handle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Ownership {
    /// Reference-counted and freely stored: states, fields and return values
    /// may hold it.
    Shared,
    /// Valid only for the call that receives it: it may be a parameter or a
    /// local, but not stored in a state, input, event, record or constant, nor
    /// returned from a function or action.
    Borrowed,
}

impl Ownership {
    /// Its schema name.
    pub fn name(self) -> &'static str {
        match self {
            Ownership::Shared => "shared",
            Ownership::Borrowed => "borrowed",
        }
    }
}

/// A parameter or return type in a native schema.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SchemaTy {
    /// `()`.
    Unit,
    /// `Bool`.
    Bool,
    /// `I64`.
    I64,
    /// `I32`, an `Int` within its range.
    I32,
    /// `U32`, an `Int` within its range.
    U32,
    /// `U64`, an `Int` holding its bits.
    U64,
    /// `F32`.
    F32,
    /// `F64`.
    F64,
    /// A `Color`: an `Int` holding a packed color
    /// ([`LinearStraight::to_packed`](viso_math::LinearStraight::to_packed)).
    Color,
    /// A `Duration`, in seconds.
    Duration,
    /// A `Duration` the compiler converts to whole ticks of the game's fixed
    /// step, rounding up: the argument is a compile-time constant and the
    /// native receives an `I64` tick count. A parameter type only.
    Ticks,
    /// `String`.
    String,
    /// `List<T>`.
    List(&'static SchemaTy),
    /// `Option<T>`.
    Option(&'static SchemaTy),
    /// `Result<T, E>`: `Ok` and `Err` are the variants 0 and 1 of an
    /// aggregate holding the payload, as in `.vs`.
    Result(&'static SchemaTy, &'static SchemaTy),
    /// The native handle type at this path.
    Handle(&'static str),
    /// The native value type at this path ([`NativeType::value`]).
    Value(&'static str),
    /// The schema enum at this path: a unit variant's index, or a payload
    /// variant's fields tagged with it.
    Enum(&'static str),
    /// In a method of a generic handle type ([`NativeType::params`]), the
    /// receiver's type argument at this index: a `Navigator<Route>`'s
    /// `current()` returns a `Route`. The native sees the value untyped.
    Param(u8),
    /// An input action of the compiled package: a variant of the `InputAction`
    /// enum its `InputMap` maps, or of `viso::input::InputAction` when it
    /// declares none.
    Action,
    /// A value of the compiled package's enum deriving the [`NativeDerive`] of
    /// this name, or of the derive's fallback when the package derives none.
    Derived(&'static str),
    /// A tuple of these types: an aggregate of them in order.
    Tuple(&'static [SchemaTy]),
    /// The generic native handle type at this path ([`NativeType::params`])
    /// applied to these type arguments: what a generic function returns,
    /// such as a `Query<T>` for its `T`.
    Applied(&'static str, &'static [SchemaTy]),
    /// A closure of these parameter types and this result the compiler
    /// compiles to a column kernel ([`Kernel`](crate::kernel::Kernel)): a
    /// closure literal whose body is a pure expression over its row, else
    /// `E2201`. The native gets the closure value; its chunk's kernel is
    /// [`Module::kernel`](crate::Module::kernel). A parameter type only.
    Kernel(&'static [SchemaTy], &'static SchemaTy),
    /// In a generic function ([`NativeFunction::generic`]), its type
    /// parameter at this index: the compiler infers it at each call from
    /// `::<..>`, the expected type or the arguments. The native sees the value
    /// untyped.
    Generic(u8),
    /// The key of the type the generic parameter at this index is at a call:
    /// its index among the package's types deriving the parameter's bound, in
    /// [`Module::derived`](crate::Module) order. A parameter type only, which
    /// the compiler fills: the call does not write it.
    TypeKey(u8),
    /// Any enum of the compiled package whose variants carry nothing: its
    /// value is the variant's index. A record derive's field type only
    /// ([`NativeDerive::record`]), so a component may hold a state machine's
    /// state.
    UnitEnum,
    /// A glTF model asset: the prelude `ModelAsset` that `asset("….glb")`
    /// makes, an aggregate of its resource id ([`ModelRef`]).
    ModelAsset,
    /// A raster image asset: the prelude `ImageAsset` that `asset("….png")`
    /// makes, an aggregate of its resource id ([`ImageRef`]).
    ImageAsset,
    /// A sound asset: the prelude `SoundAsset` that `asset("….wav")` makes,
    /// an aggregate of its resource id ([`SoundRef`]).
    SoundAsset,
    /// A colour table asset: the prelude `LookAsset` that `asset("….cube")`
    /// makes, an aggregate of its resource id ([`LookRef`]).
    LookAsset,
    /// The prelude record of this name, such as `KeyChord` ([`KeyChord`]):
    /// an aggregate of its fields in declaration order.
    Prelude(&'static str),
}

impl fmt::Display for SchemaTy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SchemaTy::Unit => f.write_str("()"),
            SchemaTy::Bool => f.write_str("Bool"),
            SchemaTy::I64 => f.write_str("I64"),
            SchemaTy::I32 => f.write_str("I32"),
            SchemaTy::U32 => f.write_str("U32"),
            SchemaTy::U64 => f.write_str("U64"),
            SchemaTy::F32 => f.write_str("F32"),
            SchemaTy::F64 => f.write_str("F64"),
            SchemaTy::Color => f.write_str("Color"),
            SchemaTy::Duration | SchemaTy::Ticks => f.write_str("Duration"),
            SchemaTy::String => f.write_str("String"),
            SchemaTy::List(t) => write!(f, "List<{t}>"),
            SchemaTy::Option(t) => write!(f, "Option<{t}>"),
            SchemaTy::Result(t, e) => write!(f, "Result<{t}, {e}>"),
            SchemaTy::Handle(path) | SchemaTy::Value(path) | SchemaTy::Enum(path) => {
                f.write_str(path.rsplit("::").next().unwrap_or(path))
            }
            SchemaTy::Param(i) => write!(f, "T{i}"),
            SchemaTy::Tuple(tys) => {
                f.write_str("(")?;
                for (i, t) in tys.iter().enumerate() {
                    if i > 0 {
                        f.write_str(", ")?;
                    }
                    write!(f, "{t}")?;
                }
                f.write_str(")")
            }
            SchemaTy::Applied(path, args) => {
                f.write_str(path.rsplit("::").next().unwrap_or(path))?;
                f.write_str("<")?;
                for (i, t) in args.iter().enumerate() {
                    if i > 0 {
                        f.write_str(", ")?;
                    }
                    write!(f, "{t}")?;
                }
                f.write_str(">")
            }
            SchemaTy::Kernel(params, ret) => {
                f.write_str("kernel Fn(")?;
                for (i, t) in params.iter().enumerate() {
                    if i > 0 {
                        f.write_str(", ")?;
                    }
                    write!(f, "{t}")?;
                }
                write!(f, ") -> {ret}")
            }
            SchemaTy::Generic(i) => write!(f, "G{i}"),
            SchemaTy::TypeKey(i) => write!(f, "TypeKey{i}"),
            SchemaTy::UnitEnum => f.write_str("a payload-free enum"),
            SchemaTy::ModelAsset => f.write_str("ModelAsset"),
            SchemaTy::SoundAsset => f.write_str("SoundAsset"),
            SchemaTy::ImageAsset => f.write_str("ImageAsset"),
            SchemaTy::LookAsset => f.write_str("LookAsset"),
            SchemaTy::Prelude(name) => f.write_str(name),
            SchemaTy::Action => f.write_str("Action"),
            SchemaTy::Derived(name) => f.write_str(name),
        }
    }
}

/// A native function parameter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Param {
    /// Its name.
    pub name: &'static str,
    /// Its type.
    pub ty: SchemaTy,
}

/// A generic native function's type parameter: its name in diagnostics and
/// the library derive a type argument must have.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TypeParam {
    /// Its name, such as `T`.
    pub name: &'static str,
    /// The [`NativeDerive`] its argument derives.
    pub bound: &'static str,
    /// Whether its argument may also be a tuple of up to [`MAX_SET`]
    /// distinct records deriving `bound` ([`TypeParam::set`]).
    pub tuple: bool,
}

/// The records a [`TypeParam::set`] argument holds at most.
pub const MAX_SET: usize = 8;

impl TypeParam {
    /// A parameter `name` whose argument derives `bound`.
    pub const fn new(name: &'static str, bound: &'static str) -> TypeParam {
        TypeParam {
            name,
            bound,
            tuple: false,
        }
    }

    /// A parameter `name` whose argument is a record deriving `bound` or a
    /// tuple of up to [`MAX_SET`] distinct ones. Its key
    /// ([`SchemaTy::TypeKey`]) is a [`TypeKeys`] of them in order.
    pub const fn set(name: &'static str, bound: &'static str) -> TypeParam {
        TypeParam {
            name,
            bound,
            tuple: true,
        }
    }
}

/// The Rust side of a native function: the host services and the argument
/// values, in parameter order and already checked against the schema types.
pub type Thunk = fn(&mut NativeCx<'_>, &[Value]) -> Result<Value, NativeError>;

/// The capabilities a preview of AI-generated code is granted by default;
/// network, filesystem, process and clipboard access need an explicit grant.
pub const PREVIEW_CAPABILITIES: &[&str] = &["asset.read.package", "gpu.draw.sandboxed", "ui.basic"];

/// The platforms a native may be limited to ([`NativeFunction::only_on`]):
/// a web target is `web` whether it draws to a canvas or the page's DOM.
pub const TARGET_PLATFORMS: &[&str] = &["macos", "windows", "linux", "ios", "android", "web"];

/// A native function or handle method.
///
/// A method's first parameter is its receiver when its type is the owning
/// handle type; such a method is called as `value.method(..)`, any other as
/// `Type::method(..)`.
#[derive(Clone, Copy)]
pub struct NativeFunction {
    /// Its name within its library or type.
    pub name: &'static str,
    /// Its effect kind.
    pub kind: NativeKind,
    /// Its parameters.
    pub params: &'static [Param],
    /// Its type parameters, which [`SchemaTy::Generic`] and
    /// [`SchemaTy::TypeKey`] name; empty unless it is generic.
    pub generics: &'static [TypeParam],
    /// Its return type.
    pub ret: SchemaTy,
    /// The capabilities a caller must be granted.
    pub capabilities: &'static [&'static str],
    /// The platforms it exists on, of [`TARGET_PLATFORMS`]; empty for every
    /// one.
    pub targets: &'static [&'static str],
    /// The thread it runs on.
    pub thread: ThreadDomain,
    /// Whether equal arguments always give an equal result with no observable
    /// effect.
    pub deterministic: bool,
    /// Whether it is deterministic and reaches nothing the systems share: a
    /// value in, a value out. Undeclared access is none only for a pure
    /// native (or a Presentation command); a deterministic one may still
    /// read the world.
    pub pure: bool,
    /// Whether it never allocates, blocks or takes a non-realtime lock.
    pub realtime_safe: bool,
    /// The instruction-budget units a call spends.
    pub cost: u32,
    /// Whether it is `@const`: deterministic, effect-free and evaluable while
    /// the compiler evaluates a `const`.
    pub constant: bool,
    /// Whether it is a property: a method without parameters besides its
    /// receiver, read as `value.name` rather than called.
    pub property: bool,
    /// How reproducible it is.
    pub determinism: Determinism,
    /// Whether it belongs to the Presentation layer: particles, sound, camera
    /// shake, debug draw. Called from a game's Simulation domain it is a
    /// deferred command, delivered once per tick.
    pub presentation: bool,
    /// Whether it is a debug draw command, removed from release builds.
    pub debug_draw: bool,
    /// Whether its result is fixed for the block a realtime hook runs on, so
    /// a realtime loop may be bounded by it.
    pub realtime_bound: bool,
    /// Whether only the compiler calls it: source names it nowhere, and
    /// lookups by source path or method name do not find it.
    pub internal: bool,
    /// What a call reaches of the world the systems of a game share.
    pub access: NativeAccess,
    /// The Rust implementation.
    pub call: Thunk,
}

impl NativeFunction {
    /// A function on the UI thread without capabilities, costing one
    /// instruction.
    pub const fn new(
        name: &'static str,
        kind: NativeKind,
        params: &'static [Param],
        ret: SchemaTy,
        call: Thunk,
    ) -> NativeFunction {
        NativeFunction {
            name,
            kind,
            params,
            generics: &[],
            ret,
            capabilities: &[],
            targets: &[],
            thread: ThreadDomain::Ui,
            deterministic: false,
            pure: false,
            realtime_safe: false,
            cost: 1,
            constant: false,
            property: false,
            determinism: Determinism::None,
            presentation: false,
            debug_draw: false,
            realtime_bound: false,
            internal: false,
            access: NativeAccess::Undeclared,
            call,
        }
    }

    /// Makes it generic over `params`: each call names a type of the
    /// compiled package deriving the parameter's bound.
    pub const fn generic(mut self, params: &'static [TypeParam]) -> NativeFunction {
        self.generics = params;
        self
    }

    /// The parameters a call writes: all but the [`SchemaTy::TypeKey`] ones,
    /// which the compiler fills.
    pub fn written_params(&self) -> impl Iterator<Item = &'static Param> + use<> {
        self.params
            .iter()
            .filter(|p| !matches!(p.ty, SchemaTy::TypeKey(_)))
    }

    /// Requires `capabilities` of its callers.
    pub const fn requires(mut self, capabilities: &'static [&'static str]) -> NativeFunction {
        self.capabilities = capabilities;
        self
    }

    /// Makes it exist only on `targets`, of [`TARGET_PLATFORMS`]: a call
    /// compiled for another is an error.
    pub const fn only_on(mut self, targets: &'static [&'static str]) -> NativeFunction {
        self.targets = targets;
        self
    }

    /// Whether it exists on `platform`.
    pub fn exists_on(&self, platform: &str) -> bool {
        self.targets.is_empty() || self.targets.contains(&platform)
    }

    /// Runs it on `thread`.
    pub const fn on(mut self, thread: ThreadDomain) -> NativeFunction {
        self.thread = thread;
        self
    }

    /// Marks it deterministic, and so callable from any thread and
    /// reproducible on every target.
    pub const fn deterministic(mut self) -> NativeFunction {
        self.deterministic = true;
        self.thread = ThreadDomain::Any;
        self.determinism = Determinism::CrossPlatform;
        self
    }

    /// Marks it pure: deterministic and reaching nothing the systems share
    /// unless it declares otherwise, so a system calling it runs beside
    /// others.
    pub const fn pure(self) -> NativeFunction {
        let mut f = self.deterministic();
        f.pure = true;
        f
    }

    /// Declares how reproducible it is.
    pub const fn reproducible(mut self, determinism: Determinism) -> NativeFunction {
        self.determinism = determinism;
        self
    }

    /// Makes it a Presentation command: it returns `()`.
    pub const fn presentation(mut self) -> NativeFunction {
        self.presentation = true;
        self
    }

    /// Makes it a debug draw command, a Presentation command removed from
    /// release builds.
    pub const fn debug_draw(mut self) -> NativeFunction {
        self.presentation = true;
        self.debug_draw = true;
        self
    }

    /// Marks it realtime-safe.
    pub const fn realtime_safe(mut self) -> NativeFunction {
        self.realtime_safe = true;
        self
    }

    /// Marks its result fixed for the block a realtime hook runs on: a
    /// realtime loop may be bounded by it.
    pub const fn realtime_bound(mut self) -> NativeFunction {
        self.realtime_bound = true;
        self
    }

    /// Makes a call read the records of the types its type parameter `param`
    /// names.
    pub const fn reads(mut self, param: u8) -> NativeFunction {
        self.access = NativeAccess::Reads(param);
        self
    }

    /// Makes a call write the records of the types its type parameter
    /// `param` names, reading them too.
    pub const fn writes(mut self, param: u8) -> NativeFunction {
        self.access = NativeAccess::Writes(param);
        self
    }

    /// Makes a call reach anything the systems share: a system calling it
    /// runs alone.
    pub const fn reaches_all(mut self) -> NativeFunction {
        self.access = NativeAccess::All;
        self
    }

    /// Makes it reach nothing the systems share: a read of the caller's
    /// own state or a frame's fixed inputs, or a command delivered in system
    /// order. Only a native that says so, is [`pure`](Self::pure) or is a
    /// Presentation command runs beside other systems.
    pub const fn reaches_none(mut self) -> NativeFunction {
        self.access = NativeAccess::None;
        self
    }

    /// Makes it callable only by the compiler ([`NativeFunction::internal`]).
    pub const fn internal(mut self) -> NativeFunction {
        self.internal = true;
        self
    }

    /// Marks it `@const`, and so pure.
    pub const fn constant(self) -> NativeFunction {
        let mut f = self.pure();
        f.constant = true;
        f
    }

    /// Makes it a property, read as `value.name`.
    pub const fn property(mut self) -> NativeFunction {
        self.property = true;
        self
    }

    /// Makes a call spend `cost` instruction-budget units.
    pub const fn cost(mut self, cost: u32) -> NativeFunction {
        self.cost = cost;
        self
    }

    /// What a call reaches, its declaration resolved: one that declares
    /// nothing reaches nothing when it is [`pure`](Self::pure) or a
    /// Presentation command, and anything otherwise: deterministic alone
    /// says nothing of what it reads.
    pub const fn effective_access(&self) -> NativeAccess {
        match self.access {
            NativeAccess::Undeclared if self.pure || self.presentation => NativeAccess::None,
            NativeAccess::Undeclared => NativeAccess::All,
            access => access,
        }
    }

    /// A hash of its kind, parameter and return types and what a call
    /// reaches: a module compiled against one signature links only to the
    /// same signature, so a module whose systems run side by side never
    /// links a native that reaches more than it was compiled for.
    pub fn signature(&self) -> u64 {
        let mut h = Fnv::new();
        h.write(self.kind.keyword().as_bytes());
        for p in self.params {
            h.ty(&p.ty);
        }
        for g in self.generics {
            h.write(g.bound.as_bytes());
            h.write(b",");
        }
        h.write(b"->");
        h.ty(&self.ret);
        match self.effective_access() {
            NativeAccess::None => {}
            access => {
                h.write(b"@");
                h.write(access.spelling().as_bytes());
            }
        }
        h.finish()
    }
}

impl fmt::Debug for NativeFunction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "native {} {}(", self.kind.keyword(), self.name)?;
        for (i, p) in self.params.iter().enumerate() {
            if i > 0 {
                f.write_str(", ")?;
            }
            write!(f, "{}: {}", p.name, p.ty)?;
        }
        write!(f, ") -> {}", self.ret)
    }
}

/// What a variant of a schema enum carries: nothing, or fields by position
/// (`Message(i64)`) or by name (`Message { id: i64 }`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct VariantFields {
    /// Its fields, in order; a positional field is named by its index.
    pub fields: &'static [Param],
    /// Whether `.vs` names the fields (`Route::message { id: 5 }`) rather than
    /// passing them in order (`Route::message(5)`).
    pub named: bool,
}

impl VariantFields {
    /// A variant carrying nothing.
    pub const UNIT: VariantFields = VariantFields {
        fields: &[],
        named: false,
    };

    /// A variant of positional `fields`.
    pub const fn tuple(fields: &'static [Param]) -> VariantFields {
        VariantFields {
            fields,
            named: false,
        }
    }

    /// A variant of named `fields`.
    pub const fn record(fields: &'static [Param]) -> VariantFields {
        VariantFields {
            fields,
            named: true,
        }
    }

    /// Whether it carries nothing: its value is its index alone.
    pub const fn is_unit(&self) -> bool {
        self.fields.is_empty() && !self.named
    }
}

/// A native handle type, a schema enum when it has variants, or a native
/// value type.
#[derive(Debug, Clone, Copy)]
pub struct NativeType {
    /// Its name within its library.
    pub name: &'static str,
    /// Its variants, in index order; empty for a handle type.
    pub variants: &'static [&'static str],
    /// What each variant carries, index-parallel to `variants`; empty when
    /// every variant is a unit.
    pub payloads: &'static [VariantFields],
    /// A handle type's type parameters, which its methods name as
    /// [`SchemaTy::Param`]; empty for a type that takes none.
    pub params: &'static [&'static str],
    /// Who may hold a handle.
    pub ownership: Ownership,
    /// The thread its handles live and drop on.
    pub thread: ThreadDomain,
    /// Whether its values are plain data, an aggregate of numbers the
    /// interpreter copies and a snapshot captures, rather than handles.
    pub value: bool,
    /// A record's fields, in order: `.vs` reads `value.name` as a field of
    /// the aggregate, not a call. Empty for any other type.
    pub fields: &'static [Param],
    /// Its methods and associated functions.
    pub methods: &'static [NativeFunction],
    /// The method a `for` loop over a handle calls for the list it walks
    /// ([`NativeType::iterated_by`]), if any.
    pub iter: Option<&'static str>,
    /// How a `for` loop that only writes each row's own records runs as a
    /// column kernel ([`NativeType::looped_by`]), if it may.
    pub row_loop: Option<RowLoop>,
    /// The internal method opening a cursor over the rows a `for` loop walks
    /// ([`NativeType::cursored_by`]), if any.
    pub cursor: Option<&'static str>,
}

/// What a native call reaches of the world the systems of a game share, from
/// which the compiler tells each system's access set: systems whose sets
/// are disjoint may run side by side.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NativeAccess {
    /// Not declared: [`NativeFunction::effective_access`] resolves it,
    /// to anything unless the function is pure or a Presentation command.
    #[default]
    Undeclared,
    /// Nothing the systems share: a pure function, a value's or the caller's
    /// own state, a frame's fixed inputs, or a command delivered in system
    /// order.
    None,
    /// The records of the types its type parameter at this index names, by
    /// their keys, read.
    Reads(u8),
    /// Those records written, and read.
    Writes(u8),
    /// Anything: a system calling it runs alone.
    All,
}

impl NativeAccess {
    /// Its schema spelling: `none`, `reads:0`, `writes:0` or `all`;
    /// `undeclared` for none declared, which a schema leaves out.
    pub fn spelling(self) -> String {
        match self {
            NativeAccess::Undeclared => "undeclared".into(),
            NativeAccess::None => "none".into(),
            NativeAccess::Reads(p) => format!("reads:{p}"),
            NativeAccess::Writes(p) => format!("writes:{p}"),
            NativeAccess::All => "all".into(),
        }
    }

    /// The access [`spelling`](Self::spelling) spells.
    pub fn parse(text: &str) -> Option<NativeAccess> {
        Some(match text {
            "none" => NativeAccess::None,
            "all" => NativeAccess::All,
            _ => match text.split_once(':')? {
                ("reads", p) => NativeAccess::Reads(p.parse().ok()?),
                ("writes", p) => NativeAccess::Writes(p.parse().ok()?),
                _ => return None,
            },
        })
    }
}

/// A `for (id, row) in handle` loop whose body only computes and writes the
/// row's own records, each with `set(id, record)`, runs as the handle's
/// `update` method runs a kernel closure: each written record the value the
/// closure returns for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RowLoop {
    /// The handle's method taking the result's type keys and a kernel
    /// closure of the row.
    pub update: &'static str,
    /// The path of the native whose call `set(id, record)` writes a record
    /// of the row.
    pub set: &'static str,
}

impl NativeType {
    /// A shared UI-thread type.
    pub const fn new(name: &'static str, methods: &'static [NativeFunction]) -> NativeType {
        NativeType {
            name,
            variants: &[],
            payloads: &[],
            params: &[],
            ownership: Ownership::Shared,
            thread: ThreadDomain::Ui,
            value: false,
            fields: &[],
            methods,
            iter: None,
            row_loop: None,
            cursor: None,
        }
    }

    /// A native value type: its natives build and read plain data (an
    /// aggregate of `Int`s and `Float`s), which any thread may hold, values
    /// compare by content, and a game snapshot captures.
    pub const fn value(name: &'static str, methods: &'static [NativeFunction]) -> NativeType {
        NativeType {
            name,
            variants: &[],
            payloads: &[],
            params: &[],
            ownership: Ownership::Shared,
            thread: ThreadDomain::Any,
            value: true,
            fields: &[],
            methods,
            iter: None,
            row_loop: None,
            cursor: None,
        }
    }

    /// A record: a value type of `fields` its natives build and `.vs` reads,
    /// as `#[derive(NativeData)]` declares one.
    pub const fn record(
        name: &'static str,
        fields: &'static [Param],
        methods: &'static [NativeFunction],
    ) -> NativeType {
        NativeType {
            name,
            variants: &[],
            payloads: &[],
            params: &[],
            ownership: Ownership::Shared,
            thread: ThreadDomain::Any,
            value: true,
            fields,
            methods,
            iter: None,
            row_loop: None,
            cursor: None,
        }
    }

    /// The index of its field `name`.
    pub fn field(&self, name: &str) -> Option<usize> {
        self.fields.iter().position(|f| f.name == name)
    }

    /// A schema enum of unit `variants`, a plain value any thread may hold.
    pub const fn enumeration(name: &'static str, variants: &'static [&'static str]) -> NativeType {
        NativeType::enumeration_of(name, variants, &[])
    }

    /// A schema enum of `variants`, each carrying the fields `payloads` gives
    /// it at its index, as `#[derive(NativeData)]` declares one for a Rust
    /// enum. A unit variant's value is its index; a payload variant's is the
    /// aggregate of its fields, tagged with its index.
    pub const fn enumeration_of(
        name: &'static str,
        variants: &'static [&'static str],
        payloads: &'static [VariantFields],
    ) -> NativeType {
        NativeType {
            name,
            variants,
            payloads,
            params: &[],
            ownership: Ownership::Shared,
            thread: ThreadDomain::Any,
            value: false,
            fields: &[],
            methods: &[],
            iter: None,
            row_loop: None,
            cursor: None,
        }
    }

    /// Whether it is a schema enum.
    pub const fn is_enum(&self) -> bool {
        !self.variants.is_empty()
    }

    /// What its variant `index` carries: nothing past `payloads`.
    pub fn payload(&self, index: usize) -> VariantFields {
        self.payloads
            .get(index)
            .copied()
            .unwrap_or(VariantFields::UNIT)
    }

    /// Whether a game state may hold it: a schema enum or a value type, whose
    /// values a snapshot captures. A handle's object lives outside the
    /// interpreter and never does.
    pub const fn snapshots(&self) -> bool {
        self.value || self.is_enum()
    }

    /// Takes the type parameters `params`: `Navigator<R>` is
    /// `NativeType::new("Navigator", METHODS).generic(&["R"])`.
    pub const fn generic(mut self, params: &'static [&'static str]) -> NativeType {
        self.params = params;
        self
    }

    /// Makes `for x in handle` walk the list its method `method`, taking
    /// only the receiver, returns.
    pub const fn iterated_by(mut self, method: &'static str) -> NativeType {
        self.iter = Some(method);
        self
    }

    /// Makes a `for (id, row) in handle` loop whose body only writes the
    /// row's records with the native `set` run as its method `update` runs
    /// a kernel closure ([`RowLoop`]).
    pub const fn looped_by(mut self, update: &'static str, set: &'static str) -> NativeType {
        self.row_loop = Some(RowLoop { update, set });
        self
    }

    /// Makes a `for (id, row) in handle` loop that no kernel runs walk the
    /// rows through a cursor rather than a list of them: the internal method
    /// `method(codes: List<I64>)` opens a cursor handle whose internal method
    /// `next()` moves to the next row and returns one aggregate, reused: whether
    /// there is a row, its entity, then the value each code names. A `code`
    /// is `k | field << 8 | lane << 24` for a field of the row's `k`th record
    /// (`lane` `0` for the whole field, or one more than the index of the
    /// vector lane read), or `k | 0xff << 24` for the record whole.
    ///
    /// When the handle also has a row loop ([`looped_by`](Self::looped_by)),
    /// a call of its `set` in the loop's body, of a record of the row, calls
    /// the cursor's internal `set(key, receiver, id, k, record)`, or for a
    /// record literal of `n <= 8` fields `put{n}(key, receiver, id, k,
    /// fields..)`, its fields in declaration order: the cursor writes the row
    /// it is on when `id` is its entity, and as `set` does otherwise.
    pub const fn cursored_by(mut self, method: &'static str) -> NativeType {
        self.cursor = Some(method);
        self
    }

    /// Makes its handles borrowed.
    pub const fn borrowed(mut self) -> NativeType {
        self.ownership = Ownership::Borrowed;
        self
    }

    /// Lives on `thread`.
    pub const fn on(mut self, thread: ThreadDomain) -> NativeType {
        self.thread = thread;
        self
    }
}

/// The state layer a scheduler hook runs in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HookDomain {
    /// The fixed-step simulation: deterministic, snapshotted, replayed. It and
    /// every callable it reaches may not touch `@local` state or
    /// non-deterministic sources.
    Simulation,
    /// Per-frame presentation, which reads the simulation and owns `@local`
    /// state.
    Presentation,
    /// Presentation on the audio thread, under realtime rules: it and every
    /// callable it reaches may not allocate, start or await a task, load a
    /// resource, call a native that is not realtime-safe or loop without a
    /// static bound.
    Realtime,
}

/// A scheduler hook a [`NativeTrait`] declares: an `action` every implementing
/// `system` defines under this name with exactly these parameter types.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct NativeHook {
    /// The action's name.
    pub name: &'static str,
    /// Its parameters.
    pub params: &'static [Param],
    /// The layer it runs in.
    pub domain: HookDomain,
    /// Whether it builds the session's world: a change to it rebuilds the
    /// world rather than swapping code into the running one.
    pub starts: bool,
}

/// A trait a `system` implements to be driven by a scheduler: a set of hooks,
/// each bound to the system action of its name. The compiler knows no hook by
/// name; the scheduler that consumes the trait binds each hook's identity
/// ([`NativeId::of`] its full path) to a phase.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct NativeTrait {
    /// Its name within its library.
    pub name: &'static str,
    /// Its hooks.
    pub hooks: &'static [NativeHook],
}

/// What a view reads of the session its root runs, and asks of it: a
/// library driving a package's systems declares it, and a view reaches it
/// through a binding, as in `game.tick()` and `game.pause()`.
///
/// A package's systems run under the session that [`drives`](Self::drives)
/// a library whose hook traits they implement.
///
/// Through the binding a view calls each of [`reads`](Self::reads) and each
/// `@query fn` of the package's systems, all without arguments, and each of
/// [`actions`](Self::actions). The session's host keeps the values a view
/// reads current; an action is the library's function of that name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct NativeSession {
    /// The name a view reads it by.
    pub binding: &'static str,
    /// The values every session has, each its name and type.
    pub reads: &'static [Param],
    /// The actions a view asks of it: functions of the library, by name,
    /// taking no arguments.
    pub actions: &'static [&'static str],
    /// The libraries whose hook traits it drives, by path.
    pub drives: &'static [&'static str],
}

/// What the variants of an enum deriving a [`NativeDerive`] may carry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DerivePayload {
    /// No payload.
    Unit,
    /// Plain data: numbers, `Bool`s, `Char`s, unit variants, and records and
    /// tuples of them, at most this many tokens a value, counting each record,
    /// tuple and the variant itself. Such a value is copied as it is, without
    /// an allocation.
    Plain(u8),
}

/// A derive a library declares: a package's `enum` names it in its `@derive`,
/// held to its rules, and a [`SchemaTy::Derived`] of it is that enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct NativeDerive {
    /// The name `@derive` writes.
    pub name: &'static str,
    /// What the deriving enum's variants may carry.
    pub payload: DerivePayload,
    /// The most variants the deriving enum may have.
    pub max_variants: Option<u16>,
    /// Whether one enum of a package derives it at most, a second being
    /// `E2202`. Of a derive many enums may take, a [`SchemaTy::Derived`] is
    /// the package's first.
    pub single: bool,
    /// The schema enum a [`SchemaTy::Derived`] of it is in a package that
    /// derives none; `None` for `()`.
    pub fallback: Option<&'static str>,
    /// For a derive records take ([`record`](Self::record)), instead of
    /// enums: the types their fields may have. A
    /// [`Module::derived`](crate::Module) field names its type by its index
    /// here.
    pub fields: Option<&'static [SchemaTy]>,
}

impl NativeDerive {
    /// A derive `name` for enums of unit variants, any number of them, many
    /// enums a package, with no fallback.
    pub const fn unit(name: &'static str) -> NativeDerive {
        NativeDerive {
            name,
            payload: DerivePayload::Unit,
            max_variants: None,
            single: false,
            fallback: None,
            fields: None,
        }
    }

    /// A derive `name` for records, many of them a package, each field of
    /// one of the types `fields`.
    pub const fn record(name: &'static str, fields: &'static [SchemaTy]) -> NativeDerive {
        let mut d = NativeDerive::unit(name);
        d.fields = Some(fields);
        d
    }

    /// Whether records take it, rather than enums.
    pub const fn is_record(&self) -> bool {
        self.fields.is_some()
    }

    /// Lets its variants carry plain data of at most `tokens` tokens.
    pub const fn plain(mut self, tokens: u8) -> NativeDerive {
        self.payload = DerivePayload::Plain(tokens);
        self
    }

    /// Caps its enum at `variants` variants.
    pub const fn max_variants(mut self, variants: u16) -> NativeDerive {
        self.max_variants = Some(variants);
        self
    }

    /// Lets one enum of a package take it at most.
    pub const fn single(mut self) -> NativeDerive {
        self.single = true;
        self
    }

    /// Makes the schema enum at `path` its type in a package deriving none.
    pub const fn fallback(mut self, path: &'static str) -> NativeDerive {
        self.fallback = Some(path);
        self
    }
}

/// A versioned set of native functions, handle types, traits and widgets under
/// one module path.
#[derive(Debug, Clone, Copy)]
pub struct NativeLibrary {
    /// Its module path, such as `viso::text`.
    pub path: &'static str,
    /// Its schema version; a registry holds one version of a path.
    pub version: u32,
    /// Its functions.
    pub functions: &'static [NativeFunction],
    /// Its handle types.
    pub types: &'static [NativeType],
    /// Its scheduler traits.
    pub traits: &'static [NativeTrait],
    /// The derives it declares, which a package's `enum` names in its
    /// `@derive`.
    pub derives: &'static [NativeDerive],
    /// Its widgets, which a view names by their bare type name.
    pub widgets: &'static [NativeWidget],
    /// The session a view of a package whose systems it drives reads, if it
    /// has one.
    pub session: Option<NativeSession>,
}

/// A stable numeric identity of a native function, type, trait or trait hook:
/// a hash of its full path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NativeId(pub u64);

impl NativeId {
    /// The identity of the native at `path`.
    pub const fn of(path: &str) -> NativeId {
        let bytes = path.as_bytes();
        let mut h = FNV_OFFSET;
        let mut i = 0;
        while i < bytes.len() {
            h = (h ^ bytes[i] as u64).wrapping_mul(FNV_PRIME);
            i += 1;
        }
        NativeId(h)
    }
}

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0100_0000_01b3;

/// 64-bit FNV-1a.
struct Fnv(u64);

impl Fnv {
    fn new() -> Fnv {
        Fnv(FNV_OFFSET)
    }

    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = (self.0 ^ u64::from(b)).wrapping_mul(FNV_PRIME);
        }
    }

    fn ty(&mut self, ty: &SchemaTy) {
        self.write(ty.to_string().as_bytes());
        match ty {
            SchemaTy::Handle(path) | SchemaTy::Value(path) | SchemaTy::Enum(path) => {
                self.write(path.as_bytes());
            }
            SchemaTy::Ticks => self.write(b"ticks"),
            // A nested type's path counts as a parameter's does.
            SchemaTy::List(t) | SchemaTy::Option(t) => self.ty(t),
            SchemaTy::Result(t, e) => {
                self.ty(t);
                self.ty(e);
            }
            SchemaTy::Tuple(tys) => {
                for t in *tys {
                    self.ty(t);
                }
            }
            SchemaTy::Applied(path, args) => {
                self.write(path.as_bytes());
                for t in *args {
                    self.ty(t);
                }
            }
            SchemaTy::Kernel(params, ret) => {
                for t in *params {
                    self.ty(t);
                }
                self.ty(ret);
            }
            _ => {}
        }
        self.write(b",");
    }

    fn finish(&self) -> u64 {
        self.0
    }
}

/// Why a native function failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeError {
    /// A description.
    pub message: String,
}

impl NativeError {
    /// An error described by `message`.
    pub fn new(message: impl Into<String>) -> NativeError {
        NativeError {
            message: message.into(),
        }
    }
}

impl fmt::Display for NativeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl core::error::Error for NativeError {}

/// Host services by type: the clipboard, a clock, a platform bridge. The host
/// installs them on a [`Vm`](crate::Vm); natives look them up by type.
#[derive(Default)]
pub struct Services {
    map: BTreeMap<TypeId, Box<dyn Any>>,
}

impl Services {
    /// Installs `service`, replacing any of its type.
    pub fn insert<T: Any>(&mut self, service: T) {
        self.map.insert(TypeId::of::<T>(), Box::new(service));
    }

    /// The service of type `T`.
    pub fn get_mut<T: Any>(&mut self) -> Option<&mut T> {
        self.map.get_mut(&TypeId::of::<T>())?.downcast_mut()
    }

    /// Removes and returns the service of type `T`.
    pub fn remove<T: Any>(&mut self) -> Option<T> {
        self.map
            .remove(&TypeId::of::<T>())
            .and_then(|s| s.downcast().ok())
            .map(|s| *s)
    }
}

impl fmt::Debug for Services {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Services({})", self.map.len())
    }
}

/// The work a task native hands its caller: the task suspends until it
/// finishes and resumes with its value, or faults with its error. Dropping it
/// cancels the work.
pub type NativeFuture = Pin<Box<dyn Future<Output = Result<Value, NativeError>>>>;

/// What a native function sees of its host.
pub struct NativeCx<'a> {
    services: &'a mut Services,
    pending: Option<NativeFuture>,
    /// The caller's fuel left, and what the native spent of it.
    fuel: u64,
    spent: u64,
    exhausted: bool,
    kernels: &'static [(u32, KernelCode)],
}

impl<'a> NativeCx<'a> {
    /// A context over `services`, with no fuel limit.
    pub fn new(services: &'a mut Services) -> NativeCx<'a> {
        NativeCx::with_fuel(services, u64::MAX)
    }

    /// A context over `services` whose caller has `fuel` left.
    pub fn with_fuel(services: &'a mut Services, fuel: u64) -> NativeCx<'a> {
        NativeCx {
            services,
            pending: None,
            fuel,
            spent: 0,
            exhausted: false,
            kernels: &[],
        }
    }

    /// The context with the caller's column kernels compiled to Rust, by
    /// chunk, sorted.
    pub fn with_kernels(mut self, kernels: &'static [(u32, KernelCode)]) -> NativeCx<'a> {
        self.kernels = kernels;
        self
    }

    /// The caller's column kernel of closure chunk `chunk` compiled to Rust,
    /// if its code is installed.
    pub fn kernel_code(&self, chunk: u32) -> Option<KernelCode> {
        self.kernels
            .binary_search_by_key(&chunk, |&(c, _)| c)
            .ok()
            .map(|i| self.kernels[i].1)
    }

    /// Spends `units` of the caller's fuel, as a native doing work per item
    /// of its data charges it. When the fuel runs out this is `Err`, and the
    /// call faults on the budget whatever the native returns.
    pub fn spend(&mut self, units: u64) -> Result<(), NativeError> {
        match self.spent.checked_add(units).filter(|&s| s <= self.fuel) {
            Some(spent) => {
                self.spent = spent;
                Ok(())
            }
            None => {
                self.exhausted = true;
                Err(NativeError::new("the instruction budget ran out"))
            }
        }
    }

    /// The fuel spent, and whether the native ran out.
    pub fn fuel_spent(&self) -> (u64, bool) {
        (self.spent, self.exhausted)
    }

    /// Suspends the task calling this task native until `work` finishes; the
    /// call's value is then `work`'s, and what the native returns is ignored.
    pub fn suspend<T: NativeValue>(
        &mut self,
        work: impl Future<Output = Result<T, NativeError>> + 'static,
    ) {
        self.pending = Some(Box::pin(async move { work.await.map(T::into_value) }));
    }

    /// The work [`suspend`](Self::suspend) handed over, if any.
    pub fn take_pending(&mut self) -> Option<NativeFuture> {
        self.pending.take()
    }

    /// The host service of type `T`, or an error naming the missing service.
    pub fn service<T: Any>(&mut self) -> Result<&mut T, NativeError> {
        self.services.get_mut().ok_or_else(|| {
            NativeError::new(format!(
                "the host provides no `{}` service",
                core::any::type_name::<T>()
            ))
        })
    }
}

/// A [`NativeFunction`] from a Rust signature and body.
///
/// ```ignore
/// native!(fn "upper" |_cx, text: String| -> String { Ok(text.to_uppercase()) })
///     .pure()
/// ```
///
/// The kind is `fn`, `action` or `task`; the first closure parameter names the
/// [`NativeCx`]; every other parameter's type implements [`NativeValue`], as
/// does the return type; the body returns `Result<Ret, NativeError>`.
///
/// A task that waits is `async`: the body takes what it needs from the
/// [`NativeCx`] and returns the work, whose value the call has once it
/// finishes; dropping the work cancels it.
///
/// ```ignore
/// native!(task "profile" async |cx, id: i64| -> Result<Profile, String> {
///     let client = cx.service::<Client>()?.clone();
///     Ok(async move { Ok(fetch(&client, id).await) })
/// })
/// ```
#[macro_export]
macro_rules! native {
    (task $name:literal async |$cx:ident $(, $arg:ident : $ty:ty)* $(,)?| -> $ret:ty $body:block) => {{
        fn thunk(
            cx: &mut $crate::native::NativeCx<'_>,
            args: &[$crate::Value],
        ) -> ::core::result::Result<$crate::Value, $crate::native::NativeError> {
            #[allow(unused_variables, unused_mut)]
            let mut args = args.iter();
            $(
                let $arg = args
                    .next()
                    .and_then(<$ty as $crate::native::NativeValue>::from_value)
                    .ok_or_else(|| $crate::native::NativeError::new(concat!(
                        "argument `", stringify!($arg), "` does not match its schema type"
                    )))?;
            )*
            #[allow(unused_variables)]
            fn body(
                $cx: &mut $crate::native::NativeCx<'_>,
                $($arg: $ty),*
            ) -> ::core::result::Result<
                impl ::core::future::Future<
                    Output = ::core::result::Result<$ret, $crate::native::NativeError>,
                > + 'static,
                $crate::native::NativeError,
            > $body
            let work = body(cx, $($arg),*)?;
            cx.suspend(work);
            ::core::result::Result::Ok($crate::Value::Nil)
        }
        $crate::native::NativeFunction::new(
            $name,
            $crate::native::NativeKind::Task,
            &[$($crate::native::Param {
                name: stringify!($arg),
                ty: <$ty as $crate::native::NativeValue>::TY,
            }),*],
            <$ret as $crate::native::NativeValue>::TY,
            thunk,
        )
    }};
    ($kind:tt $name:literal |$cx:ident $(, $arg:ident : $ty:ty)* $(,)?| -> $ret:ty $body:block) => {{
        fn thunk(
            cx: &mut $crate::native::NativeCx<'_>,
            args: &[$crate::Value],
        ) -> ::core::result::Result<$crate::Value, $crate::native::NativeError> {
            #[allow(unused_variables, unused_mut)]
            let mut args = args.iter();
            $(
                let $arg = args
                    .next()
                    .and_then(<$ty as $crate::native::NativeValue>::from_value)
                    .ok_or_else(|| $crate::native::NativeError::new(concat!(
                        "argument `", stringify!($arg), "` does not match its schema type"
                    )))?;
            )*
            #[allow(unused_variables)]
            fn body(
                $cx: &mut $crate::native::NativeCx<'_>,
                $($arg: $ty),*
            ) -> ::core::result::Result<$ret, $crate::native::NativeError> $body
            body(cx, $($arg),*).map($crate::native::NativeValue::into_value)
        }
        $crate::native::NativeFunction::new(
            $name,
            $crate::native!(@kind $kind),
            &[$($crate::native::Param {
                name: stringify!($arg),
                ty: <$ty as $crate::native::NativeValue>::TY,
            }),*],
            <$ret as $crate::native::NativeValue>::TY,
            thunk,
        )
    }};
    (@kind fn) => { $crate::native::NativeKind::Fn };
    (@kind action) => { $crate::native::NativeKind::Action };
    (@kind task) => { $crate::native::NativeKind::Task };
}

#[cfg(test)]
mod tests;
