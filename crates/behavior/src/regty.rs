//! What a register holds over its whole chunk, as the compiler typed it.
//!
//! A [`Code`](crate::module::Code) may carry one [`RegTy`] per register beside
//! its bytecode. The interpreter never reads it; the verifier checks it against
//! what the instructions write, and the native lowering
//! ([`crate::aot::lower_module`]) uses it to keep registers in Rust locals of
//! their type instead of [`Value`]s.

use alloc::boxed::Box;

use crate::value::Value;

/// A register's type. Values keep the interpreter's representation: an
/// integer, a `Bool` and a payload-free enum are `Value::Int`, a float and
/// every dimensional scalar `Value::Float`, `None` is `Nil` and `Some(x)` is
/// the bare `x`, unless `x` is itself an `Option`: then an aggregate of tag 1
/// holding it, typed [`Dynamic`](RegTy::Dynamic).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub enum RegTy {
    /// Any value: what the compiler could not or did not type.
    #[default]
    Dynamic,
    /// A signed or unsigned integer (its 64-bit pattern), a `Char`, or an
    /// enum whose variants all have no payload (its tag).
    I64,
    /// An `F32`, `F64` or dimensional scalar.
    F64,
    /// A `Bool` (`0` or `1`).
    Bool,
    /// A `String`.
    Str,
    /// A record or tuple: its fields' types in declaration order.
    Record(Box<[RegTy]>),
    /// An enum with a payload variant: each variant's payload types; a
    /// payload-free variant is its tag.
    Enum(Box<[Box<[RegTy]>]>),
    /// `List<T>`.
    List(Box<RegTy>),
    /// `Map<K, V>`.
    Map(Box<RegTy>, Box<RegTy>),
    /// `Option<T>`, `T` not itself optional.
    Option(Box<RegTy>),
    /// A closure.
    Fn,
}

/// The shape of a value an instruction writes, as far as the instruction
/// alone fixes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Shape {
    Nil,
    Int,
    Float,
    Str,
    List,
    Agg,
    Fn,
}

impl Shape {
    /// The shape of `value`.
    pub(crate) fn of(value: &Value) -> Option<Shape> {
        Some(match value {
            Value::Nil => Shape::Nil,
            Value::Int(_) => Shape::Int,
            Value::Float(_) => Shape::Float,
            Value::Str(_) => Shape::Str,
            Value::List(_) => Shape::List,
            Value::Agg(_) => Shape::Agg,
            Value::Closure(_) => Shape::Fn,
            Value::Handle(_) => return None,
        })
    }
}

impl RegTy {
    /// Whether a register of this type can hold a value of `shape`.
    pub(crate) fn admits(&self, shape: Shape) -> bool {
        match self {
            RegTy::Dynamic => true,
            RegTy::I64 | RegTy::Bool => shape == Shape::Int,
            RegTy::F64 => shape == Shape::Float,
            RegTy::Str => shape == Shape::Str,
            RegTy::Record(_) => shape == Shape::Agg,
            RegTy::Enum(_) => matches!(shape, Shape::Agg | Shape::Int),
            RegTy::List(_) => shape == Shape::List,
            // A map's representation is the runtime's own.
            RegTy::Map(..) => !matches!(shape, Shape::Int | Shape::Float | Shape::Fn),
            RegTy::Option(inner) => shape == Shape::Nil || inner.admits(shape),
            RegTy::Fn => shape == Shape::Fn,
        }
    }

    /// The scalar a Rust local of this type holds, when it is one.
    pub fn scalar(&self) -> Option<ScalarTy> {
        match self {
            RegTy::I64 | RegTy::Bool => Some(ScalarTy::I64),
            RegTy::F64 => Some(ScalarTy::F64),
            _ => None,
        }
    }

    /// The scalar an `Option` of this type wraps, when it is `Option<T>` of
    /// a scalar `T`.
    pub fn optional_scalar(&self) -> Option<ScalarTy> {
        match self {
            RegTy::Option(inner) => inner.scalar(),
            _ => None,
        }
    }
}

/// Whether register `dst` of `code` may hold `value`: a register the
/// compiler typed as a scalar holds only that scalar. Both engines check it
/// where a value of a shape no instruction fixes lands in a register, and
/// fault [`Internal`](crate::FaultKind::Internal) when it does not.
#[cfg(feature = "interpreter")]
#[inline(always)]
pub(crate) fn admits(types: &[RegTy], dst: usize, value: &Value) -> bool {
    match types.get(dst) {
        None => true,
        Some(ty) => ty.scalar().is_none_or(|s| s.admits(value)),
    }
}

/// A scalar a register can live in as a Rust local.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ScalarTy {
    /// `i64`: integers, `Bool`s and payload-free enums.
    I64,
    /// `f64`.
    F64,
}

impl ScalarTy {
    /// Whether `value` is this scalar.
    #[inline(always)]
    pub fn admits(self, value: &Value) -> bool {
        matches!(
            (self, value),
            (ScalarTy::I64, Value::Int(_)) | (ScalarTy::F64, Value::Float(_))
        )
    }
}
