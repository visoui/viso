//! Component layouts: a component is a fixed-size record of plain fields,
//! stored as its `#[repr(C)]` bytes, one column per component. A Rust
//! component and a `.vs` record of the same name share one layout.

use alloc::boxed::Box;
use alloc::vec::Vec;

use viso_math::{Quat, Vec2, Vec3, Vec4};

use crate::EntityId;

/// What a field holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum FieldKind {
    Bool,
    I32,
    I64,
    U32,
    U64,
    F32,
    F64,
    Entity,
    Vec2,
    Vec3,
    Vec4,
    Quat,
    /// A unit enum's variant index.
    Enum,
    /// An asset handle.
    Asset,
}

impl FieldKind {
    /// Its size in bytes.
    pub const fn size(self) -> u32 {
        match self {
            FieldKind::Bool => 1,
            FieldKind::Enum => 2,
            FieldKind::I32 | FieldKind::U32 | FieldKind::F32 => 4,
            FieldKind::I64 | FieldKind::U64 | FieldKind::F64 | FieldKind::Asset => 8,
            FieldKind::Entity | FieldKind::Vec2 => 8,
            FieldKind::Vec3 => 12,
            FieldKind::Vec4 | FieldKind::Quat => 16,
        }
    }

    /// The kind `k as u8` is of.
    pub(crate) fn from_u8(k: u8) -> Option<FieldKind> {
        use FieldKind::*;
        [
            Bool, I32, I64, U32, U64, F32, F64, Entity, Vec2, Vec3, Vec4, Quat, Enum, Asset,
        ]
        .into_iter()
        .find(|&f| f as u8 == k)
    }

    /// Its alignment in bytes.
    pub const fn align(self) -> u32 {
        match self {
            FieldKind::Bool => 1,
            FieldKind::Enum => 2,
            FieldKind::I64 | FieldKind::U64 | FieldKind::F64 | FieldKind::Asset => 8,
            _ => 4,
        }
    }
}

/// A field of a layout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldDesc {
    pub name: Box<str>,
    pub kind: FieldKind,
    /// Its byte offset in the record.
    pub offset: u32,
}

/// A component's layout: its full name, fields, size and alignment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout {
    pub name: Box<str>,
    pub fields: Box<[FieldDesc]>,
    pub size: u32,
    pub align: u32,
    /// How its records hash, derived from the fields.
    pub(crate) plan: HashPlan,
}

/// How a layout's records become canonical bytes for hashing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum HashPlan {
    /// Its bytes are canonical: no padding, no float, little-endian.
    Raw,
    /// 4-byte lanes without padding, each float lane's mask all ones.
    Lanes(Box<[u32]>),
    /// Field by field.
    Fields,
}

impl HashPlan {
    fn of(fields: &[FieldDesc], size: u32) -> HashPlan {
        let covered: u32 = fields.iter().map(|f| f.kind.size()).sum();
        if !cfg!(target_endian = "little") || covered != size {
            return HashPlan::Fields;
        }
        let float = |k: FieldKind| {
            matches!(
                k,
                FieldKind::F32
                    | FieldKind::F64
                    | FieldKind::Vec2
                    | FieldKind::Vec3
                    | FieldKind::Vec4
                    | FieldKind::Quat
            )
        };
        if !fields.iter().any(|f| float(f.kind)) {
            return HashPlan::Raw;
        }
        let mut mask = Vec::with_capacity(size as usize / 4);
        for f in fields {
            if matches!(
                f.kind,
                FieldKind::Bool
                    | FieldKind::Enum
                    | FieldKind::I64
                    | FieldKind::U64
                    | FieldKind::F64
            ) {
                return HashPlan::Fields;
            }
            let m = if float(f.kind) { u32::MAX } else { 0 };
            mask.extend((0..f.kind.size() / 4).map(|_| m));
        }
        HashPlan::Lanes(mask.into())
    }
}

impl Layout {
    /// Whether a field is an `EntityId`.
    pub fn has_entities(&self) -> bool {
        self.fields.iter().any(|f| f.kind == FieldKind::Entity)
    }

    /// The `#[repr(C)]` layout of `fields` in order: each field at the next
    /// offset of its alignment, the size rounded up to the largest one. A
    /// layout without fields is a marker, of size zero.
    pub fn new(name: &str, fields: &[(&str, FieldKind)]) -> Layout {
        let mut offset = 0u32;
        let mut align = 1u32;
        let fields: Box<[FieldDesc]> = fields
            .iter()
            .map(|&(name, kind)| {
                offset = offset.next_multiple_of(kind.align());
                align = align.max(kind.align());
                let field = FieldDesc {
                    name: name.into(),
                    kind,
                    offset,
                };
                offset += kind.size();
                field
            })
            .collect();
        let size = offset.next_multiple_of(align);
        Layout {
            name: name.into(),
            plan: HashPlan::of(&fields, size),
            fields,
            size,
            align,
        }
    }

    /// The layout of Rust component `T`.
    pub fn of<T: Component>() -> Layout {
        let fields: Box<[FieldDesc]> = T::FIELDS
            .iter()
            .map(|f| FieldDesc {
                name: f.name.into(),
                kind: f.kind,
                offset: f.offset,
            })
            .collect();
        let size = core::mem::size_of::<T>() as u32;
        Layout {
            name: T::NAME.into(),
            plan: HashPlan::of(&fields, size),
            fields,
            size,
            align: core::mem::align_of::<T>() as u32,
        }
    }

    /// Whether it has no fields.
    pub fn is_marker(&self) -> bool {
        self.size == 0
    }

    /// The field named `name`.
    pub fn field(&self, name: &str) -> Option<&FieldDesc> {
        self.fields.iter().find(|f| &*f.name == name)
    }

    /// Whether some bytes are no field's: padding, which a typed write may
    /// leave uninitialized and which hashes and encodings skip.
    #[cfg(test)]
    pub(crate) fn has_padding(&self) -> bool {
        let covered: u32 = self.fields.iter().map(|f| f.kind.size()).sum();
        covered != self.size
    }
}

/// A Rust type a field holds.
///
/// # Safety
///
/// `Self` has the size and alignment of `KIND`, and every bit pattern a
/// store hands out for `KIND` is a valid `Self` (stores validate `Bool`
/// bytes as 0 or 1 when they decode).
pub unsafe trait FieldType: Copy + 'static {
    const KIND: FieldKind;
}

macro_rules! field_type {
    ($($ty:ty => $kind:ident),* $(,)?) => {$(
        // SAFETY: the sizes and alignments match `FieldKind::size` and
        // `align`, checked by `field_types_match_their_kinds`.
        unsafe impl FieldType for $ty {
            const KIND: FieldKind = FieldKind::$kind;
        }
    )*};
}

field_type! {
    bool => Bool, i32 => I32, i64 => I64, u32 => U32, u64 => U64, f32 => F32,
    f64 => F64, EntityId => Entity, Vec2 => Vec2, Vec3 => Vec3, Vec4 => Vec4,
    Quat => Quat, u16 => Enum, AssetId => Asset,
}

/// A handle to an asset: geometry, a mesh, a sound. Its resource id, the
/// hash of the path `asset("…")` names, as a `ModelAsset` holds it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
#[repr(transparent)]
pub struct AssetId(pub u64);

/// A field of a Rust component, as [`component!`](crate::component) lists it.
#[derive(Debug, Clone, Copy)]
pub struct FieldSpec {
    pub name: &'static str,
    pub kind: FieldKind,
    pub offset: u32,
}

/// A component declared in Rust.
///
/// # Safety
///
/// `Self` is `#[repr(C)]`, and `FIELDS` lists every field in order with its
/// kind ([`FieldType::KIND`] of its type) and offset, so that its bytes are
/// exactly [`Layout::of`] and any bytes valid for that layout are a valid
/// `Self`. [`component!`](crate::component) upholds this.
pub unsafe trait Component: Copy + Send + Sync + 'static {
    /// Its full name, the one a `.vs` record of the same layout has.
    const NAME: &'static str;
    const FIELDS: &'static [FieldSpec];
}

/// Declares a Rust component: a `#[repr(C)]` struct of field types, named
/// by its full path.
///
/// ```ignore
/// viso_game::component! {
///     "main::Pos",
///     pub struct Pos { pub at: Vec3 }
/// }
/// ```
#[macro_export]
macro_rules! component {
    (
        $path:literal,
        $(#[$meta:meta])*
        $vis:vis struct $name:ident { $($fvis:vis $field:ident : $ty:ty),* $(,)? }
    ) => {
        $(#[$meta])*
        #[repr(C)]
        #[derive(Debug, Clone, Copy, PartialEq)]
        $vis struct $name { $($fvis $field: $ty),* }

        // SAFETY: `#[repr(C)]`, and every field is listed in order with its
        // kind and offset.
        unsafe impl $crate::storage::Component for $name {
            const NAME: &'static str = $path;
            const FIELDS: &'static [$crate::storage::FieldSpec] = &[$(
                $crate::storage::FieldSpec {
                    name: stringify!($field),
                    kind: <$ty as $crate::storage::FieldType>::KIND,
                    offset: ::core::mem::offset_of!($name, $field) as u32,
                }
            ),*];
        }
    };
}

/// The canonical bytes of the record of `layout` at `row`, appended to
/// `out`: every field in order and little-endian, padding skipped, each NaN
/// as one quiet NaN and every other float bit for bit (`-0.0` stays).
///
/// # Safety
///
/// `row` points at a record of `layout` whose fields are initialized; its
/// padding may not be.
pub(crate) unsafe fn canonical(layout: &Layout, row: *const u8, out: &mut Vec<u8>) {
    for f in &layout.fields {
        let n = f.kind.size() as usize;
        // SAFETY: the field lies inside the record and is initialized.
        let field = unsafe { core::slice::from_raw_parts(row.add(f.offset as usize), n) };
        let lane = |i: usize, w: usize| &field[i * w..i * w + w];
        match f.kind {
            FieldKind::F64 => {
                let bits = u64::from_ne_bytes(field.try_into().expect("8 bytes"));
                let bits = if f64::from_bits(bits).is_nan() {
                    0x7ff8_0000_0000_0000
                } else {
                    bits
                };
                out.extend_from_slice(&bits.to_le_bytes());
            }
            FieldKind::F32
            | FieldKind::Vec2
            | FieldKind::Vec3
            | FieldKind::Vec4
            | FieldKind::Quat => {
                for i in 0..n / 4 {
                    let bits = u32::from_ne_bytes(lane(i, 4).try_into().expect("4 bytes"));
                    let bits = if f32::from_bits(bits).is_nan() {
                        0x7fc0_0000
                    } else {
                        bits
                    };
                    out.extend_from_slice(&bits.to_le_bytes());
                }
            }
            // Integers, ids and handles: little-endian lanes of their width.
            _ => {
                let w = match f.kind {
                    FieldKind::Bool => 1,
                    FieldKind::Enum => 2,
                    FieldKind::I64 | FieldKind::U64 | FieldKind::Asset => 8,
                    _ => 4,
                };
                for i in 0..n / w {
                    if cfg!(target_endian = "little") {
                        out.extend_from_slice(lane(i, w));
                    } else {
                        out.extend(lane(i, w).iter().rev());
                    }
                }
            }
        }
    }
}

/// Whether the records of `layout` at `a` and `b` have the same bytes in
/// every field.
///
/// # Safety
///
/// Both point at records of `layout` whose fields are initialized.
pub(crate) unsafe fn same_fields(layout: &Layout, a: *const u8, b: *const u8) -> bool {
    layout.fields.iter().all(|f| {
        let (at, n) = (f.offset as usize, f.kind.size() as usize);
        // SAFETY: the field lies in both records and is initialized.
        unsafe {
            core::slice::from_raw_parts(a.add(at), n) == core::slice::from_raw_parts(b.add(at), n)
        }
    })
}

/// Whether the `Bool` fields of the record at `bytes` are each 0 or 1: what
/// makes bytes from outside a valid record.
pub(crate) fn valid_record(layout: &Layout, bytes: &[u8]) -> bool {
    bytes.len() == layout.size as usize
        && layout
            .fields
            .iter()
            .filter(|f| f.kind == FieldKind::Bool)
            .all(|f| bytes[f.offset as usize] <= 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn field_types_match_their_kinds() {
        fn check<T: FieldType>() {
            assert_eq!(
                core::mem::size_of::<T>() as u32,
                T::KIND.size(),
                "{:?}",
                T::KIND
            );
            assert_eq!(
                core::mem::align_of::<T>() as u32,
                T::KIND.align(),
                "{:?}",
                T::KIND
            );
        }
        check::<bool>();
        check::<i32>();
        check::<i64>();
        check::<u32>();
        check::<u64>();
        check::<f32>();
        check::<f64>();
        check::<EntityId>();
        check::<Vec2>();
        check::<Vec3>();
        check::<Vec4>();
        check::<Quat>();
        check::<u16>();
        check::<AssetId>();
    }

    crate::component! {
        "test::Mixed",
        pub struct Mixed { pub alive: bool, pub hp: i64, pub at: Vec3, pub tag: u16 }
    }

    #[test]
    fn a_rust_component_and_a_record_of_its_fields_share_a_layout() {
        let rust = Layout::of::<Mixed>();
        let record = Layout::new(
            "test::Mixed",
            &[
                ("alive", FieldKind::Bool),
                ("hp", FieldKind::I64),
                ("at", FieldKind::Vec3),
                ("tag", FieldKind::Enum),
            ],
        );
        assert_eq!(rust, record);
        assert!(rust.has_padding());
        assert_eq!(rust.size, 32);
        assert!(Layout::new("m", &[]).is_marker());
    }

    #[test]
    fn canonical_bytes_skip_padding_and_fold_nans() {
        let layout = Layout::of::<Mixed>();
        let a = Mixed {
            alive: true,
            hp: -2,
            at: Vec3::new(f32::NAN, -0.0, 1.0),
            tag: 7,
        };
        let mut b = a;
        b.at.x = f32::from_bits(0xffc0_0001);
        let (mut x, mut y) = (Vec::new(), Vec::new());
        // SAFETY: both point at a `Mixed`, whose fields are initialized.
        unsafe {
            canonical(&layout, (&raw const a).cast(), &mut x);
            canonical(&layout, (&raw const b).cast(), &mut y);
        }
        assert_eq!(x, y);
        assert_eq!(x.len(), 1 + 8 + 12 + 2);
        assert_eq!(&x[13..17], &(-0.0f32).to_bits().to_le_bytes());
        let mut bytes = alloc::vec![0u8; 32];
        assert!(valid_record(&layout, &bytes));
        bytes[0] = 2;
        assert!(!valid_record(&layout, &bytes));
    }
}
