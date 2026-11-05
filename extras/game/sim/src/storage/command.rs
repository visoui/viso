//! Structural commands: spawns, despawns and components set or unset, held
//! until the store commits them. Writes to existing components go in place;
//! only what changes the tables waits for a commit.

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::any::TypeId;
use core::fmt;
use core::mem::MaybeUninit;

use super::layout::{Component, Layout, valid_record};
use super::registry::Registry;
use super::{Bundle, BundleSink, ComponentId};
use crate::EntityId;

/// The writers a commit can hold.
pub const MAX_WRITERS: u32 = 1 << 16;
const PENDING_TOP: u32 = u32::MAX;
/// The lowest generation a pending id takes: writer `w`'s `n`th spawn is
/// `(n, PENDING_TOP - w)` until its commit.
pub(crate) const PENDING_FLOOR: u32 = PENDING_TOP - MAX_WRITERS + 1;

/// Whether `id` is a spawn's id before its commit.
pub fn is_pending(id: EntityId) -> bool {
    id.generation() >= PENDING_FLOOR
}

/// The first id a component the registry lacks takes in a writer's
/// commands until the commit registers it.
const UNREGISTERED: u32 = u32::MAX - 0xffff;

/// No entity: what a pending id of another writer resolves to.
pub(crate) const NOBODY: EntityId = EntityId::new(u32::MAX, 0);

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Op {
    /// The spawn's parts are `parts[from..to]`; its id the reservation
    /// `reserved`, or a new one if that is [`NOBODY`].
    Spawn {
        from: u32,
        to: u32,
        reserved: EntityId,
    },
    Despawn(EntityId),
    /// The record starts at byte `at`.
    Insert {
        id: EntityId,
        component: ComponentId,
        at: u32,
    },
    Remove {
        id: EntityId,
        component: ComponentId,
    },
}

/// A command naming bytes that are no record of its component.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidRecord(pub ComponentId);

impl fmt::Display for InvalidRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "the bytes are no record of component {}", self.0.0)
    }
}

impl core::error::Error for InvalidRecord {}

/// One writer's structural commands, in the order it wrote them.
pub struct Commands {
    pub(crate) registry: Arc<Registry>,
    pub(crate) writer: u32,
    pub(crate) ops: Vec<Op>,
    /// Each spawn part: its component and where its record starts.
    pub(crate) parts: Vec<(ComponentId, u32)>,
    pub(crate) bytes: Vec<MaybeUninit<u8>>,
    pub(crate) spawns: u32,
    /// What the last commit made of each spawn.
    pub(crate) spawned: Vec<EntityId>,
    /// The Rust components its commands name that the registry lacked, the
    /// `k`th as `ComponentId(UNREGISTERED + k)`: the commit registers them.
    pub(crate) unregistered: Vec<(TypeId, Layout)>,
}

impl Commands {
    pub(crate) fn new(registry: Arc<Registry>, writer: u32) -> Commands {
        assert!(writer < MAX_WRITERS, "writer {writer} out of range");
        Commands {
            registry,
            writer,
            ops: Vec::new(),
            parts: Vec::new(),
            bytes: Vec::new(),
            spawns: 0,
            spawned: Vec::new(),
            unregistered: Vec::new(),
        }
    }

    pub fn writer(&self) -> u32 {
        self.writer
    }

    pub fn is_empty(&self) -> bool {
        self.ops.is_empty()
    }

    /// The entities the last commit spawned for this writer, in spawn order.
    pub fn spawned(&self) -> &[EntityId] {
        &self.spawned
    }

    fn record(&mut self, src: *const u8, size: usize) -> u32 {
        let at = self.bytes.len();
        self.bytes.reserve(size);
        // SAFETY: `src` is a record of `size` bytes and the buffer has room;
        // copying keeps its padding uninitialized, as the buffer allows.
        unsafe {
            core::ptr::copy_nonoverlapping(src, self.bytes.as_mut_ptr().add(at).cast(), size);
            self.bytes.set_len(at + size);
        }
        at as u32
    }

    /// `T`'s id: the registry's, or a placeholder the commit registers.
    fn component<T: Component>(&mut self) -> ComponentId {
        if let Some(c) = self.registry.component::<T>() {
            return c;
        }
        let ty = TypeId::of::<T>();
        let k = match self.unregistered.iter().position(|u| u.0 == ty) {
            Some(k) => k,
            None => {
                self.unregistered.push((ty, Layout::of::<T>()));
                self.unregistered.len() - 1
            }
        };
        ComponentId(UNREGISTERED + k as u32)
    }

    fn layout_of(&self, c: ComponentId) -> &Layout {
        match c.0.checked_sub(UNREGISTERED) {
            Some(k) => &self.unregistered[k as usize].1,
            None => self.registry.layout(c),
        }
    }

    /// Registers in `registry` the components its commands named before
    /// it had them, and renames them to their ids there.
    ///
    /// # Panics
    ///
    /// If one's name is registered with another layout.
    pub(crate) fn register_unregistered(&mut self, registry: &mut Arc<Registry>) {
        if self.unregistered.is_empty() {
            return;
        }
        let ids: Vec<ComponentId> = self
            .unregistered
            .drain(..)
            .map(|(ty, layout)| {
                if let Some(c) = registry.component_typed(ty) {
                    return c;
                }
                let name = layout.name.clone();
                Arc::make_mut(registry)
                    .register_component(layout, Some(ty))
                    .unwrap_or_else(|e| panic!("component `{name}`: {e}"))
            })
            .collect();
        self.registry = registry.clone();
        let real = |c: &mut ComponentId| {
            if let Some(k) = c.0.checked_sub(UNREGISTERED) {
                *c = ids[k as usize];
            }
        };
        for (c, _) in &mut self.parts {
            real(c);
        }
        for op in &mut self.ops {
            match op {
                Op::Insert { component, .. } | Op::Remove { component, .. } => real(component),
                Op::Spawn { .. } | Op::Despawn(_) => {}
            }
        }
    }

    /// Spawns an entity holding `bundle`. Its id is pending until the commit:
    /// later commands of this writer may name it.
    pub fn spawn<B: Bundle>(&mut self, bundle: B) -> EntityId {
        struct Sink<'a>(&'a mut Commands);
        impl BundleSink for Sink<'_> {
            fn part<T: Component>(&mut self, value: &T) {
                let c = self.0.component::<T>();
                let at = self
                    .0
                    .record((value as *const T).cast(), core::mem::size_of::<T>());
                self.0.parts.push((c, at));
            }
        }
        let from = self.parts.len() as u32;
        bundle.parts(&mut Sink(self));
        let to = self.parts.len() as u32;
        self.push_spawn(from, to)
    }

    /// Spawns an entity holding the records `parts`.
    pub fn spawn_records(
        &mut self,
        parts: &[(ComponentId, &[u8])],
    ) -> Result<EntityId, InvalidRecord> {
        for &(c, bytes) in parts {
            if !valid_record(self.registry.layout(c), bytes) {
                return Err(InvalidRecord(c));
            }
        }
        let from = self.parts.len() as u32;
        for &(c, bytes) in parts {
            let at = self.record(bytes.as_ptr(), bytes.len());
            self.parts.push((c, at));
        }
        Ok(self.push_spawn(from, self.parts.len() as u32))
    }

    /// Spawns the entity `reserved` ([`Store::reserve`]) holding the records
    /// `parts`: its id is real at once, the entity alive from the commit.
    ///
    /// [`Store::reserve`]: super::Store::reserve
    pub fn spawn_reserved(
        &mut self,
        reserved: EntityId,
        parts: &[(ComponentId, &[u8])],
    ) -> Result<(), InvalidRecord> {
        for &(c, bytes) in parts {
            if !valid_record(self.registry.layout(c), bytes) {
                return Err(InvalidRecord(c));
            }
        }
        let from = self.parts.len() as u32;
        for &(c, bytes) in parts {
            let at = self.record(bytes.as_ptr(), bytes.len());
            self.parts.push((c, at));
        }
        let to = self.parts.len() as u32;
        self.ops.push(Op::Spawn { from, to, reserved });
        Ok(())
    }

    /// The `T` its commands give `id` at the commit: the last insert of
    /// one, or the part of the spawn of reservation `id`.
    pub fn pending_part<T: Component>(&self, id: EntityId) -> Option<T> {
        let c = self.registry.component::<T>()?;
        let at = self.ops.iter().rev().find_map(|op| match *op {
            Op::Insert {
                id: i,
                component,
                at,
            } if i == id && component == c => Some(at),
            Op::Spawn { from, to, reserved } if reserved == id => self.parts
                [from as usize..to as usize]
                .iter()
                .find(|p| p.0 == c)
                .map(|p| p.1),
            _ => None,
        })?;
        // SAFETY: the buffer holds a record of `T` at `at`, initialized
        // but for its padding; the read is unaligned.
        Some(unsafe {
            self.bytes
                .as_ptr()
                .add(at as usize)
                .cast::<T>()
                .read_unaligned()
        })
    }

    /// The reservations its spawns hold, in spawn order.
    pub fn reservations(&self) -> impl DoubleEndedIterator<Item = EntityId> + '_ {
        self.ops.iter().filter_map(|op| match *op {
            Op::Spawn { reserved, .. } if reserved != NOBODY => Some(reserved),
            _ => None,
        })
    }

    /// The reservations of its spawns from the `len`th command on, in spawn
    /// order: what a faulting writer gives back, newest first.
    pub fn reservations_from(&self, len: usize) -> impl DoubleEndedIterator<Item = EntityId> + '_ {
        self.ops[len.min(self.ops.len())..]
            .iter()
            .filter_map(|op| match *op {
                Op::Spawn { reserved, .. } if reserved != NOBODY => Some(reserved),
                _ => None,
            })
    }

    /// Takes `store`'s registry, a later one of the build it was made in,
    /// so its commands may name what was registered since.
    pub fn rebind(&mut self, store: &super::Store) {
        self.registry = store.registry.clone();
    }

    /// How many commands it holds: what [`truncate`](Self::truncate) takes.
    pub fn len(&self) -> usize {
        self.ops.len()
    }

    /// Drops the commands after the first `len`, as a faulting writer's,
    /// with their records.
    pub fn truncate(&mut self, len: usize) {
        if len >= self.ops.len() {
            return;
        }
        self.ops.truncate(len);
        let size = |c: ComponentId| self.layout_of(c).size as usize;
        let (mut parts, mut end, mut spawns) = (0, 0, 0);
        for op in &self.ops {
            match *op {
                Op::Spawn { from, to, reserved } => {
                    parts = to;
                    spawns += u32::from(reserved == NOBODY);
                    for &(c, at) in &self.parts[from as usize..to as usize] {
                        end = end.max(at as usize + size(c));
                    }
                }
                Op::Insert { component, at, .. } => end = end.max(at as usize + size(component)),
                Op::Despawn(_) | Op::Remove { .. } => {}
            }
        }
        self.parts.truncate(parts as usize);
        self.bytes.truncate(end);
        self.spawns = spawns;
    }

    fn push_spawn(&mut self, from: u32, to: u32) -> EntityId {
        let id = EntityId::new(self.spawns, PENDING_TOP - self.writer);
        self.spawns += 1;
        self.ops.push(Op::Spawn {
            from,
            to,
            reserved: NOBODY,
        });
        id
    }

    pub fn despawn(&mut self, id: EntityId) {
        self.ops.push(Op::Despawn(id));
    }

    /// Sets `id`'s `T`, adding it if `id` lacks one.
    pub fn insert<T: Component>(&mut self, id: EntityId, value: T) {
        let component = self.component::<T>();
        let at = self.record((&raw const value).cast(), core::mem::size_of::<T>());
        self.ops.push(Op::Insert { id, component, at });
    }

    /// Sets `id`'s `component` to the record `bytes`.
    pub fn insert_record(
        &mut self,
        id: EntityId,
        component: ComponentId,
        bytes: &[u8],
    ) -> Result<(), InvalidRecord> {
        if !valid_record(self.registry.layout(component), bytes) {
            return Err(InvalidRecord(component));
        }
        let at = self.record(bytes.as_ptr(), bytes.len());
        self.ops.push(Op::Insert { id, component, at });
        Ok(())
    }

    pub fn remove<T: Component>(&mut self, id: EntityId) {
        let component = self.component::<T>();
        self.remove_component(id, component);
    }

    pub fn remove_component(&mut self, id: EntityId, component: ComponentId) {
        self.ops.push(Op::Remove { id, component });
    }

    /// Forgets the commands, keeping the buffers.
    pub(crate) fn clear(&mut self) {
        self.ops.clear();
        self.parts.clear();
        self.bytes.clear();
        self.spawns = 0;
        self.unregistered.clear();
    }

    /// Resolves the pending ids in the `EntityId` fields of the record of
    /// `c` at byte `at`, as [`resolve`](Self::resolve) does: a spawn may
    /// name an earlier spawn of its writer, as a child its parent.
    pub(crate) fn resolve_fields(&mut self, c: ComponentId, at: u32) {
        let layout = self.registry.layout(c);
        if !layout.has_entities() {
            return;
        }
        for f in layout
            .fields
            .iter()
            .filter(|f| f.kind == super::FieldKind::Entity)
        {
            // SAFETY: the record lies in the buffer and its `EntityId`
            // field is initialized; the read and write are unaligned.
            unsafe {
                let field = self
                    .bytes
                    .as_mut_ptr()
                    .add((at + f.offset) as usize)
                    .cast::<EntityId>();
                let id = field.read_unaligned();
                if is_pending(id) {
                    field.write_unaligned(self.resolve(id));
                }
            }
        }
    }

    /// What `id` names after this writer's spawns took `spawned`: itself
    /// unless pending; this writer's pending ids their spawn; another
    /// writer's, which it cannot have seen, nobody.
    pub(crate) fn resolve(&self, id: EntityId) -> EntityId {
        if !is_pending(id) {
            return id;
        }
        match self.spawned.get(id.index() as usize) {
            Some(&real) if PENDING_TOP - id.generation() == self.writer => real,
            _ => NOBODY,
        }
    }
}
