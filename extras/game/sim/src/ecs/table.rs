//! An archetype table: the entities holding exactly one set of components,
//! one column per field of each, a row per entity, and per component the
//! tick each row's value last changed.

use alloc::vec::Vec;

use viso_behavior::codec::{canonical_f32_bits, malformed, read_list, read_u32_varint, write_list};
use viso_ende::{DecodeError, Decoder, Encoder};

use super::component::{ComponentId, FieldKind, FieldType, Token};
use crate::EntityId;

/// One field's values, a row each.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Column {
    F32(Vec<f32>),
    F64(Vec<f64>),
    I64(Vec<i64>),
    Bool(Vec<bool>),
    Entity(Vec<EntityId>),
}

macro_rules! each_column {
    ($column:expr, $v:ident => $body:expr) => {
        match $column {
            Column::F32($v) => $body,
            Column::F64($v) => $body,
            Column::I64($v) => $body,
            Column::Bool($v) => $body,
            Column::Entity($v) => $body,
        }
    };
}

impl Column {
    pub(crate) fn new(kind: FieldKind) -> Column {
        match kind {
            FieldKind::F32 => Column::F32(Vec::new()),
            FieldKind::F64 => Column::F64(Vec::new()),
            FieldKind::I64 => Column::I64(Vec::new()),
            FieldKind::Bool => Column::Bool(Vec::new()),
            FieldKind::Entity => Column::Entity(Vec::new()),
        }
    }

    pub(crate) fn kind(&self) -> FieldKind {
        match self {
            Column::F32(_) => FieldKind::F32,
            Column::F64(_) => FieldKind::F64,
            Column::I64(_) => FieldKind::I64,
            Column::Bool(_) => FieldKind::Bool,
            Column::Entity(_) => FieldKind::Entity,
        }
    }

    pub(crate) fn len(&self) -> usize {
        each_column!(self, v => v.len())
    }

    /// Appends `token`, of the column's kind.
    pub(crate) fn push(&mut self, token: Token) {
        match (self, token) {
            (Column::F32(v), Token::F32(t)) => v.push(t),
            (Column::F64(v), Token::F64(t)) => v.push(t),
            (Column::I64(v), Token::I64(t)) => v.push(t),
            (Column::Bool(v), Token::Bool(t)) => v.push(t),
            (Column::Entity(v), Token::Entity(t)) => v.push(t),
            (column, token) => {
                unreachable!("a {:?} token in a {:?} column", token.kind(), column.kind())
            }
        }
    }

    pub(crate) fn get(&self, row: usize) -> Token {
        match self {
            Column::F32(v) => Token::F32(v[row]),
            Column::F64(v) => Token::F64(v[row]),
            Column::I64(v) => Token::I64(v[row]),
            Column::Bool(v) => Token::Bool(v[row]),
            Column::Entity(v) => Token::Entity(v[row]),
        }
    }

    /// Sets `row` to `token`, of the column's kind; whether it changed.
    pub(crate) fn set(&mut self, row: usize, token: Token) -> bool {
        fn put<T: PartialEq>(slot: &mut T, value: T) -> bool {
            let changed = *slot != value;
            *slot = value;
            changed
        }
        match (self, token) {
            (Column::F32(v), Token::F32(t)) => put(&mut v[row], t),
            (Column::F64(v), Token::F64(t)) => put(&mut v[row], t),
            (Column::I64(v), Token::I64(t)) => put(&mut v[row], t),
            (Column::Bool(v), Token::Bool(t)) => put(&mut v[row], t),
            (Column::Entity(v), Token::Entity(t)) => put(&mut v[row], t),
            (column, token) => {
                unreachable!("a {:?} token in a {:?} column", token.kind(), column.kind())
            }
        }
    }

    pub(crate) fn swap_remove(&mut self, row: usize) {
        each_column!(self, v => {
            v.swap_remove(row);
        })
    }

    pub(crate) fn typed<T: FieldType>(&self) -> Option<&[T]> {
        let any: &dyn core::any::Any = match self {
            Column::F32(v) => v,
            Column::F64(v) => v,
            Column::I64(v) => v,
            Column::Bool(v) => v,
            Column::Entity(v) => v,
        };
        any.downcast_ref::<Vec<T>>().map(Vec::as_slice)
    }

    pub(crate) fn typed_mut<T: FieldType>(&mut self) -> Option<&mut [T]> {
        let any: &mut dyn core::any::Any = match self {
            Column::F32(v) => v,
            Column::F64(v) => v,
            Column::I64(v) => v,
            Column::Bool(v) => v,
            Column::Entity(v) => v,
        };
        any.downcast_mut::<Vec<T>>().map(Vec::as_mut_slice)
    }

    /// An empty column of its kind, which allocates nothing.
    pub(crate) fn empty_like(&self) -> Column {
        Column::new(self.kind())
    }

    fn encode(&self, enc: &mut Encoder) {
        enc.write_u8(self.kind() as u8);
        match self {
            Column::F32(v) => write_list(enc, v, |enc, &x| enc.write_u32(canonical_f32_bits(x))),
            Column::F64(v) => write_list(enc, v, |enc, &x| {
                let x = if x.is_nan() { f64::NAN } else { x };
                enc.write_u64(x.to_bits());
            }),
            Column::I64(v) => write_list(enc, v, |enc, &x| enc.write_u64(x as u64)),
            Column::Bool(v) => write_list(enc, v, |enc, &x| enc.write_bool(x)),
            Column::Entity(v) => write_list(enc, v, |enc, id| encode_entity(enc, *id)),
        }
    }

    fn decode(dec: &mut Decoder<'_>) -> Result<Column, DecodeError> {
        let kind = FieldKind::from_u8(dec.read_u8()?).ok_or_else(|| malformed(dec))?;
        Ok(match kind {
            FieldKind::F32 => Column::F32(read_list(dec, |d| Ok(f32::from_bits(d.read_u32()?)))?),
            FieldKind::F64 => Column::F64(read_list(dec, |d| Ok(f64::from_bits(d.read_u64()?)))?),
            FieldKind::I64 => Column::I64(read_list(dec, |d| Ok(d.read_u64()? as i64))?),
            FieldKind::Bool => Column::Bool(read_list(dec, |d| d.read_bool())?),
            FieldKind::Entity => Column::Entity(read_list(dec, decode_entity)?),
        })
    }
}

pub(crate) fn encode_entity(enc: &mut Encoder, id: EntityId) {
    enc.write_varint(u64::from(id.index()));
    enc.write_varint(u64::from(id.generation()));
}

pub(crate) fn decode_entity(dec: &mut Decoder<'_>) -> Result<EntityId, DecodeError> {
    Ok(EntityId::new(read_u32_varint(dec)?, read_u32_varint(dec)?))
}

/// The entities holding exactly `components`.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Table {
    /// Ascending.
    pub(crate) components: Vec<ComponentId>,
    /// Each component's first column, and the column count last.
    pub(crate) offsets: Vec<u32>,
    pub(crate) columns: Vec<Column>,
    /// Per component, the tick each row's value last changed.
    pub(crate) changed: Vec<Vec<u32>>,
    pub(crate) entities: Vec<EntityId>,
}

impl Table {
    /// An empty table of `components`, ascending, each with the field kinds
    /// `fields` gives.
    pub(crate) fn new(
        components: Vec<ComponentId>,
        fields: impl Fn(ComponentId) -> Vec<FieldKind>,
    ) -> Table {
        let mut offsets = Vec::with_capacity(components.len() + 1);
        let mut columns = Vec::new();
        for &c in &components {
            offsets.push(columns.len() as u32);
            columns.extend(fields(c).into_iter().map(Column::new));
        }
        offsets.push(columns.len() as u32);
        let changed = components.iter().map(|_| Vec::new()).collect();
        Table {
            components,
            offsets,
            columns,
            changed,
            entities: Vec::new(),
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.entities.len()
    }

    /// The place of `component` among the table's, if it holds it.
    pub(crate) fn find(&self, component: ComponentId) -> Option<usize> {
        self.components.binary_search(&component).ok()
    }

    /// The columns of the component at `at`.
    pub(crate) fn span(&self, at: usize) -> core::ops::Range<usize> {
        self.offsets[at] as usize..self.offsets[at + 1] as usize
    }

    /// Whether it holds every component of `with` and none of `without`.
    pub(crate) fn matches(&self, with: &[ComponentId], without: &[ComponentId]) -> bool {
        with.iter().all(|&c| self.find(c).is_some())
            && without.iter().all(|&c| self.find(c).is_none())
    }

    /// Removes `row`, the last row taking its place; the entity that moved
    /// into it, if any.
    pub(crate) fn swap_remove(&mut self, row: usize) -> Option<EntityId> {
        for column in &mut self.columns {
            column.swap_remove(row);
        }
        for changed in &mut self.changed {
            changed.swap_remove(row);
        }
        self.entities.swap_remove(row);
        self.entities.get(row).copied()
    }

    pub(crate) fn is_consistent(&self) -> bool {
        let n = self.len();
        self.components.windows(2).all(|w| w[0] < w[1])
            && self.offsets.len() == self.components.len() + 1
            && self.offsets.last().map(|&l| l as usize) == Some(self.columns.len())
            && self.changed.len() == self.components.len()
            && self.columns.iter().all(|c| c.len() == n)
            && self.changed.iter().all(|c| c.len() == n)
    }

    pub(crate) fn encode(&self, enc: &mut Encoder) {
        write_list(enc, &self.components, |enc, c| {
            enc.write_varint(u64::from(c.0))
        });
        write_list(enc, &self.offsets, |enc, &o| enc.write_varint(u64::from(o)));
        write_list(enc, &self.columns, |enc, c| c.encode(enc));
        write_list(enc, &self.changed, |enc, ticks| {
            write_list(enc, ticks, |enc, &t| enc.write_varint(u64::from(t)));
        });
        write_list(enc, &self.entities, |enc, &id| encode_entity(enc, id));
    }

    pub(crate) fn decode(dec: &mut Decoder<'_>) -> Result<Table, DecodeError> {
        Ok(Table {
            components: read_list(dec, |d| Ok(ComponentId(read_u32_varint(d)?)))?,
            offsets: read_list(dec, read_u32_varint)?,
            columns: read_list(dec, Column::decode)?,
            changed: read_list(dec, |d| read_list(d, read_u32_varint))?,
            entities: read_list(dec, decode_entity)?,
        })
    }
}
