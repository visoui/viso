//! The world's storage: entities in archetype tables of paged columns, plus
//! resources and event queues, all versioned.
//!
//! A [`Store`] value is a revision. Cloning it copies the page tables, a
//! pointer per page; a write after that copies only the page it touches, so
//! keeping a revision per tick costs the pages the tick wrote. Each page
//! records the [`Stamp`] of its last write, which is what change detection
//! and incremental hashing read.
//!
//! Components are fixed-size records of plain fields ([`Layout`]), one
//! column per component; a component without fields is a marker and has no
//! column. Writes to existing components go in place; spawns, despawns and
//! components added or removed go through [`Commands`] a commit applies in
//! writer order, so the tables after a tick depend on the systems' order,
//! not on where or when they ran. Rows leave by swap-remove: iteration order
//! (table creation order, then row order) is a function of that history.

mod codec;
mod command;
mod directory;
mod event;
mod hash;
mod layout;
mod page;
mod registry;
mod store;
mod table;

#[cfg(test)]
mod tests;

pub use codec::Restored;
pub use command::{Commands, InvalidRecord, MAX_WRITERS, is_pending};
pub use layout::{AssetId, Component, FieldDesc, FieldKind, FieldSpec, FieldType, Layout};
pub use registry::{MAX_RECORD, RegisterError, Resource};
pub use store::{Mut, Store, TableView};

/// When something was written: the scheduler hands out increasing stamps,
/// one per system run in tick and system order, so a reader that ran at
/// stamp `s` sees as changed what was written after `s`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Stamp(pub u64);

/// A component type of a store, in registration order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ComponentId(pub(crate) u32);

/// An event type of a store, in registration order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EventId(pub(crate) u32);

/// A resource type of a store, in registration order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ResourceId(pub(crate) u32);

/// A table of a store, in creation order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TableId(pub(crate) u32);

impl ComponentId {
    pub fn index(self) -> u32 {
        self.0
    }
}

impl EventId {
    pub fn index(self) -> u32 {
        self.0
    }
}

impl TableId {
    pub fn index(self) -> u32 {
        self.0
    }
}

/// What a [`Bundle`] hands its components to.
pub trait BundleSink {
    fn part<T: Component>(&mut self, value: &T);
}

/// Components spawned together: one component, or a tuple of bundles. A
/// component given twice keeps its last value.
pub trait Bundle {
    fn parts<S: BundleSink>(&self, sink: &mut S);
}

impl<T: Component> Bundle for T {
    fn parts<S: BundleSink>(&self, sink: &mut S) {
        sink.part(self);
    }
}

macro_rules! tuple_bundle {
    ($($b:ident),*) => {
        impl<$($b: Bundle),*> Bundle for ($($b,)*) {
            #[allow(non_snake_case, unused_variables)]
            fn parts<S: BundleSink>(&self, sink: &mut S) {
                let ($($b,)*) = self;
                $($b.parts(sink);)*
            }
        }
    };
}

tuple_bundle!();
tuple_bundle!(A);
tuple_bundle!(A, B);
tuple_bundle!(A, B, C);
tuple_bundle!(A, B, C, D);
tuple_bundle!(A, B, C, D, E);
tuple_bundle!(A, B, C, D, E, F);
tuple_bundle!(A, B, C, D, E, F, G);
tuple_bundle!(A, B, C, D, E, F, G, H);
