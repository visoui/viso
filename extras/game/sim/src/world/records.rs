//! The package's records as components and events: a record deriving
//! `Component` is a component type of the world's store and one deriving
//! `Event` an event type, each named by its path and laid out as a Rust
//! component of the same fields would be, so Rust systems read and write
//! them by name and field. `.vs` code writes them in place when the entity
//! holds the component, and through the hook's commands when it gains or
//! loses one:
//!
//! ```viso
//! @derive(Component)
//! record Health { hp: I64 }
//!
//! world.set(id, Health { hp: 3 })
//! if let Some(h) = world.get::<Health>(id) { .. }
//! for (id, h) in world.each::<Health>() { .. }
//! ```

use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use viso_behavior::native::{
    Generic, ModelRef, NativeError, NativeFunction, NativeValue, Obj, QUAT_PATH, SchemaTy, TypeKey,
    TypeParam, VEC2_PATH, VEC3_PATH, VEC4_PATH,
};
use viso_behavior::{Module, Value};

use super::{EntityId, GameWorld, world};
use crate::storage::registry::EnumNames;
use crate::storage::{ComponentId, EventId, FieldKind, Layout, Stamp, Store};

/// The derive making a record a component type.
pub const COMPONENT_DERIVE: &str = "Component";

/// The derive making a record an event type.
pub const EVENT_DERIVE: &str = "Event";

/// The types a component or event record's fields may have, in the index
/// order a module's derived table names them by.
pub(crate) const FIELD_TYPES: &[SchemaTy] = &[
    SchemaTy::Bool,
    SchemaTy::I64,
    SchemaTy::F32,
    SchemaTy::F64,
    <EntityId as NativeValue>::TY,
    SchemaTy::Value(VEC2_PATH),
    SchemaTy::Value(VEC3_PATH),
    SchemaTy::Value(VEC4_PATH),
    SchemaTy::Value(QUAT_PATH),
    SchemaTy::I32,
    SchemaTy::U32,
    SchemaTy::U64,
    SchemaTy::UnitEnum,
    SchemaTy::ModelAsset,
    SchemaTy::SoundAsset,
];

/// The field kind of the field type at `index` of [`FIELD_TYPES`].
fn kind_of(index: u8) -> Option<FieldKind> {
    Some(match index {
        0 => FieldKind::Bool,
        1 => FieldKind::I64,
        2 => FieldKind::F32,
        3 => FieldKind::F64,
        4 => FieldKind::Entity,
        5 => FieldKind::Vec2,
        6 => FieldKind::Vec3,
        7 => FieldKind::Vec4,
        8 => FieldKind::Quat,
        9 => FieldKind::I32,
        10 => FieldKind::U32,
        11 => FieldKind::U64,
        // A payload-free enum: its variant's index.
        12 => FieldKind::U32,
        // An asset handle: its resource id.
        13 | 14 => FieldKind::Asset,
        _ => return None,
    })
}

/// A record's layout in the store and how its values convert.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RecordLayout {
    pub(crate) layout: Layout,
    /// Each payload-free enum field, by name, with its variants' names in
    /// order: what the index it stores means.
    pub(crate) variants: EnumNames,
}

impl RecordLayout {
    fn of(derived: &viso_behavior::DerivedType) -> Result<RecordLayout, String> {
        let fields = derived
            .fields
            .iter()
            .map(|f| {
                kind_of(f.ty).map(|k| (&*f.name, k)).ok_or_else(|| {
                    format!(
                        "`{}.{}` has a type a component cannot hold",
                        derived.path, f.name
                    )
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        let variants = derived
            .fields
            .iter()
            .filter(|f| !f.variants.is_empty())
            .map(|f| {
                let names = f.variants.iter().map(|v| v.as_str().into()).collect();
                (f.name.as_str().into(), names)
            })
            .collect();
        Ok(RecordLayout {
            layout: Layout::new(&derived.path, &fields),
            variants,
        })
    }

    /// `value` as a record into `out`, padding as zeros.
    pub(crate) fn write(&self, value: &Value, out: &mut Vec<u8>) -> Result<(), NativeError> {
        out.clear();
        out.resize(self.layout.size as usize, 0);
        let Value::Agg(agg) = value else {
            return Err(self.mismatch());
        };
        self.write_fields(&agg.fields, out)
    }

    /// Writes the record of the field values `fields`, in declaration
    /// order, into `out`, as long as the record: padding is left as it is.
    pub(crate) fn write_fields(&self, fields: &[Value], out: &mut [u8]) -> Result<(), NativeError> {
        if fields.len() != self.layout.fields.len() || out.len() != self.layout.size as usize {
            return Err(self.mismatch());
        }
        for (f, v) in self.layout.fields.iter().zip(fields) {
            let at = &mut out[f.offset as usize..(f.offset + f.kind.size()) as usize];
            write_field(f.kind, v, at).ok_or_else(|| self.mismatch())?;
        }
        Ok(())
    }

    /// The record value of `bytes`.
    pub(crate) fn read(&self, bytes: &[u8]) -> Value {
        Value::Agg(viso_behavior::Agg::of(
            0,
            self.layout
                .fields
                .iter()
                .map(|f| read_field(f.kind, &bytes[f.offset as usize..])),
        ))
    }

    fn mismatch(&self) -> NativeError {
        NativeError::new(format!("a value is not a `{}`", self.layout.name))
    }
}

fn floats(v: &Value, out: &mut [u8]) -> Option<()> {
    let Value::Agg(agg) = v else {
        return None;
    };
    if agg.fields.len() * 4 != out.len() {
        return None;
    }
    for (c, at) in agg.fields.iter().zip(out.as_chunks_mut::<4>().0) {
        *at = (c.as_float()? as f32).to_ne_bytes();
    }
    Some(())
}

fn write_field(kind: FieldKind, v: &Value, out: &mut [u8]) -> Option<()> {
    match kind {
        FieldKind::Bool => out[0] = u8::from(v.as_int()? != 0),
        FieldKind::I64 => out.copy_from_slice(&v.as_int()?.to_ne_bytes()),
        FieldKind::I32 => out.copy_from_slice(&i32::try_from(v.as_int()?).ok()?.to_ne_bytes()),
        FieldKind::U32 => out.copy_from_slice(&u32::try_from(v.as_int()?).ok()?.to_ne_bytes()),
        FieldKind::U64 => out.copy_from_slice(&(v.as_int()? as u64).to_ne_bytes()),
        FieldKind::F32 => out.copy_from_slice(&(v.as_float()? as f32).to_ne_bytes()),
        FieldKind::F64 => out.copy_from_slice(&v.as_float()?.to_ne_bytes()),
        FieldKind::Entity => {
            let id = EntityId::from_value(v)?;
            out[..4].copy_from_slice(&id.index().to_ne_bytes());
            out[4..].copy_from_slice(&id.generation().to_ne_bytes());
        }
        FieldKind::Vec2 | FieldKind::Vec3 | FieldKind::Vec4 | FieldKind::Quat => floats(v, out)?,
        FieldKind::Asset => out.copy_from_slice(&ModelRef::from_value(v)?.0.to_ne_bytes()),
        _ => return None,
    }
    Some(())
}

pub(super) fn read_field(kind: FieldKind, at: &[u8]) -> Value {
    let f32_at = |i: usize| {
        Value::Float(f64::from(f32::from_ne_bytes(
            at[i * 4..i * 4 + 4].try_into().expect("4 bytes"),
        )))
    };
    let u32_at = |i: usize| u32::from_ne_bytes(at[i * 4..i * 4 + 4].try_into().expect("4 bytes"));
    match kind {
        FieldKind::Bool => Value::Int(i64::from(at[0])),
        FieldKind::I64 => Value::Int(i64::from_ne_bytes(at[..8].try_into().expect("8 bytes"))),
        FieldKind::I32 => Value::Int(i64::from(u32_at(0) as i32)),
        FieldKind::U32 => Value::Int(i64::from(u32_at(0))),
        FieldKind::U64 => {
            Value::Int(u64::from_ne_bytes(at[..8].try_into().expect("8 bytes")) as i64)
        }
        FieldKind::F32 => f32_at(0),
        FieldKind::F64 => Value::Float(f64::from_ne_bytes(at[..8].try_into().expect("8 bytes"))),
        FieldKind::Entity => EntityId::new(u32_at(0), u32_at(1)).into_value(),
        FieldKind::Vec2 | FieldKind::Vec3 | FieldKind::Vec4 | FieldKind::Quat => {
            let n = kind.size() as usize / 4;
            Value::Agg(viso_behavior::Agg::of(0, (0..n).map(f32_at)))
        }
        FieldKind::Asset => {
            ModelRef(u64::from_ne_bytes(at[..8].try_into().expect("8 bytes"))).into_value()
        }
        _ => Value::Nil,
    }
}

/// The package's component and event records, bound to the store: each
/// derive's in key order, so a key is an index.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Records {
    pub(crate) components: Vec<(ComponentId, Rc<RecordLayout>)>,
    pub(crate) events: Vec<(EventId, Rc<RecordLayout>)>,
    /// The module's column kernels.
    pub(crate) kernels: Vec<viso_behavior::kernel::Kernel>,
    /// The hash of what the component records' enum fields' indices mean:
    /// each such field's variants by name, in order.
    pub(crate) variants: u64,
}

impl Records {
    /// Binds the records of `module` to `store`: registers the ones it
    /// lacks and retypes, by field name, the ones it holds laid out
    /// otherwise.
    pub(crate) fn bind(module: &Module, store: &mut Store) -> Result<Records, String> {
        let components: Vec<RecordLayout> = module
            .derived_of(COMPONENT_DERIVE)
            .map(RecordLayout::of)
            .collect::<Result<_, _>>()?;
        let events: Vec<RecordLayout> = module
            .derived_of(EVENT_DERIVE)
            .map(RecordLayout::of)
            .collect::<Result<_, _>>()?;
        let changed_c: Vec<Layout> = components
            .iter()
            .filter(|r| {
                store
                    .component_named(&r.layout.name)
                    .is_some_and(|c| *store.layout(c) != r.layout)
            })
            .map(|r| r.layout.clone())
            .collect();
        let changed_e: Vec<Layout> = events
            .iter()
            .filter(|r| {
                store
                    .event_named(&r.layout.name)
                    .is_some_and(|e| *store.event_layout(e) != r.layout)
            })
            .map(|r| r.layout.clone())
            .collect();
        // A Rust component or event reads its rows by its type's layout: a
        // record of its name laid out otherwise conflicts with it.
        let rust = changed_c
            .iter()
            .filter(|l| {
                store
                    .component_named(&l.name)
                    .is_some_and(|c| store.is_rust_component(c))
            })
            .chain(changed_e.iter().filter(|l| {
                store
                    .event_named(&l.name)
                    .is_some_and(|e| store.is_rust_event(e))
            }))
            .next();
        if let Some(l) = rust {
            return Err(format!(
                "`{}` is a Rust type's: its record cannot change its fields while the game runs",
                l.name
            ));
        }
        if !changed_c.is_empty() || !changed_e.is_empty() {
            *store = store
                .retype(&changed_c, &changed_e)
                .map_err(|e| format!("the records did not convert: {e}"))?;
        }
        let mut variants = crate::storage::Hasher::new(0x7661_7269_616e_7473);
        for d in module.derived_of(COMPONENT_DERIVE) {
            for f in d.fields.iter().filter(|f| !f.variants.is_empty()) {
                variants.bytes(d.path.as_bytes());
                variants.bytes(f.name.as_bytes());
                variants.word(f.variants.len() as u64);
                for v in &f.variants {
                    variants.bytes(v.as_bytes());
                    variants.word(0);
                }
            }
        }
        let mut records = Records {
            kernels: module.kernels().to_vec(),
            variants: variants.finish(),
            ..Records::default()
        };
        for r in components {
            let c = store
                .register_layout(r.layout.clone())
                .map_err(|e| format!("`{}`: {e}", r.layout.name))?;
            records.components.push((c, Rc::new(r)));
        }
        for r in events {
            let e = store
                .register_event_layout(r.layout.clone())
                .map_err(|e| format!("`{}`: {e}", r.layout.name))?;
            records.events.push((e, Rc::new(r)));
        }
        Ok(records)
    }

    /// Rewrites, by name, the index each component's and event's enum
    /// field stores where the store's rows and events meant another order of
    /// its variants, then records `self`'s as what they mean: a variant the
    /// field no longer has is its first. How many values it rewrote.
    fn remap_variants(&self, store: &mut Store) -> usize {
        let components: Vec<_> = self
            .components
            .iter()
            .map(|(c, r)| (*c, r.variants.clone()))
            .collect();
        let events: Vec<_> = self
            .events
            .iter()
            .map(|(e, r)| (*e, r.variants.clone()))
            .collect();
        store.remap_enums(&components, &events)
    }
}

impl GameWorld {
    /// The hash of the layouts a page image of this world is written in:
    /// the store's built-in component and event layouts and the module's
    /// records (not the plugins', registered after them), field by field
    /// with their widths and places, and what the bound records' enum
    /// fields' indices mean.
    pub fn layouts_hash(&self) -> u64 {
        let mut h = crate::storage::Hasher::new(0x6c61_796f_7574_7332);
        let store = self.store.borrow();
        let prefix = self.layout_prefix.get().unwrap_or(store.layout_counts());
        h.word(store.layouts_hash_upto(prefix));
        h.word(self.records.borrow().variants);
        h.finish()
    }

    /// Binds `module`'s component and event records to the store,
    /// registering the ones it lacks and retyping the ones whose fields
    /// changed.
    ///
    /// # Errors
    ///
    /// A record field of a type a component cannot hold, or a name a Rust
    /// component holds with another layout.
    pub(crate) fn bind_records(&self, module: &Module) -> Result<(), String> {
        let before = self.store.borrow().layout_counts();
        let records = Records::bind(module, &mut self.store.borrow_mut())?;
        records.remap_variants(&mut self.store.borrow_mut());
        {
            // The plugins' components and resources after the records. A
            // rebind that registers no record keeps the records' prefix;
            // one that does registers them after the plugins', so its page
            // images are written in all of them.
            let mut store = self.store.borrow_mut();
            let after = store.layout_counts();
            if after != before || self.layout_prefix.get().is_none() {
                self.layout_prefix.set(Some(after));
            }
            for init in self.inits.borrow().iter() {
                init(&mut store);
            }
        }
        *self.records.borrow_mut() = records;
        *self.bound.borrow_mut() = Some(self.store.borrow().registry.clone());
        self.kernels.borrow_mut().clear();
        self.templates.borrow_mut().clear();
        self.cell_size
            .set(module.cell_size().map(viso_behavior::CellSize::get));
        self.rebind_commands();
        Ok(())
    }

    /// Whether the records bound last are bound to the store's registry as
    /// it is: a store restored from a snapshot of this build shares it, and
    /// binding them again would change nothing.
    pub(crate) fn records_bound(&self) -> bool {
        self.bound
            .borrow()
            .as_ref()
            .is_some_and(|r| Arc::ptr_eq(r, &self.store.borrow().registry))
    }

    pub(super) fn component_of(
        &self,
        key: usize,
    ) -> Result<(ComponentId, Rc<RecordLayout>), NativeError> {
        self.records
            .borrow()
            .components
            .get(key)
            .cloned()
            .ok_or_else(|| NativeError::new("the component record is not bound to this world"))
    }

    /// Component `key`'s id and record, borrowed: a hot write takes no
    /// count of the record.
    fn component_ref(
        &self,
        key: usize,
    ) -> Result<core::cell::Ref<'_, (ComponentId, Rc<RecordLayout>)>, NativeError> {
        core::cell::Ref::filter_map(self.records.borrow(), |r| r.components.get(key))
            .map_err(|_| NativeError::new("the component record is not bound to this world"))
    }

    fn event_ref(
        &self,
        key: usize,
    ) -> Result<core::cell::Ref<'_, (EventId, Rc<RecordLayout>)>, NativeError> {
        core::cell::Ref::filter_map(self.records.borrow(), |r| r.events.get(key))
            .map_err(|_| NativeError::new("the event record is not bound to this world"))
    }

    fn event_of(&self, key: usize) -> Result<(EventId, Rc<RecordLayout>), NativeError> {
        self.records
            .borrow()
            .events
            .get(key)
            .cloned()
            .ok_or_else(|| NativeError::new("the event record is not bound to this world"))
    }

    /// Writes the record of `value` as component `key`'s into `out`, for a
    /// spawn; the component.
    pub(crate) fn record_into(
        &self,
        key: usize,
        value: &Value,
        out: &mut Vec<u8>,
    ) -> Result<ComponentId, NativeError> {
        let (c, layout) = self.component_of(key)?;
        layout.write(value, out)?;
        Ok(c)
    }

    /// Sets `id`'s component of record `key` to `value`: in place if it
    /// holds one, else at the commit.
    fn set_record(&self, key: usize, id: EntityId, value: &Value) -> Result<(), NativeError> {
        let record = self.component_ref(key)?;
        let (c, layout) = (record.0, &record.1);
        let mut bytes = self.scratch.take();
        let done = layout
            .write(value, &mut bytes)
            .and_then(|()| self.set_bytes(c, id, &bytes, None));
        self.scratch.replace(bytes);
        done
    }

    /// Sets `id`'s `c` to the record `bytes`: in place if it holds one,
    /// found at row `at` of its table when that row is `id`'s, else at the
    /// commit.
    pub(super) fn set_bytes(
        &self,
        c: ComponentId,
        id: EntityId,
        bytes: &[u8],
        at: Option<(u32, u32)>,
    ) -> Result<(), NativeError> {
        let writer = self.writer()?;
        let in_place = self.with_txn(|txn| match at {
            Some((t, row)) => txn.set_record_at(t, row, id, c, bytes),
            None => txn.set_record(id, c, bytes),
        });
        if !in_place {
            self.with_commands(writer, |commands| {
                commands
                    .insert_record(id, c, bytes)
                    .map_err(|e| NativeError::new(format!("{e}")))
            })?;
        }
        Ok(())
    }

    /// Removes `id`'s component of record `key` at the commit.
    fn unset_record(&self, key: usize, id: EntityId) -> Result<(), NativeError> {
        let writer = self.writer()?;
        let c = self.component_ref(key)?.0;
        self.with_commands(writer, |commands| {
            commands.remove_component(id, c);
            Ok(())
        })
    }

    /// `id`'s component of record `key`, `Nil` without one.
    fn get_record(&self, key: usize, id: EntityId) -> Result<Value, NativeError> {
        let record = self.component_ref(key)?;
        let (c, layout) = (record.0, &record.1);
        let mut bytes = self.scratch.take();
        bytes.resize(layout.layout.size as usize, 0);
        let value = match self.store.borrow().read_record(id, c, &mut bytes) {
            true => layout.read(&bytes),
            false => Value::Nil,
        };
        self.scratch.replace(bytes);
        Ok(value)
    }

    fn has_record(&self, key: usize, id: EntityId) -> Result<bool, NativeError> {
        let c = self.component_ref(key)?.0;
        Ok(self.store.borrow().has_component(id, c))
    }

    /// Every entity holding the component of record `key` and its value, in
    /// query order.
    fn each_record(&self, key: usize) -> Result<Vec<(EntityId, Generic<0>)>, NativeError> {
        let (c, layout) = self.component_of(key)?;
        let store = self.store.borrow();
        let mut bytes = self.scratch.take();
        bytes.resize(layout.layout.size as usize, 0);
        let rows = store
            .matching(&[c], &[])
            .map(|t| store.table(t).len())
            .sum();
        let mut out = Vec::with_capacity(rows);
        for t in store.matching(&[c], &[]) {
            let table = store.table(t);
            for p in 0..table.pages() {
                for (r, &id) in table.entities(p).iter().enumerate() {
                    let value = match table.read_record(c, p, r, &mut bytes) {
                        true => layout.read(&bytes),
                        false => Value::record(viso_behavior::Fields::default()),
                    };
                    out.push((id, Generic(value)));
                }
            }
        }
        self.scratch.replace(bytes);
        Ok(out)
    }

    fn emit_record(&self, key: usize, value: &Value) -> Result<(), NativeError> {
        self.writer()?;
        let record = self.event_ref(key)?;
        let (e, layout) = (record.0, &record.1);
        let mut bytes = self.scratch.take();
        let done = layout.write(value, &mut bytes).and_then(|()| {
            match self.with_txn(|txn| txn.send_record(e, &bytes)) {
                true => Ok(()),
                false => Err(NativeError::new(format!(
                    "a value is not a `{}`",
                    layout.layout.name
                ))),
            }
        });
        self.scratch.replace(bytes);
        done
    }

    /// The events of record `key` a reader at the current moment reads: the
    /// ones sent from the same moment of the tick its hook last ran on (the
    /// tick before, for a hook of every tick) on, up to it.
    fn events_of_record(&self, key: usize) -> Result<Vec<Generic<0>>, NativeError> {
        let (e, layout) = self.event_of(key)?;
        let now = self.now();
        let (every, offset) = self.hook_rate.get();
        let from = Stamp::at(
            super::query::due_before(now.tick(), every, offset).unwrap_or(0),
            now.phase(),
            if now.phase() == super::COLLISION_PHASE {
                0
            } else {
                now.order()
            },
        );
        let after = Stamp(from.0.saturating_sub(1));
        let store = self.store.borrow();
        let mut out = Vec::new();
        let mut scratch = self.scratch.take();
        store.read_events(e, after, &mut scratch, |s, bytes| {
            if s < now {
                out.push(Generic(layout.read(bytes)));
            }
        });
        self.scratch.replace(scratch);
        Ok(out)
    }
}

const COMPONENT: &[TypeParam] = &[TypeParam::new("T", COMPONENT_DERIVE)];
const EVENT: &[TypeParam] = &[TypeParam::new("E", EVENT_DERIVE)];

/// The world's methods over component and event records.
pub(super) const RECORD_METHODS: [NativeFunction; 7] = [
    world(
        viso_behavior::native!(action "set" |_cx, this: Obj<GameWorld>, key: TypeKey<0>, id: EntityId, value: Generic<0>| -> () {
            this.set_record(key.0, id, &value.0)
        })
        .generic(COMPONENT).writes(0),
    ),
    world(
        viso_behavior::native!(action "unset" |_cx, this: Obj<GameWorld>, key: TypeKey<0>, id: EntityId| -> () {
            this.unset_record(key.0, id)
        })
        .generic(COMPONENT).writes(0),
    ),
    world(
        viso_behavior::native!(fn "get" |_cx, this: Obj<GameWorld>, key: TypeKey<0>, id: EntityId| -> Option<Generic<0>> {
            let value = this.get_record(key.0, id)?;
            Ok((!value.is_nil()).then_some(Generic(value)))
        })
        .generic(COMPONENT).reads(0),
    ),
    world(
        viso_behavior::native!(fn "has" |_cx, this: Obj<GameWorld>, key: TypeKey<0>, id: EntityId| -> bool {
            this.has_record(key.0, id)
        })
        .generic(COMPONENT).reads(0),
    ),
    world(
        viso_behavior::native!(fn "each" |_cx, this: Obj<GameWorld>, key: TypeKey<0>| -> Vec<(EntityId, Generic<0>)> {
            this.each_record(key.0)
        })
        .generic(COMPONENT).reads(0),
    ),
    world(
        viso_behavior::native!(action "emit" |_cx, this: Obj<GameWorld>, key: TypeKey<0>, value: Generic<0>| -> () {
            this.emit_record(key.0, &value.0)
        })
        .generic(EVENT).writes(0),
    ),
    world(
        viso_behavior::native!(fn "events" |_cx, this: Obj<GameWorld>, key: TypeKey<0>| -> Vec<Generic<0>> {
            this.events_of_record(key.0)
        })
        .generic(EVENT).reads(0),
    ),
];
