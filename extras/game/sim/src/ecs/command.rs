//! Commands: what systems write, held until the store commits them.

use alloc::vec::Vec;

use super::component::{Component, ComponentId, Field, FieldType, Token};
use super::event::EventId;
use super::store::ComponentStore;
use crate::EntityId;

/// The writers a commit can hold.
pub const MAX_WRITERS: u32 = 1 << 16;

/// The lowest generation a pending id takes: writer `w`'s `n`th spawn is
/// `(n, PENDING_TOP - w)` until its commit.
pub(crate) const PENDING_FLOOR: u32 = PENDING_TOP - MAX_WRITERS + 1;
const PENDING_TOP: u32 = u32::MAX;

/// Whether `id` is a spawn's id before its commit.
pub fn is_pending(id: EntityId) -> bool {
    id.generation() >= PENDING_FLOOR
}

/// The writer whose spawn `id` is, while it is pending.
pub(crate) fn pending_writer(id: EntityId) -> Option<usize> {
    is_pending(id).then(|| (PENDING_TOP - id.generation()) as usize)
}

/// What `id` names once writer `writer`'s spawns took `ids`: itself unless
/// it is one of them pending; a pending id of another writer, which it
/// cannot have seen, names no entity.
pub(crate) fn resolve(ids: &[EntityId], writer: u32, id: EntityId) -> EntityId {
    if !is_pending(id) {
        return id;
    }
    if PENDING_TOP - id.generation() == writer
        && let Some(&real) = ids.get(id.index() as usize)
    {
        return real;
    }
    EntityId::new(u32::MAX, 0)
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Op {
    /// `bundle` is the range of the writer's bundle parts.
    Spawn {
        id: EntityId,
        bundle: (u32, u32),
    },
    Despawn(EntityId),
    /// The value's tokens start at `start`.
    Insert {
        id: EntityId,
        component: ComponentId,
        start: u32,
    },
    Remove {
        id: EntityId,
        component: ComponentId,
    },
    Set {
        id: EntityId,
        component: ComponentId,
        field: u16,
        token: Token,
    },
    /// The event's tokens start at `start`.
    Emit {
        event: EventId,
        start: u32,
    },
    Add {
        id: EntityId,
        component: ComponentId,
        field: u16,
        token: Token,
    },
}

impl Op {
    /// Maps every id it names, its token's among them.
    pub(crate) fn resolve(&mut self, f: impl Fn(EntityId) -> EntityId) {
        match self {
            Op::Spawn { id, .. }
            | Op::Despawn(id)
            | Op::Insert { id, .. }
            | Op::Remove { id, .. } => {
                *id = f(*id);
            }
            Op::Set { id, token, .. } | Op::Add { id, token, .. } => {
                *id = f(*id);
                if let Token::Entity(e) = token {
                    *e = f(*e);
                }
            }
            Op::Emit { .. } => {}
        }
    }
}

/// One writer's commands, in issue order. Its buffers keep their capacity
/// across commits.
#[derive(Debug, Clone, Default)]
pub(crate) struct Buffer {
    /// Its index: the order it commits in.
    pub(crate) writer: u32,
    /// The spawns since the commit.
    pub(crate) spawned: u32,
    pub(crate) ops: Vec<Op>,
    pub(crate) tokens: Vec<Token>,
    /// A spawn's components, each with where its tokens start.
    pub(crate) bundles: Vec<(ComponentId, u32)>,
}

/// The commands of every writer between two commits; writer `k` commits
/// before writer `k + 1`.
#[derive(Debug, Clone, Default)]
pub struct Commands {
    pub(crate) buffers: Vec<Buffer>,
    /// The spawns [`spawn_now`](Self::spawn_now) reserved since the commit.
    pub(crate) reserved: u32,
}

impl Commands {
    pub fn new() -> Commands {
        Commands::default()
    }

    /// The writer `writer` writes through, reading `store`.
    ///
    /// # Panics
    ///
    /// `writer` is [`MAX_WRITERS`] or more.
    pub fn writer<'a>(&'a mut self, store: &'a ComponentStore, writer: usize) -> Writer<'a> {
        self.reserve(writer + 1);
        Writer {
            store,
            buffer: &mut self.buffers[writer],
        }
    }

    /// Spawns an entity holding `parts` as writer `writer`, its id known
    /// at once: the next free slot as the commit will take it, ahead of
    /// every pending spawn. What a serial writer that keeps ids (a `.vs`
    /// system's state) spawns with; a fault rolls [`reserved`](Self::reserved)
    /// back with its commands.
    ///
    /// # Errors
    ///
    /// A part is no value of its component, or no index is left.
    pub fn spawn_now(
        &mut self,
        store: &ComponentStore,
        writer: usize,
        parts: &[(ComponentId, &[Token])],
    ) -> Result<EntityId, CommandError> {
        let id = store
            .entities
            .reserve(self.reserved)
            .ok_or(CommandError::Exhausted)?;
        let mut w = self.writer(store, writer);
        w.bundle(id, parts)?;
        self.reserved += 1;
        Ok(id)
    }

    /// The spawns [`spawn_now`](Self::spawn_now) reserved since the commit.
    pub fn reserved(&self) -> u32 {
        self.reserved
    }

    /// Puts the reservations back to `reserved`, as a fault discarding the
    /// spawns after it does.
    pub fn set_reserved(&mut self, reserved: u32) {
        self.reserved = reserved;
    }

    /// Makes room for writers `0..writers`.
    ///
    /// # Panics
    ///
    /// `writers` is over [`MAX_WRITERS`].
    pub fn reserve(&mut self, writers: usize) {
        assert!(
            writers <= MAX_WRITERS as usize,
            "at most {MAX_WRITERS} writers"
        );
        while self.buffers.len() < writers {
            let writer = self.buffers.len() as u32;
            self.buffers.push(Buffer {
                writer,
                ..Buffer::default()
            });
        }
    }

    /// A writer for each of `writers`, ascending and reserved, all at once:
    /// what systems running side by side write through.
    pub fn writers<'a>(
        &'a mut self,
        store: &'a ComponentStore,
        writers: &'a [usize],
    ) -> impl Iterator<Item = Writer<'a>> + 'a {
        debug_assert!(writers.windows(2).all(|w| w[0] < w[1]), "ascending writers");
        let mut wanted = writers.iter().copied().peekable();
        self.buffers
            .iter_mut()
            .enumerate()
            .filter_map(move |(at, buffer)| {
                wanted.next_if_eq(&at).map(|_| Writer { store, buffer })
            })
    }

    /// The point of writer `writer`'s commands a fault discards back to.
    pub fn mark(&self, writer: usize) -> Mark {
        self.buffers
            .get(writer)
            .map_or(Mark::default(), Buffer::mark)
    }

    /// Discards what writer `writer` wrote since `mark`.
    pub fn discard(&mut self, writer: usize, mark: Mark) {
        if let Some(buffer) = self.buffers.get_mut(writer) {
            buffer.discard(mark);
        }
    }

    /// Drops every command, as a restored store does.
    pub fn clear(&mut self) {
        for buffer in &mut self.buffers {
            buffer.ops.clear();
            buffer.tokens.clear();
            buffer.bundles.clear();
            buffer.spawned = 0;
        }
        self.reserved = 0;
    }

    /// Whether nothing waits to commit.
    pub fn is_empty(&self) -> bool {
        self.buffers.iter().all(|b| b.ops.is_empty())
    }
}

/// Why a command is refused when issued.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandError {
    /// No component type of the store has this id.
    UnknownComponent(ComponentId),
    /// The value is not one of the component's fields, in order.
    Mismatch(ComponentId),
    /// No event type of the store has this id.
    UnknownEvent(EventId),
    /// The value is not one of the event's fields, in order.
    EventMismatch(EventId),
    /// Every entity index is taken.
    Exhausted,
}

impl core::fmt::Display for CommandError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            CommandError::UnknownComponent(c) => write!(f, "no component type {}", c.index()),
            CommandError::Mismatch(c) => write!(f, "the value is not a component {}", c.index()),
            CommandError::UnknownEvent(e) => write!(f, "no event type {}", e.index()),
            CommandError::EventMismatch(e) => write!(f, "the value is not an event {}", e.index()),
            CommandError::Exhausted => f.write_str("every entity index is taken"),
        }
    }
}

/// A point of a writer's commands a fault discards back to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Mark {
    ops: usize,
    tokens: usize,
    bundles: usize,
    spawned: u32,
}

/// One system's commands: it reads the committed store and writes through
/// here. A spawn returns a pending id ([`is_pending`]) the writer's later
/// commands may name, in their targets and in the values they write; the
/// commit gives the writer's spawns their slots in issue order, writer by
/// writer, and every pending id becomes its entity's
/// ([`ComponentStore::spawned`]). So the ids depend on the writers' order,
/// not on the order they ran in.
#[derive(Debug)]
pub struct Writer<'a> {
    store: &'a ComponentStore,
    buffer: &'a mut Buffer,
}

impl<'a> Writer<'a> {
    pub(crate) fn over(store: &'a ComponentStore, buffer: &'a mut Buffer) -> Writer<'a> {
        Writer { store, buffer }
    }

    /// The committed store.
    pub fn store(&self) -> &'a ComponentStore {
        self.store
    }

    fn check(&self, component: ComponentId, value: &[Token]) -> Result<(), CommandError> {
        let info = self
            .store
            .components
            .get(component.0 as usize)
            .ok_or(CommandError::UnknownComponent(component))?;
        if info.accepts(value) {
            Ok(())
        } else {
            Err(CommandError::Mismatch(component))
        }
    }

    /// Spawns an entity holding `parts`; the last value given for a
    /// component wins.
    ///
    /// # Errors
    ///
    /// A part is no value of its component, or no index is left.
    pub fn spawn(&mut self, parts: &[(ComponentId, &[Token])]) -> Result<EntityId, CommandError> {
        let b = &*self.buffer;
        let n = b.spawned;
        let id = EntityId::new(n, PENDING_TOP - b.writer);
        n.checked_add(1).ok_or(CommandError::Exhausted)?;
        self.bundle(id, parts)?;
        self.buffer.spawned = n + 1;
        Ok(id)
    }

    /// Buffers the spawn of `id` holding `parts`.
    fn bundle(
        &mut self,
        id: EntityId,
        parts: &[(ComponentId, &[Token])],
    ) -> Result<(), CommandError> {
        for &(c, value) in parts {
            self.check(c, value)?;
        }
        let b = &mut *self.buffer;
        let start = b.bundles.len() as u32;
        for &(c, value) in parts {
            b.bundles.push((c, b.tokens.len() as u32));
            b.tokens.extend_from_slice(value);
        }
        b.ops.push(Op::Spawn {
            id,
            bundle: (start, b.bundles.len() as u32),
        });
        Ok(())
    }

    /// Despawns `id`.
    pub fn despawn(&mut self, id: EntityId) {
        self.buffer.ops.push(Op::Despawn(id));
    }

    /// Gives `id` the `component` `value`, moving it to the table that
    /// holds it, or replaces the one it holds.
    ///
    /// # Errors
    ///
    /// `value` is no value of `component`.
    pub fn insert(
        &mut self,
        id: EntityId,
        component: ComponentId,
        value: &[Token],
    ) -> Result<(), CommandError> {
        self.check(component, value)?;
        let b = &mut *self.buffer;
        let start = b.tokens.len() as u32;
        b.tokens.extend_from_slice(value);
        b.ops.push(Op::Insert {
            id,
            component,
            start,
        });
        Ok(())
    }

    /// Gives `id` the Rust component `value`.
    ///
    /// # Errors
    ///
    /// `component` is not `T`'s.
    pub fn insert_type<T: Component>(
        &mut self,
        id: EntityId,
        component: ComponentId,
        value: &T,
    ) -> Result<(), CommandError> {
        let b = &mut *self.buffer;
        let start = b.tokens.len();
        value.write(&mut b.tokens);
        if let Err(e) = self.check(component, &self.buffer.tokens[start..]) {
            self.buffer.tokens.truncate(start);
            return Err(e);
        }
        self.buffer.ops.push(Op::Insert {
            id,
            component,
            start: start as u32,
        });
        Ok(())
    }

    /// Sends the `event` `value`: it lands at the commit.
    ///
    /// # Errors
    ///
    /// `value` is no value of `event`.
    pub fn emit(&mut self, event: EventId, value: &[Token]) -> Result<(), CommandError> {
        let queue = self
            .store
            .events
            .get(event.0 as usize)
            .ok_or(CommandError::UnknownEvent(event))?;
        if !queue.info.accepts(value) {
            return Err(CommandError::EventMismatch(event));
        }
        let b = &mut *self.buffer;
        let start = b.tokens.len() as u32;
        b.tokens.extend_from_slice(value);
        b.ops.push(Op::Emit { event, start });
        Ok(())
    }

    /// Sends the Rust record `value` as an `event`.
    ///
    /// # Errors
    ///
    /// `event` is not `T`'s.
    pub fn emit_type<T: Component>(
        &mut self,
        event: EventId,
        value: &T,
    ) -> Result<(), CommandError> {
        let queue = self
            .store
            .events
            .get(event.0 as usize)
            .ok_or(CommandError::UnknownEvent(event))?;
        let b = &mut *self.buffer;
        let start = b.tokens.len();
        value.write(&mut b.tokens);
        if !queue.info.accepts(&b.tokens[start..]) {
            b.tokens.truncate(start);
            return Err(CommandError::EventMismatch(event));
        }
        b.ops.push(Op::Emit {
            event,
            start: start as u32,
        });
        Ok(())
    }

    /// Takes `component` from `id`.
    pub fn remove(&mut self, id: EntityId, component: ComponentId) {
        self.buffer.ops.push(Op::Remove { id, component });
    }

    /// Sets `field` of `id` to `value`.
    pub fn set<T: FieldType>(&mut self, id: EntityId, field: Field<T>, value: T) {
        self.buffer.ops.push(Op::Set {
            id,
            component: field.component,
            field: field.index,
            token: value.token(),
        });
    }

    /// Adds `value` to `field` of `id`, at the commit: writers adding to one
    /// field all count, in writer order.
    pub fn add<T: FieldType>(&mut self, id: EntityId, field: Field<T>, value: T) {
        self.buffer.ops.push(Op::Add {
            id,
            component: field.component,
            field: field.index,
            token: value.token(),
        });
    }

    /// The point a fault discards back to.
    pub fn mark(&self) -> Mark {
        self.buffer.mark()
    }

    /// Discards what was written since `mark`.
    pub fn discard(&mut self, mark: Mark) {
        self.buffer.discard(mark);
    }
}

impl Buffer {
    fn mark(&self) -> Mark {
        Mark {
            ops: self.ops.len(),
            tokens: self.tokens.len(),
            bundles: self.bundles.len(),
            spawned: self.spawned,
        }
    }

    fn discard(&mut self, mark: Mark) {
        let b = self;
        b.spawned = mark.spawned;
        b.ops.truncate(mark.ops);
        b.tokens.truncate(mark.tokens);
        b.bundles.truncate(mark.bundles);
    }
}
