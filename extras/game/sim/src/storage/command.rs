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
use super::template::RowTemplate;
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
    /// `reserved`, or a new one if that is [`NOBODY`]. A spawn of
    /// `templates[template]` copies the template's records, its parts in
    /// place of theirs; [`NONE`] for none.
    Spawn {
        from: u32,
        to: u32,
        reserved: EntityId,
        template: u32,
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
    /// The templates its spawns copy.
    pub(crate) templates: Vec<Arc<RowTemplate>>,
    /// The Rust components its commands name that the registry lacked, the
    /// `k`th as `ComponentId(UNREGISTERED + k)`: the commit registers them.
    pub(crate) unregistered: Vec<(TypeId, Layout)>,
    /// Each entity an insert or a reserved spawn names, with the last such
    /// command; and per command the one before it naming the same entity.
    named: OpIndex,
    earlier: Vec<u32>,
}

/// No command, and no template.
pub(crate) const NONE: u32 = u32::MAX;

/// An open-addressing table from an entity to the last command naming it,
/// at most half full. A slot is filled only if it carries the table's
/// generation, so a clear is a new generation, whatever the table's size.
#[derive(Default)]
struct OpIndex {
    slots: Vec<(EntityId, u32, u32)>,
    len: usize,
    generation: u32,
}

impl OpIndex {
    fn find(&self, id: EntityId) -> Option<usize> {
        if self.slots.is_empty() {
            return None;
        }
        let mask = self.slots.len() - 1;
        let mut i = spread(id) & mask;
        loop {
            match self.slots[i] {
                (_, _, g) if g != self.generation => return None,
                (e, _, _) if e == id => return Some(i),
                _ => i = (i + 1) & mask,
            }
        }
    }

    fn get(&self, id: EntityId) -> u32 {
        self.find(id).map_or(NONE, |i| self.slots[i].1)
    }

    /// Makes `op` the last command naming `id`; the one before it.
    fn set(&mut self, id: EntityId, op: u32) -> u32 {
        if let Some(i) = self.find(id) {
            return core::mem::replace(&mut self.slots[i].1, op);
        }
        if (self.len + 1) * 2 > self.slots.len() {
            let old = core::mem::take(&mut self.slots);
            let generation = self.generation;
            // A new table: every slot of another generation is empty.
            self.generation = 1;
            self.slots = alloc::vec![(NOBODY, NONE, 0); (old.len() * 2).max(16)];
            self.len = 0;
            for (e, op, g) in old {
                if g == generation {
                    self.set(e, op);
                }
            }
        }
        let mask = self.slots.len() - 1;
        let mut i = spread(id) & mask;
        while self.slots[i].2 == self.generation {
            i = (i + 1) & mask;
        }
        self.slots[i] = (id, op, self.generation);
        self.len += 1;
        NONE
    }

    fn clear(&mut self) {
        if self.len > 0 {
            self.len = 0;
            self.generation = self.generation.wrapping_add(1);
            if self.generation == 0 {
                // Wrapped: no slot may still read as filled.
                self.slots.fill((NOBODY, NONE, 0));
                self.generation = 1;
            }
        }
    }
}

fn spread(id: EntityId) -> usize {
    let bits = (u64::from(id.generation()) << 32) | u64::from(id.index());
    (bits.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 32) as usize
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
            templates: Vec::new(),
            unregistered: Vec::new(),
            named: OpIndex::default(),
            earlier: Vec::new(),
        }
    }

    /// Pushes `op`, indexing it under the entity it names for
    /// [`pending_part`](Self::pending_part).
    fn push(&mut self, op: Op) {
        let at = self.ops.len() as u32;
        let named = match op {
            Op::Insert { id, .. } => Some(id),
            Op::Spawn { reserved, .. } if reserved != NOBODY => Some(reserved),
            _ => None,
        };
        let earlier = named.map_or(NONE, |id| self.named.set(id, at));
        self.earlier.push(earlier);
        self.ops.push(op);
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
        self.spawn_reserved_from(reserved, parts.iter().copied())
    }

    /// [`spawn_reserved`](Self::spawn_reserved) with the records `parts`
    /// yields, which it walks twice.
    pub fn spawn_reserved_from<'b>(
        &mut self,
        reserved: EntityId,
        parts: impl Iterator<Item = (ComponentId, &'b [u8])> + Clone,
    ) -> Result<(), InvalidRecord> {
        for (c, bytes) in parts.clone() {
            if !valid_record(self.registry.layout(c), bytes) {
                return Err(InvalidRecord(c));
            }
        }
        let from = self.parts.len() as u32;
        for (c, bytes) in parts {
            let at = self.record(bytes.as_ptr(), bytes.len());
            self.parts.push((c, at));
        }
        let to = self.parts.len() as u32;
        self.push(Op::Spawn {
            from,
            to,
            reserved,
            template: NONE,
        });
        Ok(())
    }

    /// Spawns into the reservation `reserved` a copy of `template`, the
    /// records `patch` gives in place of its own.
    ///
    /// # Errors
    ///
    /// A patch record that is not one of its component, or of a component
    /// the template lacks.
    pub fn spawn_template_reserved<'b>(
        &mut self,
        reserved: EntityId,
        template: &Arc<RowTemplate>,
        patch: impl Iterator<Item = (ComponentId, &'b [u8])> + Clone,
    ) -> Result<(), InvalidRecord> {
        for (c, bytes) in patch.clone() {
            if template.set.binary_search(&c).is_err()
                || !valid_record(self.registry.layout(c), bytes)
            {
                return Err(InvalidRecord(c));
            }
        }
        let index = match self.templates.last() {
            Some(last) if Arc::ptr_eq(last, template) => self.templates.len() - 1,
            _ => {
                self.templates.push(template.clone());
                self.templates.len() - 1
            }
        };
        let from = self.parts.len() as u32;
        for (c, bytes) in patch {
            let at = self.record(bytes.as_ptr(), bytes.len());
            self.parts.push((c, at));
        }
        let to = self.parts.len() as u32;
        self.push(Op::Spawn {
            from,
            to,
            reserved,
            template: index as u32,
        });
        Ok(())
    }

    /// The `T` its commands give `id` at the commit: the last insert of
    /// one, or the part of the spawn of reservation `id`.
    pub fn pending_part<T: Component>(&self, id: EntityId) -> Option<T> {
        let c = self.registry.component::<T>()?;
        let mut op = self.named.get(id);
        let at = loop {
            if op == NONE {
                return None;
            }
            let found = match self.ops[op as usize] {
                Op::Insert { component, at, .. } if component == c => Some(at),
                Op::Spawn {
                    from, to, template, ..
                } => {
                    let part = self.parts[from as usize..to as usize]
                        .iter()
                        .find(|p| p.0 == c)
                        .map(|p| p.1);
                    if part.is_none() && template != NONE {
                        let src = self.templates[template as usize].part(c)?;
                        // SAFETY: the template's record of `T`, unaligned.
                        return Some(unsafe { src.cast::<T>().read_unaligned() });
                    }
                    part
                }
                _ => None,
            };
            if let Some(at) = found {
                break at;
            }
            op = self.earlier[op as usize];
        };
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
        for at in (len..self.ops.len()).rev() {
            let named = match self.ops[at] {
                Op::Insert { id, .. } => Some(id),
                Op::Spawn { reserved, .. } if reserved != NOBODY => Some(reserved),
                _ => None,
            };
            if let Some(id) = named {
                self.named.set(id, self.earlier[at]);
            }
        }
        self.ops.truncate(len);
        self.earlier.truncate(len);
        let size = |c: ComponentId| self.layout_of(c).size as usize;
        let (mut parts, mut end, mut spawns) = (0, 0, 0);
        for op in &self.ops {
            match *op {
                Op::Spawn {
                    from, to, reserved, ..
                } => {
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
        self.push(Op::Spawn {
            from,
            to,
            reserved: NOBODY,
            template: NONE,
        });
        id
    }

    pub fn despawn(&mut self, id: EntityId) {
        self.push(Op::Despawn(id));
    }

    /// Sets `id`'s `T`, adding it if `id` lacks one.
    pub fn insert<T: Component>(&mut self, id: EntityId, value: T) {
        let component = self.component::<T>();
        let at = self.record((&raw const value).cast(), core::mem::size_of::<T>());
        self.push(Op::Insert { id, component, at });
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
        self.push(Op::Insert { id, component, at });
        Ok(())
    }

    pub fn remove<T: Component>(&mut self, id: EntityId) {
        let component = self.component::<T>();
        self.remove_component(id, component);
    }

    pub fn remove_component(&mut self, id: EntityId, component: ComponentId) {
        self.push(Op::Remove { id, component });
    }

    /// Forgets the commands, keeping the buffers.
    pub(crate) fn clear(&mut self) {
        self.ops.clear();
        self.earlier.clear();
        self.named.clear();
        self.parts.clear();
        self.bytes.clear();
        self.spawns = 0;
        self.templates.clear();
        self.unregistered.clear();
    }

    /// Trades what it holds for what `other`, the same writer's buffer in
    /// another revision of the store, holds: the commands, kept in order,
    /// but not what the last commit spawned. Each keeps its own registry.
    pub(crate) fn trade(&mut self, other: &mut Commands) {
        debug_assert_eq!(self.writer, other.writer, "the same writer");
        core::mem::swap(&mut self.ops, &mut other.ops);
        core::mem::swap(&mut self.earlier, &mut other.earlier);
        core::mem::swap(&mut self.named, &mut other.named);
        core::mem::swap(&mut self.parts, &mut other.parts);
        core::mem::swap(&mut self.bytes, &mut other.bytes);
        core::mem::swap(&mut self.spawns, &mut other.spawns);
        core::mem::swap(&mut self.templates, &mut other.templates);
        core::mem::swap(&mut self.unregistered, &mut other.unregistered);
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
