//! The deterministic component store.
//!
//! Entities hold components; the entities holding one set of components
//! share a table with a column per field. Systems read the committed store
//! and write [`Commands`]; a commit applies them writer by writer, so the
//! store after a tick depends on the systems' order, not on when or where
//! they ran. Ids are generation-checked: a command naming a despawned entity
//! is skipped and counted. A warm tick allocates nothing: buffers, tables and
//! scratch keep their capacity, and only a new set of components makes a
//! table.

mod access;
mod command;
mod component;
mod event;
mod hierarchy;
mod query;
mod retype;
mod store;
mod table;

pub use access::{Access, Lent};
pub(crate) use command::Buffer;
pub use command::{CommandError, Commands, MAX_WRITERS, Mark, Writer, is_pending};
pub use component::{Component, ComponentId, ComponentInfo, Field, FieldKind, FieldType, Token};
pub use event::{EventId, Moment};
pub use hierarchy::{GlobalTransform, Hierarchy, Parent, Pose, Propagation, Transform};
pub use query::{Chunk, Query};
pub use store::{ComponentConflict, ComponentStore};

#[cfg(test)]
mod tests;
