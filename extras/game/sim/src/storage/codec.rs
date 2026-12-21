//! Encoding a revision and restoring it, into the same build or a later one.
//!
//! The encoding is canonical: each layout by name and fields, then the
//! directory, then each table page by page (stamps, entity ids, each
//! column's records as canonical bytes, row stamps), the saved resources and
//! the kept events. Restoring rebuilds the tables row by row in order, so
//! the pages fall where they were, and sets every stamp back: a restored
//! revision hashes as the original.
//!
//! A restore into another build maps components, events and resources by
//! name. A component whose layout changed is converted field by field (each
//! field takes the old field of its name, converted when its kind changed;
//! a field without one starts at zero), and one the build no longer has is
//! dropped, which may merge tables: those rows follow the target table's in
//! snapshot order. The conversion is the same on every target.

use alloc::boxed::Box;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use viso_ende::{DecodeError, Decoder, Encoder};

use super::command::NOBODY;
use super::directory::Directory;
use super::hash::canonical_rows;
use super::layout::{FieldDesc, FieldKind, HashPlan, Layout, canonical};
use super::store::{ResourceSlot, Store};
use super::{ComponentId, EventId, Stamp};
use crate::EntityId;

const MAGIC: &[u8; 4] = b"VSR1";

/// What a restore did besides restoring.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Restored {
    /// Components and events whose layout changed, converted.
    pub converted: Vec<String>,
    /// Components, events and resources the build no longer has, dropped.
    pub dropped: Vec<String>,
}

fn malformed(dec: &Decoder<'_>) -> DecodeError {
    DecodeError::Malformed {
        offset: dec.position(),
    }
}

fn write_layout(enc: &mut Encoder, l: &Layout) {
    enc.write_str(&l.name);
    enc.write_varint(l.fields.len() as u64);
    for f in &l.fields {
        enc.write_str(&f.name);
        enc.write_u8(f.kind as u8);
    }
}

fn read_layout(dec: &mut Decoder<'_>) -> Result<Layout, DecodeError> {
    let name = dec.read_str()?.to_string();
    let n = dec.read_count(256)?;
    let mut fields = Vec::with_capacity(n);
    for _ in 0..n {
        let field = dec.read_str()?.to_string();
        let kind = FieldKind::from_u8(dec.read_u8()?).ok_or_else(|| malformed(dec))?;
        fields.push((field, kind));
    }
    let fields: Vec<(&str, FieldKind)> = fields.iter().map(|(n, k)| (n.as_str(), *k)).collect();
    Ok(Layout::new(&name, &fields))
}

fn read_u32(dec: &mut Decoder<'_>) -> Result<u32, DecodeError> {
    let v = dec.read_varint()?;
    u32::try_from(v).map_err(|_| malformed(dec))
}

/// The canonical size of a record: its fields without padding.
fn canonical_size(l: &Layout) -> usize {
    l.fields.iter().map(|f| f.kind.size() as usize).sum()
}

/// Writes the canonical bytes `src` of a record of `l` into the record at
/// `dst`.
///
/// # Safety
///
/// `dst` has room for a record of `l`.
unsafe fn decode_record(l: &Layout, src: &[u8], dst: *mut u8) {
    let mut at = 0;
    if cfg!(target_endian = "little") {
        for f in &l.fields {
            let n = f.kind.size() as usize;
            // SAFETY: the field lies in the record; canonical lanes are
            // little-endian, as the record's.
            unsafe {
                core::ptr::copy_nonoverlapping(
                    src[at..at + n].as_ptr(),
                    dst.add(f.offset as usize),
                    n,
                )
            };
            at += n;
        }
        return;
    }
    for f in &l.fields {
        let n = f.kind.size() as usize;
        let lane = lane_width(f.kind);
        for i in (0..n).step_by(lane) {
            let from = &src[at + i..at + i + lane];
            // SAFETY: the field lies in the record.
            let to = unsafe { dst.add(f.offset as usize + i) };
            for (k, &b) in from.iter().enumerate() {
                let k = if cfg!(target_endian = "little") {
                    k
                } else {
                    lane - 1 - k
                };
                // SAFETY: as above.
                unsafe { to.add(k).write(b) };
            }
        }
        at += n;
    }
}

fn lane_width(kind: FieldKind) -> usize {
    match kind {
        FieldKind::Bool => 1,
        FieldKind::Enum => 2,
        FieldKind::I64 | FieldKind::U64 | FieldKind::F64 => 8,
        _ => 4,
    }
}

/// A field's value, read from canonical bytes, for conversion.
#[derive(Clone, Copy)]
enum Value {
    Int(i128),
    Float(f64),
    Bool(bool),
    Entity(EntityId),
    Lanes([f32; 4], usize),
    Asset(u64),
    Enum(u16),
}

fn read_value(kind: FieldKind, b: &[u8]) -> Value {
    let u32_at = |i: usize| u32::from_le_bytes(b[i..i + 4].try_into().expect("4 bytes"));
    let u64_at = || u64::from_le_bytes(b[..8].try_into().expect("8 bytes"));
    let lanes = |n: usize| {
        let mut l = [0.0f32; 4];
        for (i, x) in l.iter_mut().enumerate().take(n) {
            *x = f32::from_bits(u32_at(i * 4));
        }
        Value::Lanes(l, n)
    };
    match kind {
        FieldKind::Bool => Value::Bool(b[0] != 0),
        FieldKind::I32 => Value::Int(i128::from(u32_at(0) as i32)),
        FieldKind::U32 => Value::Int(i128::from(u32_at(0))),
        FieldKind::I64 => Value::Int(i128::from(u64_at() as i64)),
        FieldKind::U64 => Value::Int(i128::from(u64_at())),
        FieldKind::F32 => Value::Float(f64::from(f32::from_bits(u32_at(0)))),
        FieldKind::F64 => Value::Float(f64::from_bits(u64_at())),
        FieldKind::Entity => Value::Entity(EntityId::new(u32_at(0), u32_at(4))),
        FieldKind::Vec2 => lanes(2),
        FieldKind::Vec3 => lanes(3),
        FieldKind::Vec4 | FieldKind::Quat => lanes(4),
        FieldKind::Asset => Value::Asset(u64_at()),
        FieldKind::Enum => Value::Enum(u16::from_le_bytes([b[0], b[1]])),
    }
}

/// The value a new field of `kind` starts at: zero, the identity
/// quaternion, no live entity.
fn zero(kind: FieldKind) -> Value {
    match kind {
        FieldKind::Quat => Value::Lanes([0.0, 0.0, 0.0, 1.0], 4),
        FieldKind::Entity => Value::Entity(NOBODY),
        _ => Value::Int(0),
    }
}

/// Writes `v` as a field of `kind` at `dst`: numbers, `Bool`s and enum
/// indices convert into one another (a float to an integer truncates toward
/// zero and saturates), vectors and quaternions lane by lane (missing lanes
/// zero), an entity or an asset only to its own kind; anything else is the
/// zero value.
///
/// # Safety
///
/// `dst` is a field of `kind`, aligned.
unsafe fn write_value(kind: FieldKind, v: Value, dst: *mut u8) {
    let num = match v {
        Value::Int(i) => Some(i as f64),
        Value::Float(x) => Some(x),
        Value::Bool(b) => Some(f64::from(u8::from(b))),
        Value::Enum(e) => Some(f64::from(e)),
        _ => None,
    };
    let int = match v {
        Value::Int(i) => Some(i),
        Value::Float(x) => Some(x as i128),
        Value::Bool(b) => Some(i128::from(b)),
        Value::Enum(e) => Some(i128::from(e)),
        _ => None,
    };
    let int_as = |lo: i128, hi: i128| int.map_or(0, |i| i.clamp(lo, hi));
    // SAFETY: the caller's field, of the kind written.
    unsafe {
        match kind {
            FieldKind::Bool => dst.write(u8::from(num.is_some_and(|x| x != 0.0))),
            FieldKind::I32 => dst
                .cast::<i32>()
                .write(int_as(i32::MIN.into(), i32::MAX.into()) as i32),
            FieldKind::U32 => dst.cast::<u32>().write(int_as(0, u32::MAX.into()) as u32),
            FieldKind::I64 => dst
                .cast::<i64>()
                .write(int_as(i64::MIN.into(), i64::MAX.into()) as i64),
            FieldKind::U64 => dst.cast::<u64>().write(int_as(0, u64::MAX.into()) as u64),
            FieldKind::Enum => dst.cast::<u16>().write(int_as(0, u16::MAX.into()) as u16),
            FieldKind::F32 => dst.cast::<f32>().write(num.unwrap_or(0.0) as f32),
            FieldKind::F64 => dst.cast::<f64>().write(num.unwrap_or(0.0)),
            FieldKind::Entity => dst.cast::<EntityId>().write(match v {
                Value::Entity(id) => id,
                _ => NOBODY,
            }),
            FieldKind::Asset => dst.cast::<u64>().write(match v {
                Value::Asset(a) => a,
                _ => 0,
            }),
            FieldKind::Vec2 | FieldKind::Vec3 | FieldKind::Vec4 | FieldKind::Quat => {
                let n = kind.size() as usize / 4;
                let lanes = match v {
                    Value::Lanes(l, m) => {
                        let mut out = [0.0f32; 4];
                        out[..m.min(n)].copy_from_slice(&l[..m.min(n)]);
                        out
                    }
                    _ => match zero(kind) {
                        Value::Lanes(l, _) => l,
                        _ => [0.0; 4],
                    },
                };
                for (i, &x) in lanes.iter().enumerate().take(n) {
                    dst.cast::<f32>().add(i).write(x);
                }
            }
        }
    }
}

/// Converts the canonical record `src` of `from` into the record of `to` at
/// `dst`.
///
/// # Safety
///
/// `dst` has room for a record of `to`.
unsafe fn convert_record(from: &Layout, src: &[u8], to: &Layout, dst: *mut u8) {
    let mut offsets = Vec::with_capacity(from.fields.len());
    let mut at = 0;
    for f in &from.fields {
        offsets.push(at);
        at += f.kind.size() as usize;
    }
    for f in &to.fields {
        let old = from.fields.iter().position(|o| o.name == f.name);
        let v = match old {
            Some(i) => {
                let o: &FieldDesc = &from.fields[i];
                read_value(
                    o.kind,
                    &src[offsets[i]..offsets[i] + o.kind.size() as usize],
                )
            }
            None => zero(f.kind),
        };
        // SAFETY: the field lies in the record.
        unsafe { write_value(f.kind, v, dst.add(f.offset as usize)) };
    }
}

/// Writes the record of `l` every field of which starts at zero.
///
/// # Safety
///
/// `dst` has room for a record of `l`.
unsafe fn zero_record(l: &Layout, dst: *mut u8) {
    for f in &l.fields {
        // SAFETY: the field lies in the record.
        unsafe { write_value(f.kind, zero(f.kind), dst.add(f.offset as usize)) };
    }
}

/// A snapshot page of one column: its canonical records, row stamps if
/// tracked, and page stamp.
#[derive(Clone, Copy)]
struct PageColumn<'a> {
    data: &'a [u8],
    stamps: Option<&'a [u8]>,
    stamp: Stamp,
}

/// How a snapshot's component or event maps into this build.
#[derive(Clone, Copy, PartialEq)]
enum Map {
    Same(u32),
    Convert(u32),
    Dropped,
}

/// A stretch of an encoding: the bytes of one table page (its entities,
/// or one column's records), keyed by where the page is in the store, or
/// the bytes before such a page, keyed by the page after them. Two
/// encodings of revisions of one store line their stretches up by key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Segment {
    pub key: u64,
    pub at: u32,
    pub len: u32,
}

/// The key of the bytes past the last page.
pub const TAIL: u64 = u64::MAX;

/// The key of page `p` of column `column` of table `t` (the entities'
/// page for `u32::MAX`).
fn page_key(t: usize, column: u32, p: usize) -> u64 {
    let mut h = super::hash::Hasher::new(0x7061_6765);
    h.word(t as u64);
    h.word(u64::from(column));
    h.word(p as u64);
    // Odd: a page's key; the bytes before it take the even one.
    h.finish() | 1
}

/// The key of the physics engine's record `key` (its own key,
/// [`Physics::cuts`](crate::physics::Physics::cuts)): a page's, apart from
/// every table page's.
pub fn engine_key(key: u64) -> u64 {
    let mut h = super::hash::Hasher::new(0x7068_7973);
    h.word(key);
    h.finish() | 1
}

/// The segments of an encoding `len` long whose pages are `pages`, in
/// order: each page and the bytes before it, then the bytes past the last.
pub fn segments(pages: &[Segment], len: usize) -> Vec<Segment> {
    let mut out = Vec::with_capacity(pages.len() * 2 + 1);
    let mut at = 0u32;
    for p in pages {
        if p.at > at {
            out.push(Segment {
                key: p.key & !1,
                at,
                len: p.at - at,
            });
        }
        out.push(*p);
        at = p.at + p.len;
    }
    if (at as usize) < len {
        out.push(Segment {
            key: TAIL,
            at,
            len: len as u32 - at,
        });
    }
    out
}

impl Store {
    /// The canonical encoding of this revision.
    pub fn encode(&self) -> Vec<u8> {
        self.encode_with(true, None)
    }

    /// [`encode`](Self::encode), and where each table page's bytes lie in
    /// it.
    pub fn encode_pages(&self) -> (Vec<u8>, Vec<Segment>) {
        let mut pages = Vec::new();
        let bytes = self.encode_with(true, Some(&mut pages));
        (bytes, pages)
    }

    /// The encoding of this revision's entities alone: its layouts, its
    /// directory and its tables, no resource and no event. A
    /// [`restore`](Store::restore) reads it as any other.
    pub fn encode_rows(&self) -> Vec<u8> {
        self.encode_with(false, None)
    }

    /// A hash of the component and event layouts, by name and fields, in
    /// registration order: two stores of one hash read each other's rows as
    /// they are.
    pub fn layouts_hash(&self) -> u64 {
        self.layouts_hash_upto(self.layout_counts())
    }

    /// The component and event layouts registered so far, in number.
    pub fn layout_counts(&self) -> (usize, usize) {
        (
            self.registry.components.layouts.len(),
            self.registry.events.layouts.len(),
        )
    }

    /// [`layouts_hash`](Self::layouts_hash) of the first `components` and
    /// `events` layouts only: of the rows written before the rest were
    /// registered.
    pub fn layouts_hash_upto(&self, (components, events): (usize, usize)) -> u64 {
        let mut enc = Encoder::new();
        let reg = &self.registry;
        // Each field with its width and place, so a change to how a kind
        // is stored changes it too.
        let write = |enc: &mut Encoder, l: &Layout| {
            write_layout(enc, l);
            enc.write_varint(u64::from(l.size));
            enc.write_varint(u64::from(l.align));
            for f in &l.fields {
                enc.write_varint(u64::from(f.kind.size()));
                enc.write_varint(u64::from(f.offset));
            }
        };
        let components = &reg.components.layouts[..components.min(reg.components.layouts.len())];
        let events = &reg.events.layouts[..events.min(reg.events.layouts.len())];
        for l in components {
            write(&mut enc, l);
        }
        enc.write_varint(events.len() as u64);
        for l in events {
            write(&mut enc, l);
        }
        let mut h = super::hash::Hasher::new(0x006c_6179_6f75_7473);
        h.bytes(enc.as_bytes());
        h.finish()
    }

    fn encode_with(&self, state: bool, mut pages: Option<&mut Vec<Segment>>) -> Vec<u8> {
        let mut enc = Encoder::new();
        enc.write_raw(MAGIC);
        enc.write_varint(self.stamp.0);
        let reg = &self.registry;
        enc.write_varint(reg.components.layouts.len() as u64);
        for (c, l) in reg.components.layouts.iter().enumerate() {
            write_layout(&mut enc, l);
            enc.write_bool(reg.is_tracked(ComponentId(c as u32)));
        }
        enc.write_varint(reg.events.layouts.len() as u64);
        for l in &reg.events.layouts {
            write_layout(&mut enc, l);
        }

        // The directory.
        let d = &self.directory;
        enc.write_varint(u64::from(d.slot_count()));
        enc.write_varint(u64::from(d.free_head().wrapping_add(1)));
        enc.write_varint(u64::from(d.live()));
        // Each slot's generation and whether it is free, a free one's next:
        // a live slot's row the tables give.
        for i in 0..d.slot_count() {
            let (generation, next) = d.raw_slot(i);
            enc.write_varint(u64::from(generation) << 1 | u64::from(next.is_some()));
            if let Some(next) = next {
                enc.write_varint(u64::from(next.wrapping_add(1)));
            }
        }

        // The tables, page by page.
        let mut bytes = Vec::new();
        // Tables holding no rows are no part of the content.
        enc.write_varint(self.tables.iter().filter(|t| t.len() > 0).count() as u64);
        let mut mark = |key: u64, from: usize, to: usize| {
            if let Some(pages) = pages.as_deref_mut() {
                pages.push(Segment {
                    key,
                    at: from as u32,
                    len: (to - from) as u32,
                });
            }
        };
        for (t, table) in self.tables.iter().enumerate().filter(|(_, t)| t.len() > 0) {
            enc.write_varint(table.meta.components.len() as u64);
            for c in &table.meta.components {
                enc.write_varint(u64::from(c.0));
            }
            // A table of region 0 encodes as before regions; one rows
            // arrived in by splice says when after.
            let arrived = (table.arrived.0 != 0) as u64;
            enc.write_varint(
                u64::from(table.meta.shift) | u64::from(table.meta.region) << 8 | arrived << 40,
            );
            if arrived != 0 {
                enc.write_varint(table.arrived.0);
            }
            enc.write_varint(u64::from(table.len()));
            for p in 0..table.pages() {
                let from = enc.len();
                enc.write_varint(table.entity_page(p).stamp().0);
                bytes.clear();
                for id in table.entities(p) {
                    bytes.extend_from_slice(&id.index().to_le_bytes());
                    bytes.extend_from_slice(&id.generation().to_le_bytes());
                }
                enc.write_raw(&bytes);
                mark(page_key(t, u32::MAX, p), from, enc.len());
                for (column, &(c, _)) in table.meta.columns.iter().enumerate() {
                    let page = table.column_page(column, p);
                    let from = enc.len();
                    enc.write_varint(page.stamp().0);
                    bytes.clear();
                    // SAFETY: the page's first `page_len` records are written.
                    unsafe {
                        canonical_rows(page.ptr(), reg.layout(c), table.page_len(p), &mut bytes)
                    };
                    enc.write_raw(&bytes);
                    if let Some(stamps) = table.row_stamps(column, p) {
                        bytes.clear();
                        for s in stamps {
                            bytes.extend_from_slice(&s.0.to_le_bytes());
                        }
                        enc.write_raw(&bytes);
                    }
                    mark(page_key(t, column as u32, p), from, enc.len());
                }
            }
        }

        // The saved resources, by name.
        let saved: Vec<(usize, &ResourceSlot)> = self
            .resources
            .iter()
            .enumerate()
            .filter(|_| state)
            .filter_map(|(r, s)| Some((r, s.get().as_ref()?)))
            .collect();
        let mut kept = Vec::new();
        for &(r, slot) in &saved {
            bytes.clear();
            let info = reg.resources[r];
            if (info.save)(&*slot.value, &mut bytes) {
                kept.push((info.name, slot.stamp, bytes.clone()));
            }
        }
        enc.write_varint(kept.len() as u64);
        for (name, stamp, b) in &kept {
            enc.write_str(name);
            enc.write_varint(stamp.0);
            enc.write_bytes(b);
        }

        // The kept events.
        for (e, q) in self.events.iter().enumerate() {
            let q = q.get();
            let layout = reg.event_layout(EventId(e as u32));
            if !state {
                enc.write_varint(0);
                continue;
            }
            enc.write_varint(q.len() as u64);
            for (stamp, record) in q.all() {
                enc.write_varint(stamp.0);
                bytes.clear();
                // SAFETY: a written record of the event's layout.
                unsafe { canonical(layout, record, &mut bytes) };
                enc.write_raw(&bytes);
            }
        }

        // What the enum fields' indices mean, when anything says: by
        // component, then by event, each field's variants by name.
        if !reg.enum_names.is_empty() || !reg.event_enum_names.is_empty() {
            for names in [&reg.enum_names, &reg.event_enum_names] {
                enc.write_varint(names.len() as u64);
                for (&id, fields) in names {
                    enc.write_varint(u64::from(id));
                    write_enum_names(&mut enc, fields);
                }
            }
        }
        enc.into_bytes()
    }

    /// The revision `bytes` encodes, restored into this store's build: its
    /// registry and pool, the snapshot's components, events and resources
    /// mapped by name and converted where their layout changed.
    pub fn restore(&self, bytes: &[u8]) -> Result<(Store, Restored), DecodeError> {
        restore_into(Store::new_like(self), bytes, false)
    }

    /// The revision `bytes` encodes, as it was: every component and event
    /// it holds registered with its layout. Resources come back only as the
    /// built-in ones the caller registered in `like`; the rest are dropped.
    pub fn adopt(like: &Store, bytes: &[u8]) -> Result<Store, DecodeError> {
        restore_into(Store::new_like(like), bytes, true).map(|(s, _)| s)
    }

    /// This revision with the components and events of `components` and
    /// `events` laid out anew, by name, or added: each record converted
    /// field by field as a restore into another build converts it. The
    /// resources that do not save are kept as they are.
    pub fn retype(&self, components: &[Layout], events: &[Layout]) -> Result<Store, DecodeError> {
        let mut registry = (*self.registry).clone();
        let refused = |_| DecodeError::Malformed { offset: 0 };
        for l in components {
            match registry.component_named(&l.name) {
                // A Rust type reads its rows by its own layout.
                Some(c) if registry.is_rust_component(c) => {
                    return Err(DecodeError::Malformed { offset: 0 });
                }
                Some(c) => registry.components.layouts[c.0 as usize] = l.clone(),
                None => {
                    registry
                        .register_component(l.clone(), None)
                        .map_err(refused)?;
                }
            }
        }
        for l in events {
            match registry.event_named(&l.name) {
                Some(e) if registry.is_rust_event(e) => {
                    return Err(DecodeError::Malformed { offset: 0 });
                }
                Some(e) => registry.events.layouts[e.0 as usize] = l.clone(),
                None => {
                    registry.register_event(l.clone(), None).map_err(refused)?;
                }
            }
        }
        let mut shell = Store::new_like(self);
        shell.registry = alloc::sync::Arc::new(registry);
        shell.events = shell
            .registry
            .events
            .layouts
            .iter()
            .map(|l| super::cell::WriteCell::new(super::event::EventQueue::new(l.size)))
            .collect();
        let (mut out, _) = restore_into(shell, &self.encode(), false)?;
        // What does not save is no part of the encoding: carry it over.
        if out.resources.len() < self.resources.len() {
            out.resources
                .resize_with(self.resources.len(), Default::default);
        }
        for (to, from) in out.resources.iter_mut().zip(&self.resources) {
            if to.get().is_none() {
                *to.get_mut() = from.get().clone();
            }
        }
        Ok(out)
    }
}

fn restore_into(
    mut out: Store,
    bytes: &[u8],
    adopt: bool,
) -> Result<(Store, Restored), DecodeError> {
    {
        let mut dec = Decoder::new(bytes);
        if dec.read_array::<4>()? != MAGIC {
            return Err(malformed(&dec));
        }
        let stamp = Stamp(dec.read_varint()?);
        let mut report = Restored::default();
        out.stamp = stamp;

        // The components and events of this build an entry of the snapshot
        // feeds: one named twice would feed its rows or queue twice over.
        let mut fed = Vec::new();
        let n = dec.read_count(1 << 16)?;
        let mut components = Vec::with_capacity(n);
        for _ in 0..n {
            let layout = read_layout(&mut dec)?;
            let tracked = dec.read_bool()?;
            let map = match out.registry.component_named(&layout.name) {
                Some(c) if *out.registry.layout(c) == layout => Map::Same(c.0),
                Some(c) => {
                    report.converted.push(layout.name.to_string());
                    Map::Convert(c.0)
                }
                None if adopt => {
                    let reg = alloc::sync::Arc::make_mut(&mut out.registry);
                    let c = reg
                        .register_component(layout.clone(), None)
                        .map_err(|_| malformed(&dec))?;
                    if tracked {
                        reg.track(c);
                    }
                    Map::Same(c.0)
                }
                None => {
                    report.dropped.push(layout.name.to_string());
                    Map::Dropped
                }
            };
            if !feeds_once(&mut fed, map) {
                return Err(malformed(&dec));
            }
            components.push((layout, tracked, map));
        }
        fed.clear();
        let n = dec.read_count(1 << 16)?;
        let mut events = Vec::with_capacity(n);
        for _ in 0..n {
            let layout = read_layout(&mut dec)?;
            let map = match out.registry.event_named(&layout.name) {
                Some(e) if *out.registry.event_layout(e) == layout => Map::Same(e.0),
                Some(e) => {
                    report.converted.push(layout.name.to_string());
                    Map::Convert(e.0)
                }
                None if adopt => {
                    let size = layout.size;
                    let e = alloc::sync::Arc::make_mut(&mut out.registry)
                        .register_event(layout.clone(), None)
                        .map_err(|_| malformed(&dec))?;
                    out.events
                        .push(super::cell::WriteCell::new(super::event::EventQueue::new(
                            size,
                        )));
                    debug_assert_eq!(out.events.len(), e.0 as usize + 1);
                    Map::Same(e.0)
                }
                None => {
                    report.dropped.push(layout.name.to_string());
                    Map::Dropped
                }
            };
            if !feeds_once(&mut fed, map) {
                return Err(malformed(&dec));
            }
            events.push((layout, map));
        }

        // The directory, its live slots placed with their rows.
        let len = read_u32(&mut dec)?;
        let free = read_u32(&mut dec)?.wrapping_sub(1);
        let live = read_u32(&mut dec)?;
        out.directory = Directory::restore(&out.pool, len, free, live, || {
            let v = dec.read_varint()?;
            let generation = u32::try_from(v >> 1).map_err(|_| malformed(&dec))?;
            let next = match v & 1 {
                1 => Some(read_u32(&mut dec)?.wrapping_sub(1)),
                _ => None,
            };
            Ok((generation, next))
        })?;

        // The tables, in order, page by page.
        let tables = dec.read_count(1 << 20)?;
        let mut columns: Vec<PageColumn<'_>> = Vec::new();
        let mut sources: Vec<Option<usize>> = Vec::new();
        let mut ids: Vec<EntityId> = Vec::new();
        for _ in 0..tables {
            let k = dec.read_count(1 << 10)?;
            let mut set = Vec::with_capacity(k);
            for _ in 0..k {
                set.push(read_index(&mut dec, components.len())?);
            }
            let at = dec.position();
            let packed = dec.read_varint()?;
            let (shift, region) = ((packed & 0xff) as u32, (packed >> 8) as u32);
            if shift > 20 || packed >> 41 != 0 {
                return Err(DecodeError::Malformed { offset: at });
            }
            let arrived = match packed >> 40 {
                0 => Stamp(0),
                _ => Stamp(dec.read_varint()?),
            };
            let rows = dec.read_count(u32::MAX as usize)?;
            out.set.clear();
            out.set
                .extend(set.iter().filter_map(|&c| match components[c].2 {
                    Map::Same(id) | Map::Convert(id) => Some(ComponentId(id)),
                    Map::Dropped => None,
                }));
            out.set.sort_unstable();
            out.set.dedup();
            let t = out.table_for_set(region) as usize;
            out.tables[t].arrived = out.tables[t].arrived.max(arrived);
            // A table restored whole, into pages of as many rows, takes its
            // pages as they were, stamps included.
            let fresh = out.tables[t].len() == 0 && out.tables[t].meta.shift == shift;
            // The snapshot's columns (its components with fields, in order),
            // and the one feeding each target column.
            let snapshot: Vec<usize> = set
                .iter()
                .copied()
                .filter(|&c| components[c].0.size > 0)
                .collect();
            let meta = out.tables[t].meta.clone();
            sources.clear();
            sources.extend(meta.columns.iter().map(|&(to, _)| {
                snapshot.iter().position(|&c| match components[c].2 {
                    Map::Same(id) | Map::Convert(id) => id == to.0,
                    Map::Dropped => false,
                })
            }));
            let r = 1usize << shift;
            let mut done = 0;
            while done < rows {
                let page_rows = (rows - done).min(r);
                let entity_stamp = Stamp(dec.read_varint()?);
                ids.clear();
                ids.extend(
                    dec.read_raw(page_rows * 8)?
                        .as_chunks::<8>()
                        .0
                        .iter()
                        .map(|raw| {
                            EntityId::new(
                                u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]),
                                u32::from_le_bytes([raw[4], raw[5], raw[6], raw[7]]),
                            )
                        }),
                );
                let first = out.tables[t].push_rows(&out.pool, &ids, stamp);
                if !out.directory.place_rows(&ids, t as u32, first) {
                    return Err(malformed(&dec));
                }
                columns.clear();
                for &c in &snapshot {
                    let (layout, tracked, _) = &components[c];
                    let page_stamp = Stamp(dec.read_varint()?);
                    let data = dec.read_raw(page_rows * canonical_size(layout))?;
                    let stamps = match tracked {
                        true => Some(dec.read_raw(page_rows * 8)?),
                        false => None,
                    };
                    columns.push(PageColumn {
                        data,
                        stamps,
                        stamp: page_stamp,
                    });
                }
                let p = done / r;
                let table = &mut out.tables[t];
                for (column, &(to, size)) in meta.columns.iter().enumerate() {
                    let target = out.registry.layout(to);
                    let size = size as usize;
                    let Some(i) = sources[column] else {
                        // No old field feeds it: each record starts at zero.
                        for row in first..first + page_rows as u32 {
                            let dst = table.row_ptr_mut(column, row, stamp);
                            // SAFETY: `dst` is the new row's record of `to`.
                            unsafe { zero_record(target, dst) };
                        }
                        continue;
                    };
                    let PageColumn {
                        data,
                        stamps,
                        stamp: page_stamp,
                    } = columns[i];
                    let (layout, _, map) = &components[snapshot[i]];
                    let same = matches!(map, Map::Same(_));
                    if same && fresh && target.plan != HashPlan::Fields {
                        // Canonical bytes are the records as they lie.
                        let mut page = table.column_page_mut(column, p, page_stamp);
                        // SAFETY: the page has room for `page_rows` records.
                        unsafe {
                            core::ptr::copy_nonoverlapping(
                                data.as_ptr(),
                                page.ptr_mut(),
                                page_rows * size,
                            )
                        };
                    } else {
                        let n = canonical_size(layout);
                        for (k, src) in data.chunks_exact(n.max(1)).take(page_rows).enumerate() {
                            let dst = table.row_ptr_mut(column, first + k as u32, stamp);
                            // SAFETY: `dst` is the new row's record of `to`.
                            unsafe {
                                match same {
                                    true => decode_record(target, src, dst),
                                    false => convert_record(layout, src, target, dst),
                                }
                            }
                        }
                    }
                    if target.fields.iter().any(|f| f.kind == FieldKind::Bool) {
                        for k in 0..page_rows as u32 {
                            if !valid_bools(target, table.row_ptr(column, first + k)) {
                                return Err(malformed(&dec));
                            }
                        }
                    }
                    if table.is_tracked(column) && same {
                        match stamps {
                            Some(stamps) => {
                                for (k, s) in stamps.as_chunks::<8>().0.iter().enumerate() {
                                    table.mark(
                                        column,
                                        first + k as u32,
                                        Stamp(u64::from_le_bytes(*s)),
                                    );
                                }
                            }
                            None => {
                                for k in 0..page_rows as u32 {
                                    table.mark(column, first + k, page_stamp);
                                }
                            }
                        }
                    }
                    if fresh && same {
                        table.set_page_stamp(Some(column), p, page_stamp);
                    }
                }
                if fresh {
                    table.set_page_stamp(None, p, entity_stamp);
                }
                done += page_rows;
            }
        }
        if !out.directory.is_consistent() {
            return Err(malformed(&dec));
        }

        // The resources.
        let n = dec.read_count(1 << 16)?;
        for _ in 0..n {
            let name = dec.read_str()?;
            let rstamp = Stamp(dec.read_varint()?);
            let b = dec.read_bytes()?;
            match out.registry.resource_named(name) {
                Some(id) => {
                    let info = out.registry.resources[id.0 as usize];
                    let value = (info.load)(b).ok_or_else(|| malformed(&dec))?;
                    let at = id.0 as usize;
                    if out.resources.len() <= at {
                        out.resources.resize_with(at + 1, Default::default);
                    }
                    *out.resources[at].get_mut() = Some(ResourceSlot::new(value, rstamp));
                }
                None => report.dropped.push(name.to_string()),
            }
        }

        // The events, in order.
        for (layout, map) in &events {
            let count = dec.read_count(1 << 28)?;
            let mut last = Stamp(0);
            for _ in 0..count {
                // An event is stamped when it was sent: in the order sent, and
                // no later than the revision, whose stamp the next one sent
                // takes.
                let s = Stamp(dec.read_varint()?);
                if s < last || s > stamp {
                    return Err(malformed(&dec));
                }
                last = s;
                let src = dec.read_raw(canonical_size(layout))?;
                let (Map::Same(to) | Map::Convert(to)) = *map else {
                    continue;
                };
                let e = EventId(to);
                let target = out.registry.event_layout(e).clone();
                let dst = out.events[e.0 as usize].get_mut().push(&out.pool, s);
                // SAFETY: `dst` has room for a record of the event.
                unsafe {
                    match map {
                        Map::Same(_) => decode_record(&target, src, dst),
                        _ => convert_record(layout, src, &target, dst),
                    }
                }
                if !valid_bools(&target, dst) {
                    return Err(malformed(&dec));
                }
            }
        }
        // What the enum indices meant, told by this build's meaning.
        if !dec.is_empty() {
            let n = dec.read_count(components.len())?;
            for _ in 0..n {
                let i = read_index(&mut dec, components.len())?;
                let names = read_enum_names(&mut dec)?;
                if let Map::Same(to) | Map::Convert(to) = components[i].2 {
                    let c = ComponentId(to);
                    match out.enum_names(c).cloned() {
                        Some(here) => {
                            let layout = out.registry.layout(c).clone();
                            if let Some(remap) = super::enums::Remap::new(&layout, &names, &here) {
                                out.remap_rows(c, &remap);
                            }
                        }
                        None => out.set_enum_names(c, names),
                    }
                }
            }
            let n = dec.read_count(events.len())?;
            for _ in 0..n {
                let i = read_index(&mut dec, events.len())?;
                let names = read_enum_names(&mut dec)?;
                if let Map::Same(to) | Map::Convert(to) = events[i].1 {
                    let e = EventId(to);
                    match out.event_enum_names(e).cloned() {
                        Some(here) => {
                            let layout = out.registry.event_layout(e).clone();
                            if let Some(remap) = super::enums::Remap::new(&layout, &names, &here) {
                                out.remap_events(e, &remap);
                            }
                        }
                        None => out.set_event_enum_names(e, names),
                    }
                }
            }
        }
        dec.finish()?;
        Ok((out, report))
    }
}

/// Marks the component or event of this build `map` feeds as fed: false
/// when an entry before fed it already.
fn feeds_once(fed: &mut Vec<bool>, map: Map) -> bool {
    let (Map::Same(id) | Map::Convert(id)) = map else {
        return true;
    };
    let id = id as usize;
    if fed.len() <= id {
        fed.resize(id + 1, false);
    }
    !core::mem::replace(&mut fed[id], true)
}

/// An index into a list of `len`.
fn read_index(dec: &mut Decoder<'_>, len: usize) -> Result<usize, DecodeError> {
    let at = dec.position();
    match usize::try_from(dec.read_varint()?) {
        Ok(i) if i < len => Ok(i),
        _ => Err(DecodeError::Malformed { offset: at }),
    }
}

/// Each enum field's name and its variants' names, in order.
fn write_enum_names(enc: &mut Encoder, fields: &super::registry::EnumNames) {
    enc.write_varint(fields.len() as u64);
    for (name, variants) in fields.iter() {
        enc.write_str(name);
        enc.write_varint(variants.len() as u64);
        for v in variants.iter() {
            enc.write_str(v);
        }
    }
}

fn read_enum_names(dec: &mut Decoder<'_>) -> Result<super::registry::EnumNames, DecodeError> {
    let n = dec.read_count(1 << 12)?;
    let mut fields = Vec::with_capacity(n);
    for _ in 0..n {
        let name: Box<str> = dec.read_str()?.into();
        let k = dec.read_count(1 << 16)?;
        let mut variants = Vec::with_capacity(k);
        for _ in 0..k {
            variants.push(Box::<str>::from(dec.read_str()?));
        }
        fields.push((name, variants.into_boxed_slice()));
    }
    Ok(fields.into())
}

/// Whether the record of `l` at `at` has every `Bool` as 0 or 1.
fn valid_bools(l: &Layout, at: *const u8) -> bool {
    l.fields
        .iter()
        .filter(|f| f.kind == FieldKind::Bool)
        .all(|f| {
            // SAFETY: the field was just written.
            unsafe { *at.add(f.offset as usize) <= 1 }
        })
}
