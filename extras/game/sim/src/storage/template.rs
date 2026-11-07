//! Row templates: an entity's records checked, ordered and laid out once,
//! so spawning another like it copies them into its table's row, the table
//! found by the template rather than by its component set, and only the
//! records that differ (a position) given with the spawn.

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

use super::command::{InvalidRecord, NOBODY, is_pending};
use super::layout::valid_record;
use super::{ComponentId, FieldKind, Store};
use crate::EntityId;

/// No table found yet.
const UNKNOWN: u64 = u64::MAX;

/// An entity's records, to spawn copies of.
#[derive(Debug)]
pub struct RowTemplate {
    /// Its components, ascending.
    pub(crate) set: Box<[ComponentId]>,
    /// Each component's record: where it starts in `bytes`, in `set` order.
    pub(crate) parts: Box<[(ComponentId, u32)]>,
    /// The records, 8-byte aligned.
    bytes: Box<[u64]>,
    /// The region and table of the last spawn: `region << 32 | table`.
    table: AtomicU64,
}

impl RowTemplate {
    /// The record of `c`, if the template holds one.
    pub(crate) fn part(&self, c: ComponentId) -> Option<*const u8> {
        let i = self.set.binary_search(&c).ok()?;
        Some(self.at(self.parts[i].1))
    }

    pub(crate) fn at(&self, offset: u32) -> *const u8 {
        // SAFETY: an offset the template laid a record at, inside `bytes`.
        unsafe { self.bytes.as_ptr().cast::<u8>().add(offset as usize) }
    }

    /// The table the last spawn into `region` went to.
    pub(crate) fn table_in(&self, region: u32) -> Option<u32> {
        let packed = self.table.load(Ordering::Relaxed);
        (packed != UNKNOWN && (packed >> 32) as u32 == region).then_some(packed as u32)
    }

    pub(crate) fn remember(&self, region: u32, table: u32) {
        self.table.store(
            u64::from(region) << 32 | u64::from(table),
            Ordering::Relaxed,
        );
    }
}

/// Resolves the `EntityId` in `field` as a commit does one no writer
/// spawns: a pending id of no slot is nobody. False for any other pending
/// id, which only its writer's commit could resolve.
fn resolve_absent(field: &mut [u8]) -> bool {
    let word =
        |at: usize| u32::from_ne_bytes([field[at], field[at + 1], field[at + 2], field[at + 3]]);
    // An `EntityId` is its index then its generation.
    let id = EntityId::new(word(0), word(4));
    if !is_pending(id) {
        return true;
    }
    if id.index() != NOBODY.index() {
        return false;
    }
    field[..4].copy_from_slice(&NOBODY.index().to_ne_bytes());
    field[4..].copy_from_slice(&NOBODY.generation().to_ne_bytes());
    true
}

impl Store {
    /// A template of the entity `parts` spawn: the last record of a
    /// component given twice wins, as a spawn takes it.
    ///
    /// # Errors
    ///
    /// The component of a record that is not one of it, or that names an
    /// entity a writer has yet to spawn: a template outlives the commands
    /// that could resolve it.
    pub fn row_template(
        &self,
        parts: &[(ComponentId, &[u8])],
    ) -> Result<RowTemplate, InvalidRecord> {
        for &(c, bytes) in parts {
            if !valid_record(self.registry.layout(c), bytes) {
                return Err(InvalidRecord(c));
            }
        }
        let mut order: Vec<(ComponentId, &[u8])> = parts.iter().rev().copied().collect();
        order.sort_by_key(|&(c, _)| c);
        order.dedup_by_key(|&mut (c, _)| c);
        let mut bytes: Vec<u8> = Vec::new();
        let mut laid = Vec::with_capacity(order.len());
        for &(c, record) in &order {
            bytes.resize(bytes.len().next_multiple_of(8), 0);
            let at = bytes.len();
            laid.push((c, at as u32));
            bytes.extend_from_slice(record);
            let entities = self.registry.layout(c).fields.iter();
            for f in entities.filter(|f| f.kind == FieldKind::Entity) {
                let field = &mut bytes[at + f.offset as usize..][..8];
                if !resolve_absent(field) {
                    return Err(InvalidRecord(c));
                }
            }
        }
        let mut words = alloc::vec![0u64; bytes.len().div_ceil(8)];
        for (w, chunk) in words.iter_mut().zip(bytes.chunks(8)) {
            let mut b = [0u8; 8];
            b[..chunk.len()].copy_from_slice(chunk);
            *w = u64::from_ne_bytes(b);
        }
        Ok(RowTemplate {
            set: order.iter().map(|&(c, _)| c).collect(),
            parts: laid.into_boxed_slice(),
            bytes: words.into_boxed_slice(),
            table: AtomicU64::new(UNKNOWN),
        })
    }
}
