//! The registry: every component, resource and event type a store knows, in
//! registration order.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::any::{Any, TypeId};
use core::fmt;

use super::layout::{Component, Layout};
use super::{ComponentId, EventId, ResourceId};

/// A resource: world data that is not rows of a table, such as a system's
/// state, an engine's cache or a level's settings. It is copied on its
/// first write after a revision is taken.
pub trait Resource: Clone + Send + Sync + 'static {
    /// Its full name.
    const NAME: &'static str;

    /// Appends its canonical bytes, for snapshots and the world hash, and
    /// returns true. A resource that returns false (the default) is not
    /// saved: derived state, rebuilt after a restore.
    fn save(&self, out: &mut Vec<u8>) -> bool {
        let _ = out;
        false
    }

    /// It, from the bytes [`save`](Self::save) wrote; None if they are none
    /// of its.
    fn load(bytes: &[u8]) -> Option<Self> {
        let _ = bytes;
        None
    }

    /// A hash of what [`save`](Self::save) writes, when it has one cheaper
    /// than hashing those bytes (hashes it keeps of large parts): the same
    /// for two values that save alike, and `None` (the default) to hash the
    /// bytes. A resource that saves nothing returns `None`.
    fn digest(&self) -> Option<u64> {
        None
    }
}

/// A resource value of any type.
pub(crate) type AnyResource = Arc<dyn Any + Send + Sync>;

/// What the registry knows of a resource type.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ResourceInfo {
    pub(crate) name: &'static str,
    pub(crate) save: fn(&(dyn Any + Send + Sync), &mut Vec<u8>) -> bool,
    pub(crate) load: fn(&[u8]) -> Option<AnyResource>,
    pub(crate) digest: fn(&(dyn Any + Send + Sync)) -> Option<u64>,
}

fn digest_of<R: Resource>(value: &(dyn Any + Send + Sync)) -> Option<u64> {
    value.downcast_ref::<R>().and_then(R::digest)
}

fn save_as<R: Resource>(value: &(dyn Any + Send + Sync), out: &mut Vec<u8>) -> bool {
    value.downcast_ref::<R>().is_some_and(|r| r.save(out))
}

fn load_as<R: Resource>(bytes: &[u8]) -> Option<AnyResource> {
    R::load(bytes).map(|r| Arc::new(r) as AnyResource)
}

/// The largest record a component or event has; larger data is a resource.
pub const MAX_RECORD: u32 = 256;

/// Why a type cannot be registered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RegisterError {
    /// The store knows the name by another layout.
    Conflict {
        known: Box<Layout>,
        new: Box<Layout>,
    },
    /// The record is over [`MAX_RECORD`] bytes.
    TooLarge(Box<Layout>),
}

impl fmt::Display for RegisterError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RegisterError::Conflict { new, .. } => {
                write!(f, "`{}` is registered with another layout", new.name)
            }
            RegisterError::TooLarge(l) => write!(
                f,
                "`{}` is {} bytes, over the {MAX_RECORD} a record may have",
                l.name, l.size
            ),
        }
    }
}

impl core::error::Error for RegisterError {}

/// Layouts by name and by Rust type.
#[derive(Debug, Clone, Default)]
pub(crate) struct Kinds {
    pub(crate) layouts: Vec<Layout>,
    names: BTreeMap<Box<str>, u32>,
    types: BTreeMap<TypeId, u32>,
}

impl Kinds {
    fn register(&mut self, layout: Layout, ty: Option<TypeId>) -> Result<u32, RegisterError> {
        if layout.size > MAX_RECORD {
            return Err(RegisterError::TooLarge(Box::new(layout)));
        }
        let id = match self.names.get(&*layout.name) {
            Some(&id) if self.layouts[id as usize] == layout => id,
            Some(&id) => {
                return Err(RegisterError::Conflict {
                    known: Box::new(self.layouts[id as usize].clone()),
                    new: Box::new(layout),
                });
            }
            None => {
                let id = self.layouts.len() as u32;
                self.names.insert(layout.name.clone(), id);
                self.layouts.push(layout);
                id
            }
        };
        if let Some(ty) = ty {
            self.types.insert(ty, id);
        }
        Ok(id)
    }

    fn named(&self, name: &str) -> Option<u32> {
        self.names.get(name).copied()
    }

    fn typed(&self, ty: TypeId) -> Option<u32> {
        self.types.get(&ty).copied()
    }

    /// Whether a Rust type is registered as `id`: its layout is the type's.
    fn is_typed(&self, id: u32) -> bool {
        self.types.values().any(|&t| t == id)
    }

    /// Whether every id of `base` names here what it names there.
    fn extends(&self, base: &Kinds) -> bool {
        self.layouts.len() >= base.layouts.len()
            && self.layouts[..base.layouts.len()] == base.layouts[..]
            && base
                .types
                .iter()
                .all(|(t, id)| self.types.get(t) == Some(id))
    }
}

/// A record's payload-free enum fields, by field name, each with its
/// variants' names in order: what the index it stores means.
pub(crate) type EnumNames = Arc<[(Box<str>, Box<[Box<str>]>)]>;

#[derive(Debug, Clone, Default)]
pub(crate) struct Registry {
    pub(crate) components: Kinds,
    pub(crate) events: Kinds,
    /// What the indices each component's enum fields store mean, by
    /// component: the variants by name of each such field, as the records
    /// bound to the store last said. A snapshot keeps the meaning of its rows.
    pub(crate) enum_names: BTreeMap<u32, EnumNames>,
    /// The same for each event's enum fields, by event.
    pub(crate) event_enum_names: BTreeMap<u32, EnumNames>,
    /// The components whose rows carry stamps.
    pub(crate) tracked: Vec<bool>,
    pub(crate) resources: Vec<ResourceInfo>,
    resource_types: BTreeMap<TypeId, u32>,
}

impl Registry {
    pub(crate) fn register_component(
        &mut self,
        layout: Layout,
        ty: Option<TypeId>,
    ) -> Result<ComponentId, RegisterError> {
        self.components.register(layout, ty).map(ComponentId)
    }

    pub(crate) fn register_event(
        &mut self,
        layout: Layout,
        ty: Option<TypeId>,
    ) -> Result<EventId, RegisterError> {
        self.events.register(layout, ty).map(EventId)
    }

    pub(crate) fn register_resource<R: Resource>(&mut self) -> ResourceId {
        let next = self.resources.len() as u32;
        let id = *self.resource_types.entry(TypeId::of::<R>()).or_insert(next);
        if id == next {
            self.resources.push(ResourceInfo {
                name: R::NAME,
                save: save_as::<R>,
                load: load_as::<R>,
                digest: digest_of::<R>,
            });
        }
        ResourceId(id)
    }

    pub(crate) fn component<T: Component>(&self) -> Option<ComponentId> {
        self.components.typed(TypeId::of::<T>()).map(ComponentId)
    }

    pub(crate) fn component_typed(&self, ty: TypeId) -> Option<ComponentId> {
        self.components.typed(ty).map(ComponentId)
    }

    pub(crate) fn component_named(&self, name: &str) -> Option<ComponentId> {
        self.components.named(name).map(ComponentId)
    }

    /// Whether `c` is a Rust component, whose layout a type fixes.
    pub(crate) fn is_rust_component(&self, c: ComponentId) -> bool {
        self.components.is_typed(c.0)
    }

    /// Whether `e` is a Rust event, whose layout a type fixes.
    pub(crate) fn is_rust_event(&self, e: EventId) -> bool {
        self.events.is_typed(e.0)
    }

    pub(crate) fn event<E: Component>(&self) -> Option<EventId> {
        self.events.typed(TypeId::of::<E>()).map(EventId)
    }

    pub(crate) fn event_named(&self, name: &str) -> Option<EventId> {
        self.events.named(name).map(EventId)
    }

    pub(crate) fn resource<R: Resource>(&self) -> Option<ResourceId> {
        self.resource_types
            .get(&TypeId::of::<R>())
            .copied()
            .map(ResourceId)
    }

    pub(crate) fn resource_named(&self, name: &str) -> Option<ResourceId> {
        self.resources
            .iter()
            .position(|r| r.name == name)
            .map(|i| ResourceId(i as u32))
    }

    pub(crate) fn is_tracked(&self, c: ComponentId) -> bool {
        self.tracked.get(c.0 as usize).copied().unwrap_or(false)
    }

    /// The components tracked.
    pub(crate) fn tracked(&self) -> impl Iterator<Item = ComponentId> + '_ {
        self.tracked
            .iter()
            .enumerate()
            .filter(|&(_, &t)| t)
            .map(|(c, _)| ComponentId(c as u32))
    }

    pub(crate) fn track(&mut self, c: ComponentId) {
        if self.tracked.len() <= c.0 as usize {
            self.tracked.resize(c.0 as usize + 1, false);
        }
        self.tracked[c.0 as usize] = true;
    }

    /// Whether every component, event and resource id of `base` names here
    /// what it names there, tracked where it is tracked there: what a
    /// system bound to `base` reads by may read this.
    pub(crate) fn extends(&self, base: &Registry) -> bool {
        self.components.extends(&base.components)
            && self.events.extends(&base.events)
            && self.resources.len() >= base.resources.len()
            && base
                .resource_types
                .iter()
                .all(|(t, id)| self.resource_types.get(t) == Some(id))
            && base
                .tracked
                .iter()
                .enumerate()
                .all(|(c, &t)| !t || self.is_tracked(ComponentId(c as u32)))
    }

    pub(crate) fn layout(&self, c: ComponentId) -> &Layout {
        &self.components.layouts[c.0 as usize]
    }

    pub(crate) fn event_layout(&self, e: EventId) -> &Layout {
        &self.events.layouts[e.0 as usize]
    }
}
