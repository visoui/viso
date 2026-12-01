//! Conversions between Rust values and [`Value`]s at the native boundary, and
//! native handles.

use alloc::borrow::ToOwned;
use alloc::boxed::Box;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::any::Any;
use core::fmt;
use core::marker::PhantomData;
use core::ops::Deref;

use super::SchemaTy;
use crate::value::Value;

/// A Rust type a native parameter or return value may have: its schema type
/// and its conversions to and from the value representation.
pub trait NativeValue: Sized {
    /// Its schema type.
    const TY: SchemaTy;

    /// The Rust value of `value`, or `None` if it does not have this type.
    fn from_value(value: &Value) -> Option<Self>;

    /// The value of `self`.
    fn into_value(self) -> Value;
}

impl NativeValue for () {
    const TY: SchemaTy = SchemaTy::Unit;

    fn from_value(value: &Value) -> Option<()> {
        value.as_int().map(drop)
    }

    fn into_value(self) -> Value {
        Value::Int(0)
    }
}

impl NativeValue for bool {
    const TY: SchemaTy = SchemaTy::Bool;

    fn from_value(value: &Value) -> Option<bool> {
        value.as_int().map(|v| v != 0)
    }

    fn into_value(self) -> Value {
        Value::bool(self)
    }
}

impl NativeValue for i64 {
    const TY: SchemaTy = SchemaTy::I64;

    fn from_value(value: &Value) -> Option<i64> {
        value.as_int()
    }

    fn into_value(self) -> Value {
        Value::Int(self)
    }
}

/// An `F32` holds a value exactly representable as `f32`.
impl NativeValue for f32 {
    const TY: SchemaTy = SchemaTy::F32;

    fn from_value(value: &Value) -> Option<f32> {
        value.as_float().map(|v| v as f32)
    }

    fn into_value(self) -> Value {
        Value::Float(f64::from(self))
    }
}

/// A `Duration`: finite and never negative.
impl NativeValue for core::time::Duration {
    const TY: SchemaTy = SchemaTy::Duration;

    fn from_value(value: &Value) -> Option<core::time::Duration> {
        value
            .as_float()
            .and_then(|seconds| core::time::Duration::try_from_secs_f64(seconds).ok())
    }

    fn into_value(self) -> Value {
        Value::Float(self.as_secs_f64())
    }
}

/// A `Color`, packed as `.vs` values carry it
/// ([`LinearStraight::to_packed`](viso_math::LinearStraight::to_packed)).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PackedColor(pub i64);

impl PackedColor {
    /// The packed `color`.
    pub fn of(color: viso_math::LinearStraight) -> PackedColor {
        PackedColor(color.to_packed())
    }

    /// The color it holds.
    pub fn color(self) -> viso_math::LinearStraight {
        viso_math::LinearStraight::from_packed(self.0)
    }
}

impl NativeValue for PackedColor {
    const TY: SchemaTy = SchemaTy::Color;

    fn from_value(value: &Value) -> Option<PackedColor> {
        value.as_int().map(PackedColor)
    }

    fn into_value(self) -> Value {
        Value::Int(self.0)
    }
}

/// A whole number of fixed-step ticks the compiler converted a constant
/// `Duration` argument to ([`SchemaTy::Ticks`]); never negative.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Ticks(pub i64);

impl NativeValue for Ticks {
    const TY: SchemaTy = SchemaTy::Ticks;

    fn from_value(value: &Value) -> Option<Ticks> {
        value.as_int().filter(|&t| t >= 0).map(Ticks)
    }

    fn into_value(self) -> Value {
        Value::Int(self.0)
    }
}

/// An asset reference a native takes or returns: the resource id of the
/// file `asset("…")` named, its path's hash, as the prelude record of one
/// field holds it.
macro_rules! asset_ref {
    ($(#[$doc:meta])* $name:ident, $ty:ident) => {
        $(#[$doc])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(pub u64);

        impl NativeValue for $name {
            const TY: SchemaTy = SchemaTy::$ty;

            fn from_value(value: &Value) -> Option<$name> {
                let Value::Agg(asset) = value else {
                    return None;
                };
                match &asset.fields[..] {
                    [Value::Int(id)] => Some($name(id.cast_unsigned())),
                    _ => None,
                }
            }

            fn into_value(self) -> Value {
                Value::Agg(crate::Agg::new(
                    0,
                    alloc::vec![Value::Int(self.0.cast_signed())].into(),
                ))
            }
        }
    };
}

asset_ref!(
    /// A glTF model asset ([`SchemaTy::ModelAsset`]), from `asset("….glb")`.
    ModelRef,
    ModelAsset
);
asset_ref!(
    /// A sound asset ([`SchemaTy::SoundAsset`]), from `asset("….wav")`.
    SoundRef,
    SoundAsset
);
asset_ref!(
    /// A colour table asset ([`SchemaTy::LookAsset`]), from
    /// `asset("….cube")`.
    LookRef,
    LookAsset
);
asset_ref!(
    /// A raster image asset ([`SchemaTy::ImageAsset`]), from
    /// `asset("….png")`.
    ImageRef,
    ImageAsset
);

/// A value of a generic native's type parameter `I` ([`SchemaTy::Generic`]),
/// untyped: the compiler checked it against the call's type argument.
#[derive(Debug, Clone)]
pub struct Generic<const I: u8>(pub Value);

impl<const I: u8> NativeValue for Generic<I> {
    const TY: SchemaTy = SchemaTy::Generic(I);

    fn from_value(value: &Value) -> Option<Generic<I>> {
        Some(Generic(value.clone()))
    }

    fn into_value(self) -> Value {
        self.0
    }
}

/// The key of a generic native's type argument `I` ([`SchemaTy::TypeKey`]):
/// its index among the package's types deriving the parameter's bound.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TypeKey<const I: u8>(pub usize);

impl<const I: u8> NativeValue for TypeKey<I> {
    const TY: SchemaTy = SchemaTy::TypeKey(I);

    fn from_value(value: &Value) -> Option<TypeKey<I>> {
        value
            .as_int()
            .and_then(|k| usize::try_from(k).ok())
            .map(TypeKey)
    }

    fn into_value(self) -> Value {
        Value::Int(i64::try_from(self.0).unwrap_or(i64::MAX))
    }
}

/// The keys of a set type argument's records ([`TypeParam::set`]), in the
/// argument's order: a record is a set of one. Packed in one integer, a byte
/// per record holding its key plus one, the first in the low byte, so a key
/// is below [`TypeKeys::LIMIT`].
///
/// [`TypeParam::set`]: super::TypeParam::set
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TypeKeys<const I: u8>(pub u64);

impl<const I: u8> TypeKeys<I> {
    /// The keys a set reaches: one byte each, `0` ending the set.
    pub const LIMIT: usize = 255;

    /// The packed keys of `keys`, or `None` if one is not below
    /// [`LIMIT`](Self::LIMIT) or there are more than
    /// [`MAX_SET`](super::MAX_SET).
    pub fn pack(keys: &[usize]) -> Option<u64> {
        if keys.len() > super::MAX_SET {
            return None;
        }
        let mut bits = 0u64;
        for (i, &k) in keys.iter().enumerate() {
            if k >= Self::LIMIT {
                return None;
            }
            bits |= (k as u64 + 1) << (8 * i);
        }
        Some(bits)
    }

    /// The keys, in order.
    pub fn keys(self) -> impl Iterator<Item = usize> {
        (0..super::MAX_SET)
            .map(move |i| ((self.0 >> (8 * i)) & 0xff) as usize)
            .take_while(|&b| b != 0)
            .map(|b| b - 1)
    }
}

impl<const I: u8> NativeValue for TypeKeys<I> {
    const TY: SchemaTy = SchemaTy::TypeKey(I);

    fn from_value(value: &Value) -> Option<TypeKeys<I>> {
        value.as_int().map(|k| TypeKeys(k as u64))
    }

    fn into_value(self) -> Value {
        Value::Int(self.0 as i64)
    }
}

/// A value of the receiver's type argument `I` in a method of a generic
/// handle type ([`SchemaTy::Param`]), untyped.
#[derive(Debug, Clone)]
pub struct TypeArg<const I: u8>(pub Value);

impl<const I: u8> NativeValue for TypeArg<I> {
    const TY: SchemaTy = SchemaTy::Param(I);

    fn from_value(value: &Value) -> Option<TypeArg<I>> {
        Some(TypeArg(value.clone()))
    }

    fn into_value(self) -> Value {
        self.0
    }
}

/// A handle of the generic type `T` applied to the type argument `A`
/// ([`SchemaTy::Applied`]): a `Query<T>` a generic function returns for its
/// `T` is an `Applied<Query, Generic<0>>`.
pub struct Applied<T: NativeObject, A: NativeValue>(pub Obj<T>, pub PhantomData<A>);

impl<T: NativeObject, A: NativeValue> Applied<T, A> {
    pub fn new(object: T) -> Applied<T, A> {
        Applied(Obj::new(object), PhantomData)
    }
}

impl<T: NativeObject, A: NativeValue> NativeValue for Applied<T, A> {
    const TY: SchemaTy = SchemaTy::Applied(T::PATH, &[A::TY]);

    fn from_value(value: &Value) -> Option<Applied<T, A>> {
        Obj::from_value(value).map(|o| Applied(o, PhantomData))
    }

    fn into_value(self) -> Value {
        self.0.into_value()
    }
}

/// A closure taking a `P` and returning an `R` that the compiler compiled to
/// a column kernel ([`SchemaTy::Kernel`]): the closure value, its captures
/// the kernel's.
#[derive(Debug, Clone)]
pub struct KernelFn<P: NativeValue, R: NativeValue>(pub Value, pub PhantomData<(P, R)>);

impl<P: NativeValue, R: NativeValue> NativeValue for KernelFn<P, R> {
    const TY: SchemaTy = SchemaTy::Kernel(&[P::TY], &R::TY);

    fn from_value(value: &Value) -> Option<KernelFn<P, R>> {
        matches!(value, Value::Closure(_)).then(|| KernelFn(value.clone(), PhantomData))
    }

    fn into_value(self) -> Value {
        self.0
    }
}

/// A pair is an aggregate of its two values, as a `.vs` tuple is.
impl<A: NativeValue, B: NativeValue> NativeValue for (A, B) {
    const TY: SchemaTy = SchemaTy::Tuple(&[A::TY, B::TY]);

    fn from_value(value: &Value) -> Option<(A, B)> {
        let Value::Agg(agg) = value else {
            return None;
        };
        match &agg.fields {
            [a, b] => Some((A::from_value(a)?, B::from_value(b)?)),
            _ => None,
        }
    }

    fn into_value(self) -> Value {
        Value::Agg(crate::Agg::new(
            0,
            crate::Fields::from([self.0.into_value(), self.1.into_value()]),
        ))
    }
}

impl NativeValue for f64 {
    const TY: SchemaTy = SchemaTy::F64;

    fn from_value(value: &Value) -> Option<f64> {
        value.as_float()
    }

    fn into_value(self) -> Value {
        Value::Float(self)
    }
}

impl NativeValue for String {
    const TY: SchemaTy = SchemaTy::String;

    fn from_value(value: &Value) -> Option<String> {
        value.as_str().map(str::to_owned)
    }

    fn into_value(self) -> Value {
        Value::Str(Rc::new(self.into()))
    }
}

impl<T: NativeValue> NativeValue for Vec<T> {
    const TY: SchemaTy = SchemaTy::List(&T::TY);

    fn from_value(value: &Value) -> Option<Vec<T>> {
        match value {
            Value::List(items) => items.iter().map(T::from_value).collect(),
            _ => None,
        }
    }

    fn into_value(self) -> Value {
        Value::List(Rc::new(self.into_iter().map(T::into_value).collect()))
    }
}

/// `None` is `Nil` and `Some(x)` is `x`, unless `x` is itself an `Option`:
/// then `Some(x)` is an aggregate of tag 1 holding `x`, so `Some(None)` is not
/// `None`.
impl<T: NativeValue> NativeValue for Option<T> {
    const TY: SchemaTy = SchemaTy::Option(&T::TY);

    fn from_value(value: &Value) -> Option<Option<T>> {
        if value.is_nil() {
            return Some(None);
        }
        if !matches!(T::TY, SchemaTy::Option(_)) {
            return T::from_value(value).map(Some);
        }
        match value {
            Value::Agg(agg) => match (agg.tag, &agg.fields[..]) {
                (1, [payload]) => T::from_value(payload).map(Some),
                _ => None,
            },
            _ => None,
        }
    }

    fn into_value(self) -> Value {
        let Some(payload) = self else {
            return Value::Nil;
        };
        let payload = payload.into_value();
        if matches!(T::TY, SchemaTy::Option(_)) {
            Value::Agg(crate::Agg::new(1, crate::Fields::from([payload])))
        } else {
            payload
        }
    }
}

/// `Ok(x)` and `Err(e)` are the variants 0 and 1 of an aggregate holding the
/// payload, the `Result` `.vs` matches.
impl<T: NativeValue, E: NativeValue> NativeValue for Result<T, E> {
    const TY: SchemaTy = SchemaTy::Result(&T::TY, &E::TY);

    fn from_value(value: &Value) -> Option<Result<T, E>> {
        let Value::Agg(agg) = value else {
            return None;
        };
        match (agg.tag, &agg.fields) {
            (0, [x]) => T::from_value(x).map(Ok),
            (1, [e]) => E::from_value(e).map(Err),
            _ => None,
        }
    }

    fn into_value(self) -> Value {
        let (tag, payload) = match self {
            Ok(x) => (0, x.into_value()),
            Err(e) => (1, e.into_value()),
        };
        Value::Agg(crate::Agg::new(tag, crate::Fields::from([payload])))
    }
}

/// A Rust struct `.vs` reads as a record: a native value type of named
/// fields, each a [`NativeValue`], its values an aggregate of them in order.
/// Or a Rust enum `.vs` builds and matches: a schema enum whose `FIELDS` are
/// empty, each variant its index or the aggregate of its fields.
/// `#[derive(NativeData)]` implements it with [`NativeValue`]; the type
/// enters its library's `types` as [`TYPE`](NativeData::TYPE), with methods
/// as `NativeType { methods: &METHODS, ..Profile::TYPE }`.
pub trait NativeData: NativeValue {
    /// Its full path, such as `api::Profile`.
    const PATH: &'static str;
    /// Its fields, in order.
    const FIELDS: &'static [super::Param];
    /// Its type in its library.
    const TYPE: super::NativeType;
}

/// A Rust type that native handles hold.
pub trait NativeObject: Any {
    /// The full path of its [`NativeType`](super::NativeType), such as
    /// `viso::time::Stopwatch`.
    const PATH: &'static str;
}

/// A native handle: a Rust object behind a DSL value, shared by reference and
/// compared by identity. It is created, used and dropped on the thread of the
/// interpreter holding it.
pub struct NativeHandle {
    path: &'static str,
    object: Box<dyn Any>,
}

impl NativeHandle {
    /// The full path of its type.
    pub fn path(&self) -> &'static str {
        self.path
    }

    /// The object, if it is a `T`.
    pub fn get<T: NativeObject>(&self) -> Option<&T> {
        self.object.downcast_ref()
    }
}

impl fmt::Debug for NativeHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "handle {}", self.path)
    }
}

/// A native parameter or return value holding a handle to a `T`.
pub struct Obj<T: NativeObject> {
    handle: Rc<NativeHandle>,
    object: PhantomData<T>,
}

impl<T: NativeObject> Obj<T> {
    /// A new handle to `object`.
    pub fn new(object: T) -> Obj<T> {
        Obj {
            handle: Rc::new(NativeHandle {
                path: T::PATH,
                object: Box::new(object),
            }),
            object: PhantomData,
        }
    }
}

impl<T: NativeObject> Clone for Obj<T> {
    fn clone(&self) -> Obj<T> {
        Obj {
            handle: Rc::clone(&self.handle),
            object: PhantomData,
        }
    }
}

impl<T: NativeObject> fmt::Debug for Obj<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&*self.handle, f)
    }
}

impl<T: NativeObject> Deref for Obj<T> {
    type Target = T;

    fn deref(&self) -> &T {
        // `from_value` and `new` only build an `Obj<T>` over a `T`.
        self.handle.get().expect("a handle of its own type")
    }
}

impl<T: NativeObject> NativeValue for Obj<T> {
    const TY: SchemaTy = SchemaTy::Handle(T::PATH);

    fn from_value(value: &Value) -> Option<Obj<T>> {
        match value {
            Value::Handle(handle) if handle.get::<T>().is_some() => Some(Obj {
                handle: Rc::clone(handle),
                object: PhantomData,
            }),
            _ => None,
        }
    }

    fn into_value(self) -> Value {
        Value::Handle(self.handle)
    }
}
