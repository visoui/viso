//! System reload data.

/// What a World Rebuild keeps of the running systems.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Rebuild {
    /// Nothing: the world as the start spawns it.
    #[default]
    Fresh,
    /// The place and motion of each entity the start spawns under the
    /// stable key of a running one: its scene key, or for an entity
    /// without one its tags and its rank among the unkeyed entities with
    /// those tags, in allocation order.
    KeepPlaces,
}
