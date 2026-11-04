//! Component types: a component is a named record of plain fields, each one
//! column of its tables. A field holds an `F32`, `F64`, `I64`, `Bool` or
//! [`EntityId`]; a value crosses the store as a run of [`Token`]s, one per
//! field in declaration order.

use alloc::string::String;
use alloc::vec::Vec;
use core::marker::PhantomData;

use crate::EntityId;

/// A component type of a store, in registration order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ComponentId(pub(crate) u32);

impl ComponentId {
    /// Its registration index.
    pub fn index(self) -> u32 {
        self.0
    }
}

/// What a field holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum FieldKind {
    F32,
    F64,
    I64,
    Bool,
    Entity,
}

impl FieldKind {
    pub(crate) fn from_u8(byte: u8) -> Option<FieldKind> {
        [
            FieldKind::F32,
            FieldKind::F64,
            FieldKind::I64,
            FieldKind::Bool,
            FieldKind::Entity,
        ]
        .get(usize::from(byte))
        .copied()
    }
}

/// One field's value.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Token {
    F32(f32),
    F64(f64),
    I64(i64),
    Bool(bool),
    Entity(EntityId),
}

impl Token {
    /// What it holds.
    pub fn kind(self) -> FieldKind {
        match self {
            Token::F32(_) => FieldKind::F32,
            Token::F64(_) => FieldKind::F64,
            Token::I64(_) => FieldKind::I64,
            Token::Bool(_) => FieldKind::Bool,
            Token::Entity(_) => FieldKind::Entity,
        }
    }
}

/// A component type: its name and its fields, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComponentInfo {
    pub name: String,
    pub fields: Vec<(String, FieldKind)>,
}

impl ComponentInfo {
    /// Whether `tokens` is a value of it: one token per field, of its kind.
    pub fn accepts(&self, tokens: &[Token]) -> bool {
        tokens.len() == self.fields.len()
            && tokens
                .iter()
                .zip(&self.fields)
                .all(|(t, (_, kind))| t.kind() == *kind)
    }
}

/// A field of a component, typed: what reads and writes one column.
#[derive(Debug)]
pub struct Field<T> {
    pub(crate) component: ComponentId,
    pub(crate) index: u16,
    ty: PhantomData<fn() -> T>,
}

impl<T> Clone for Field<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for Field<T> {}

impl<T> PartialEq for Field<T> {
    fn eq(&self, other: &Self) -> bool {
        self.component == other.component && self.index == other.index
    }
}

impl<T> Field<T> {
    pub(crate) fn new(component: ComponentId, index: u16) -> Field<T> {
        Field {
            component,
            index,
            ty: PhantomData,
        }
    }

    /// The component it is a field of.
    pub fn component(self) -> ComponentId {
        self.component
    }

    /// Its place among the component's fields.
    pub fn index(self) -> u16 {
        self.index
    }
}

/// A Rust type a field holds.
pub trait FieldType: Copy + PartialEq + 'static {
    const KIND: FieldKind;
    fn token(self) -> Token;
    fn from_token(token: Token) -> Option<Self>;
}

macro_rules! field_type {
    ($ty:ty, $variant:ident) => {
        impl FieldType for $ty {
            const KIND: FieldKind = FieldKind::$variant;
            fn token(self) -> Token {
                Token::$variant(self)
            }
            fn from_token(token: Token) -> Option<Self> {
                match token {
                    Token::$variant(v) => Some(v),
                    _ => None,
                }
            }
        }
    };
}

field_type!(f32, F32);
field_type!(f64, F64);
field_type!(i64, I64);
field_type!(bool, Bool);
field_type!(EntityId, Entity);

/// A component declared in Rust: its name, its fields and how its value
/// writes as tokens.
pub trait Component: Sized {
    const NAME: &'static str;
    const FIELDS: &'static [(&'static str, FieldKind)];

    /// Appends its tokens, one per field in order.
    fn write(&self, out: &mut Vec<Token>);

    /// The value of `tokens`, as [`write`](Self::write) wrote them.
    fn read(tokens: &[Token]) -> Option<Self>;
}
