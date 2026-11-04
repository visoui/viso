//! Commands: what systems write, held until the store commits them.

use alloc::vec::Vec;

use super::component::{Component, ComponentId, Field, FieldType, Token};
use super::event::EventId;
use super::store::ComponentStore;
use crate::EntityId;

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

/// One writer's commands, in issue order. Its buffers keep their capacity
/// across commits.
#[derive(Debug, Clone, Default)]
pub(crate) struct Buffer {
    pub(crate) ops: Vec<Op>,
    pub(crate) tokens: Vec<Token>,
    /// A spawn's components, each with where its tokens start.
    pub(crate) bundles: Vec<(ComponentId, u32)>,
    /// The ids of spawns a fault discarded.
    pub(crate) released: Vec<EntityId>,
}

/// The commands of every writer between two commits; writer `k` commits
/// before writer `k + 1`.
#[derive(Debug, Clone, Default)]
pub struct Commands {
    pub(crate) buffers: Vec<Buffer>,
    /// The spawns since the last commit.
    pub(crate) reserved: u32,
}

impl Commands {
    pub fn new() -> Commands {
        Commands::default()
    }

    /// The writer `writer` writes through, reading `store`.
    pub fn writer<'a>(&'a mut self, store: &'a ComponentStore, writer: usize) -> Writer<'a> {
        if self.buffers.len() <= writer {
            self.buffers.resize_with(writer + 1, Buffer::default);
        }
        Writer {
            store,
            buffer: &mut self.buffers[writer],
            reserved: &mut self.reserved,
        }
    }

    /// The point of writer `writer`'s commands a fault discards back to.
    pub fn mark(&self, writer: usize) -> Mark {
        self.buffers
            .get(writer)
            .map_or(Mark::default(), Buffer::mark)
    }

    /// Discards what writer `writer` wrote since `mark`; the ids it spawned
    /// stay unused.
    pub fn discard(&mut self, writer: usize, mark: Mark) {
        if let Some(buffer) = self.buffers.get_mut(writer) {
            buffer.discard(mark);
        }
    }

    /// Drops every command, as a restored store does; spawned ids stay
    /// unused.
    pub fn clear(&mut self) {
        for buffer in &mut self.buffers {
            buffer.ops.clear();
            buffer.tokens.clear();
            buffer.bundles.clear();
            buffer.released.clear();
        }
        self.reserved = 0;
    }

    /// Whether nothing waits to commit.
    pub fn is_empty(&self) -> bool {
        self.reserved == 0
            && self
                .buffers
                .iter()
                .all(|b| b.ops.is_empty() && b.released.is_empty())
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
}

/// One system's commands: it reads the committed store and writes through
/// here. A spawned entity's id is known at once; it is alive from the commit.
#[derive(Debug)]
pub struct Writer<'a> {
    store: &'a ComponentStore,
    buffer: &'a mut Buffer,
    reserved: &'a mut u32,
}

impl<'a> Writer<'a> {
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
        for &(c, value) in parts {
            self.check(c, value)?;
        }
        let id = self
            .store
            .entities
            .reserve(*self.reserved)
            .ok_or(CommandError::Exhausted)?;
        *self.reserved += 1;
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
        Ok(id)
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

    /// Discards what was written since `mark`; the ids it spawned stay
    /// unused.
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
        }
    }

    fn discard(&mut self, mark: Mark) {
        let b = self;
        for op in &b.ops[mark.ops..] {
            if let Op::Spawn { id, .. } = *op {
                b.released.push(id);
            }
        }
        b.ops.truncate(mark.ops);
        b.tokens.truncate(mark.tokens);
        b.bundles.truncate(mark.bundles);
    }
}
