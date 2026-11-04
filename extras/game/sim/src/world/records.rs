//! The package's records as components and events: a record deriving
//! `Component` is a component type of the world's store and one deriving
//! `Event` an event type, each named by its path, so Rust systems find
//! them by name. `.vs` code reads them committed and writes them through
//! the world's commands, as it does bodies:
//!
//! ```viso
//! @derive(Component)
//! record Health { hp: I64 }
//!
//! world.set(id, Health { hp: 3 })
//! if let Some(h) = world.get::<Health>(id) { .. }
//! for (id, h) in world.each::<Health>() { .. }
//! ```

use alloc::boxed::Box;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;

use viso_behavior::native::{
    Generic, NativeError, NativeFunction, NativeValue, Obj, SchemaTy, TypeKey, TypeParam,
    VEC2_PATH, VEC3_PATH,
};
use viso_behavior::{Aggregate, Module, Value};

use super::{EntityId, GameWorld, world};
use crate::ecs::{ComponentId, ComponentStore, EventId, FieldKind, Query, Token};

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
];

/// A field's type: what columns it takes and how its value converts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FieldTy {
    Bool,
    I64,
    F32,
    F64,
    Entity,
    Vec2,
    Vec3,
}

impl FieldTy {
    fn of(index: u8) -> Option<FieldTy> {
        Some(match index {
            0 => FieldTy::Bool,
            1 => FieldTy::I64,
            2 => FieldTy::F32,
            3 => FieldTy::F64,
            4 => FieldTy::Entity,
            5 => FieldTy::Vec2,
            6 => FieldTy::Vec3,
            _ => return None,
        })
    }

    /// Its columns: a suffix of the field's name and a kind each.
    fn columns(self) -> &'static [(&'static str, FieldKind)] {
        match self {
            FieldTy::Bool => &[("", FieldKind::Bool)],
            FieldTy::I64 => &[("", FieldKind::I64)],
            FieldTy::F32 => &[("", FieldKind::F32)],
            FieldTy::F64 => &[("", FieldKind::F64)],
            FieldTy::Entity => &[("", FieldKind::Entity)],
            FieldTy::Vec2 => &[(".x", FieldKind::F32), (".y", FieldKind::F32)],
            FieldTy::Vec3 => &[
                (".x", FieldKind::F32),
                (".y", FieldKind::F32),
                (".z", FieldKind::F32),
            ],
        }
    }

    /// Appends `value`'s tokens; `None` when it is not of this type.
    fn write(self, value: &Value, out: &mut Vec<Token>) -> Option<()> {
        match self {
            FieldTy::Bool => out.push(Token::Bool(value.as_int()? != 0)),
            FieldTy::I64 => out.push(Token::I64(value.as_int()?)),
            FieldTy::F32 => out.push(Token::F32(value.as_float()? as f32)),
            FieldTy::F64 => out.push(Token::F64(value.as_float()?)),
            FieldTy::Entity => out.push(Token::Entity(EntityId::from_value(value)?)),
            FieldTy::Vec2 | FieldTy::Vec3 => {
                let Value::Agg(agg) = value else {
                    return None;
                };
                if agg.fields.len() != self.columns().len() {
                    return None;
                }
                for c in &agg.fields {
                    out.push(Token::F32(c.as_float()? as f32));
                }
            }
        }
        Some(())
    }

    /// The value of the tokens it took at the front of `tokens`.
    fn read(self, tokens: &[Token]) -> Value {
        let float = |t: &Token| match *t {
            Token::F32(x) => Value::Float(f64::from(x)),
            _ => Value::Nil,
        };
        match (self, tokens.first()) {
            (FieldTy::Bool, Some(&Token::Bool(b))) => Value::Int(i64::from(b)),
            (FieldTy::I64, Some(&Token::I64(i))) => Value::Int(i),
            (FieldTy::F32, Some(t)) => float(t),
            (FieldTy::F64, Some(&Token::F64(x))) => Value::Float(x),
            (FieldTy::Entity, Some(&Token::Entity(id))) => id.into_value(),
            (FieldTy::Vec2 | FieldTy::Vec3, _) => Value::Agg(Rc::new(Aggregate {
                tag: 0,
                fields: tokens[..self.columns().len()].iter().map(float).collect(),
            })),
            _ => Value::Nil,
        }
    }
}

/// How a record's values lay out as tokens.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Layout {
    path: Box<str>,
    fields: Box<[FieldTy]>,
}

impl Layout {
    fn of(module: &viso_behavior::DerivedType) -> Result<Layout, String> {
        let fields = module
            .fields
            .iter()
            .map(|f| {
                FieldTy::of(f.ty).ok_or_else(|| {
                    format!(
                        "`{}.{}` has a type a component cannot hold",
                        module.path, f.name
                    )
                })
            })
            .collect::<Result<_, _>>()?;
        Ok(Layout {
            path: (*module.path).into(),
            fields,
        })
    }

    /// The store's columns for `derived`'s fields.
    fn columns(derived: &viso_behavior::DerivedType, layout: &Layout) -> Vec<(String, FieldKind)> {
        let mut out = Vec::new();
        for (field, ty) in derived.fields.iter().zip(&layout.fields) {
            for &(suffix, kind) in ty.columns() {
                out.push((format!("{}{suffix}", field.name), kind));
            }
        }
        out
    }

    /// `value`'s tokens into `out`.
    fn write(&self, value: &Value, out: &mut Vec<Token>) -> Result<(), NativeError> {
        out.clear();
        let Value::Agg(agg) = value else {
            return Err(self.mismatch());
        };
        if agg.fields.len() != self.fields.len() {
            return Err(self.mismatch());
        }
        for (ty, field) in self.fields.iter().zip(&agg.fields) {
            ty.write(field, out).ok_or_else(|| self.mismatch())?;
        }
        Ok(())
    }

    /// The record value of `tokens`.
    fn read(&self, mut tokens: &[Token]) -> Value {
        let fields: viso_behavior::Fields = self
            .fields
            .iter()
            .map(|ty| {
                let n = ty.columns().len().min(tokens.len());
                let value = ty.read(&tokens[..n]);
                tokens = &tokens[n..];
                value
            })
            .collect();
        Value::record(fields)
    }

    fn mismatch(&self) -> NativeError {
        NativeError::new(format!("a value is not a `{}`", self.path))
    }
}

/// The package's component and event records, bound to the store: each
/// derive's in key order, so a key is an index.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Records {
    components: Vec<(ComponentId, Rc<Layout>)>,
    events: Vec<(EventId, Rc<Layout>)>,
}

impl Records {
    /// The records of `module`, if `store` registers each with its fields.
    fn find(module: &Module, store: &ComponentStore) -> Result<Option<Records>, String> {
        let mut records = Records::default();
        for d in module.derived_of(COMPONENT_DERIVE) {
            let layout = Layout::of(d)?;
            let Some(id) = store.component(&d.path) else {
                return Ok(None);
            };
            if !same(&store.info(id).fields, &Layout::columns(d, &layout)) {
                return Ok(None);
            }
            records.components.push((id, Rc::new(layout)));
        }
        for d in module.derived_of(EVENT_DERIVE) {
            let layout = Layout::of(d)?;
            let Some(id) = store.event(&d.path) else {
                return Ok(None);
            };
            if !same(&store.event_info(id).fields, &Layout::columns(d, &layout)) {
                return Ok(None);
            }
            records.events.push((id, Rc::new(layout)));
        }
        Ok(Some(records))
    }

    /// Registers the records of `module` `store` lacks, in key order, and
    /// retypes the ones it holds with other fields: a field keeps the old
    /// field of its name ([`ComponentStore::retype`]).
    fn register(module: &Module, store: &mut ComponentStore) -> Result<(), String> {
        for d in module.derived_of(COMPONENT_DERIVE) {
            let columns = Layout::columns(d, &Layout::of(d)?);
            let fields: Vec<(&str, FieldKind)> =
                columns.iter().map(|(n, k)| (n.as_str(), *k)).collect();
            match store.component(&d.path) {
                Some(id) if !same(&store.info(id).fields, &columns) => store.retype(id, &fields),
                Some(_) => {}
                None => {
                    store
                        .register(&d.path, &fields)
                        .map_err(|_| format!("`{}` is registered twice", d.path))?;
                }
            }
        }
        for d in module.derived_of(EVENT_DERIVE) {
            let columns = Layout::columns(d, &Layout::of(d)?);
            let fields: Vec<(&str, FieldKind)> =
                columns.iter().map(|(n, k)| (n.as_str(), *k)).collect();
            match store.event(&d.path) {
                Some(id) if !same(&store.event_info(id).fields, &columns) => {
                    store.retype_event(id, &fields)
                }
                Some(_) => {}
                None => {
                    store
                        .register_event(&d.path, &fields)
                        .map_err(|_| format!("`{}` is registered twice", d.path))?;
                }
            }
        }
        Ok(())
    }
}

fn same(registered: &[(String, FieldKind)], columns: &[(String, FieldKind)]) -> bool {
    registered == columns
}

impl GameWorld {
    /// Binds `module`'s component and event records to the store,
    /// registering the ones it lacks and retyping the ones whose fields
    /// changed: a store already holding them all as they are is left
    /// untouched.
    ///
    /// # Errors
    ///
    /// A record field of a type a component cannot hold.
    pub(crate) fn bind_records(&self, module: &Module) -> Result<(), String> {
        let found = Records::find(module, &self.components.borrow())?;
        let records = match found {
            Some(records) => records,
            None => {
                self.with_components_mut(|store| Records::register(module, store))?;
                Records::find(module, &self.components.borrow())?
                    .ok_or_else(|| String::from("the store lost a record it registered"))?
            }
        };
        *self.records.borrow_mut() = records;
        Ok(())
    }

    /// The components the module's records are bound to.
    pub(crate) fn record_components(&self) -> Vec<ComponentId> {
        self.records
            .borrow()
            .components
            .iter()
            .map(|&(id, _)| id)
            .collect()
    }

    fn component_of(&self, key: usize) -> Result<(ComponentId, Rc<Layout>), NativeError> {
        self.records
            .borrow()
            .components
            .get(key)
            .cloned()
            .ok_or_else(|| NativeError::new("the component record is not bound to this world"))
    }

    fn event_of(&self, key: usize) -> Result<(EventId, Rc<Layout>), NativeError> {
        self.records
            .borrow()
            .events
            .get(key)
            .cloned()
            .ok_or_else(|| NativeError::new("the event record is not bound to this world"))
    }

    /// Buffers `value` as `id`'s component of record `key`, adding or
    /// replacing it.
    fn set_record(&self, key: usize, id: EntityId, value: &Value) -> Result<(), NativeError> {
        let system = self.writer()?;
        let (component, layout) = self.component_of(key)?;
        let mut tokens = self.record_tokens.take();
        let done = layout.write(value, &mut tokens).and_then(|()| {
            self.with_commands(|store, commands| {
                commands
                    .writer(store, system)
                    .insert(id, component, &tokens)
                    .map_err(|e| NativeError::new(format!("{e:?}")))
            })
        });
        self.record_tokens.replace(tokens);
        done
    }

    /// Buffers the removal of `id`'s component of record `key`.
    fn unset_record(&self, key: usize, id: EntityId) -> Result<(), NativeError> {
        let system = self.writer()?;
        let (component, _) = self.component_of(key)?;
        self.with_commands(|store, commands| commands.writer(store, system).remove(id, component));
        Ok(())
    }

    /// `id`'s committed component of record `key`, `Nil` without one.
    fn get_record(&self, key: usize, id: EntityId) -> Result<Value, NativeError> {
        let (component, layout) = self.component_of(key)?;
        let mut tokens = self.record_tokens.take();
        let value = if self.components().read(id, component, &mut tokens) {
            layout.read(&tokens)
        } else {
            Value::Nil
        };
        self.record_tokens.replace(tokens);
        Ok(value)
    }

    fn has_record(&self, key: usize, id: EntityId) -> Result<bool, NativeError> {
        let (component, _) = self.component_of(key)?;
        Ok(self.components().has(id, component))
    }

    /// Every entity holding the component of record `key` and its value, in
    /// query order.
    fn each_record(&self, key: usize) -> Result<Vec<(EntityId, Generic<0>)>, NativeError> {
        let (component, layout) = self.component_of(key)?;
        let store = self.components();
        let mut query = Query::new(&[component], &[]);
        let mut tokens = Vec::new();
        let mut out = Vec::with_capacity(query.count(&store));
        for chunk in query.chunks(&store) {
            for (row, &id) in chunk.entities().iter().enumerate() {
                if chunk.read_row(component, row, &mut tokens) {
                    out.push((id, Generic(layout.read(&tokens))));
                }
            }
        }
        Ok(out)
    }

    fn emit_record(&self, key: usize, value: &Value) -> Result<(), NativeError> {
        let system = self.writer()?;
        let (event, layout) = self.event_of(key)?;
        let mut tokens = self.record_tokens.take();
        let done = layout.write(value, &mut tokens).and_then(|()| {
            self.with_commands(|store, commands| {
                commands
                    .writer(store, system)
                    .emit(event, &tokens)
                    .map_err(|e| NativeError::new(format!("{e:?}")))
            })
        });
        self.record_tokens.replace(tokens);
        done
    }

    /// The events of record `key` a reader at the current moment reads: the
    /// ones that landed in the tick before it.
    fn events_of_record(&self, key: usize) -> Result<Vec<Generic<0>>, NativeError> {
        let (event, layout) = self.event_of(key)?;
        let now = self.moment();
        let store = self.components();
        Ok(store
            .events(event, now.tick_before(), now)
            .map(|tokens| Generic(layout.read(tokens)))
            .collect())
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
        .generic(COMPONENT),
    ),
    world(
        viso_behavior::native!(action "unset" |_cx, this: Obj<GameWorld>, key: TypeKey<0>, id: EntityId| -> () {
            this.unset_record(key.0, id)
        })
        .generic(COMPONENT),
    ),
    world(
        viso_behavior::native!(fn "get" |_cx, this: Obj<GameWorld>, key: TypeKey<0>, id: EntityId| -> Option<Generic<0>> {
            let value = this.get_record(key.0, id)?;
            Ok((!value.is_nil()).then_some(Generic(value)))
        })
        .generic(COMPONENT),
    ),
    world(
        viso_behavior::native!(fn "has" |_cx, this: Obj<GameWorld>, key: TypeKey<0>, id: EntityId| -> bool {
            this.has_record(key.0, id)
        })
        .generic(COMPONENT),
    ),
    world(
        viso_behavior::native!(fn "each" |_cx, this: Obj<GameWorld>, key: TypeKey<0>| -> Vec<(EntityId, Generic<0>)> {
            this.each_record(key.0)
        })
        .generic(COMPONENT),
    ),
    world(
        viso_behavior::native!(action "emit" |_cx, this: Obj<GameWorld>, key: TypeKey<0>, value: Generic<0>| -> () {
            this.emit_record(key.0, &value.0)
        })
        .generic(EVENT),
    ),
    world(
        viso_behavior::native!(fn "events" |_cx, this: Obj<GameWorld>, key: TypeKey<0>| -> Vec<Generic<0>> {
            this.events_of_record(key.0)
        })
        .generic(EVENT),
    ),
];
