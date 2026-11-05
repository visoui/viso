//! An entity's identity: a slot and the generation of its occupant.

use core::fmt;

use viso_behavior::Value;
use viso_behavior::native::{NativeValue, SchemaTy};

/// An entity: its slot and the generation of the slot's current occupant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
#[repr(C)]
pub struct EntityId {
    pub(crate) index: u32,
    pub(crate) generation: u32,
}

impl EntityId {
    /// The full path of its native value type.
    pub const PATH: &'static str = "viso::game::EntityId";

    /// The entity in slot `index` of generation `generation`, for a host that
    /// names entities, as a host-side simulation reporting contacts does.
    pub const fn new(index: u32, generation: u32) -> EntityId {
        EntityId { index, generation }
    }

    /// Its slot.
    pub fn index(self) -> u32 {
        self.index
    }

    /// The generation of its slot.
    pub fn generation(self) -> u32 {
        self.generation
    }
}

impl fmt::Display for EntityId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.index, self.generation)
    }
}

impl NativeValue for EntityId {
    const TY: SchemaTy = SchemaTy::Value(EntityId::PATH);

    /// One integer, the generation over the slot: an id is passed, stored
    /// and compared without an allocation.
    fn from_value(value: &Value) -> Option<EntityId> {
        let Value::Int(bits) = *value else {
            return None;
        };
        let bits = bits as u64;
        Some(EntityId {
            index: bits as u32,
            generation: (bits >> 32) as u32,
        })
    }

    fn into_value(self) -> Value {
        Value::Int(((u64::from(self.generation) << 32) | u64::from(self.index)) as i64)
    }
}
