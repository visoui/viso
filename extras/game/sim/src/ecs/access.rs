//! What a system reads and writes in place, and the columns it writes,
//! lent to it while it runs.
//!
//! A system writing a component in place owns its columns for its run: the
//! store lends them out, so no other system sees them (a read of a lent
//! column finds nothing, never a value mid-write), and takes them back
//! before the commit. Systems whose accesses conflict (one writes in place
//! what the other reads or writes) run one after the other in registration
//! order; the rest may run side by side.

use alloc::vec::Vec;

use super::component::{ComponentId, Field, FieldType};
use super::query::Chunk;
use super::store::ComponentStore;
use super::table::Column;

/// The components a system reads, and the ones it writes in place.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Access {
    pub reads: Vec<ComponentId>,
    pub writes: Vec<ComponentId>,
}

impl Access {
    pub fn new() -> Access {
        Access::default()
    }

    /// It reads `component`.
    pub fn read(mut self, component: ComponentId) -> Access {
        self.reads.push(component);
        self
    }

    /// It writes `component` in place.
    pub fn write(mut self, component: ComponentId) -> Access {
        self.writes.push(component);
        self
    }

    /// Whether one of the two writes in place what the other touches.
    pub fn conflicts(&self, other: &Access) -> bool {
        let touches = |a: &Access, c: &ComponentId| a.reads.contains(c) || a.writes.contains(c);
        self.writes.iter().any(|c| touches(other, c))
            || other.writes.iter().any(|c| touches(self, c))
    }
}

#[derive(Debug)]
struct LentColumn {
    table: u32,
    component: ComponentId,
    field: u16,
    column: Column,
}

#[derive(Debug)]
struct LentTicks {
    table: u32,
    component: ComponentId,
    ticks: Vec<u32>,
    stamped: bool,
}

/// The columns lent to one system for a run; it keeps its buffers between
/// runs.
#[derive(Debug, Default)]
pub struct Lent {
    columns: Vec<LentColumn>,
    ticks: Vec<LentTicks>,
    tick: u32,
}

impl Lent {
    /// The values of `field` in `chunk`'s table, to write in place: every
    /// row counts as changed at the tick running.
    pub fn values<T: FieldType>(&mut self, chunk: &Chunk<'_>, field: Field<T>) -> Option<&mut [T]> {
        let at = self.find(chunk.index, field.component, field.index)?;
        self.stamp(chunk.index, field.component);
        self.columns[at].column.typed_mut::<T>()
    }

    /// The values of several fields of one type in `chunk`'s table at once,
    /// as [`values`](Self::values).
    pub fn values_n<T: FieldType, const N: usize>(
        &mut self,
        chunk: &Chunk<'_>,
        fields: [Field<T>; N],
    ) -> Option<[&mut [T]; N]> {
        let mut at = [0usize; N];
        for (slot, field) in at.iter_mut().zip(&fields) {
            *slot = self.find(chunk.index, field.component, field.index)?;
        }
        if (0..N).any(|i| at[..i].contains(&at[i])) {
            return None;
        }
        for field in &fields {
            self.stamp(chunk.index, field.component);
        }
        let base = self.columns.as_mut_ptr();
        let mut out: [Option<&mut [T]>; N] = [const { None }; N];
        for (slot, &i) in out.iter_mut().zip(&at) {
            // SAFETY: the indices are distinct and in bounds, so each
            // pointer names its own element and the borrows do not alias;
            // they live as long as `&mut self`.
            let column = unsafe { &mut (*base.add(i)).column };
            *slot = Some(column.typed_mut::<T>()?);
        }
        Some(out.map(|s| s.expect("every slot filled")))
    }

    fn find(&self, table: u32, component: ComponentId, field: u16) -> Option<usize> {
        self.columns
            .iter()
            .position(|c| c.table == table && c.component == component && c.field == field)
    }

    fn stamp(&mut self, table: u32, component: ComponentId) {
        let tick = self.tick;
        if let Some(t) = self
            .ticks
            .iter_mut()
            .find(|t| t.table == table && t.component == component && !t.stamped)
        {
            t.ticks.fill(tick);
            t.stamped = true;
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.columns.is_empty()
    }
}

impl ComponentStore {
    /// Lends `lent` the columns of `writes` in every table holding them,
    /// for writes stamped with `tick`.
    pub(crate) fn lend(&mut self, writes: &[ComponentId], lent: &mut Lent, tick: u32) {
        debug_assert!(
            lent.is_empty(),
            "a lent set is taken back before it lends again"
        );
        lent.tick = tick;
        for (t, table) in self.tables.iter_mut().enumerate() {
            for &component in writes {
                let Some(c) = table.find(component) else {
                    continue;
                };
                let span = table.span(c);
                for (field, column) in table.columns[span].iter_mut().enumerate() {
                    let empty = column.empty_like();
                    lent.columns.push(LentColumn {
                        table: t as u32,
                        component,
                        field: field as u16,
                        column: core::mem::replace(column, empty),
                    });
                }
                lent.ticks.push(LentTicks {
                    table: t as u32,
                    component,
                    ticks: core::mem::take(&mut table.changed[c]),
                    stamped: false,
                });
            }
        }
    }

    /// Takes back every column `lent` holds.
    pub(crate) fn take_back(&mut self, lent: &mut Lent) {
        for l in lent.columns.drain(..) {
            let table = &mut self.tables[l.table as usize];
            let c = table
                .find(l.component)
                .expect("a lent column's table holds it");
            let at = table.span(c).start + usize::from(l.field);
            table.columns[at] = l.column;
        }
        for l in lent.ticks.drain(..) {
            let table = &mut self.tables[l.table as usize];
            let c = table
                .find(l.component)
                .expect("a lent column's table holds it");
            table.changed[c] = l.ticks;
        }
    }
}
