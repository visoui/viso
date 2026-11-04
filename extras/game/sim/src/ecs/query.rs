//! Queries: the tables holding every `with` component and no `without`
//! one, matched as tables appear, and read a table at a time.

use alloc::vec::Vec;

use super::component::{ComponentId, Field, FieldType};
use super::store::ComponentStore;
use super::table::Table;
use crate::EntityId;

/// A query over a store's components.
///
/// It iterates its tables in the order the store made them and each one's
/// rows in order: a commit that moves or removes an entity reorders rows,
/// the same way on every peer.
#[derive(Debug, Clone)]
pub struct Query {
    with: Vec<ComponentId>,
    without: Vec<ComponentId>,
    tables: Vec<u32>,
    /// The store tables already matched, and the store they belong to.
    scanned: usize,
    epoch: u64,
}

impl Query {
    pub fn new(with: &[ComponentId], without: &[ComponentId]) -> Query {
        Query {
            with: with.to_vec(),
            without: without.to_vec(),
            tables: Vec::new(),
            scanned: 0,
            epoch: 0,
        }
    }

    /// Matches the tables `store` made since the last call.
    pub fn update(&mut self, store: &ComponentStore) {
        if self.epoch != store.epoch {
            self.epoch = store.epoch;
            self.scanned = 0;
            self.tables.clear();
        }
        for (at, table) in store.tables.iter().enumerate().skip(self.scanned) {
            if table.matches(&self.with, &self.without) {
                self.tables.push(at as u32);
            }
        }
        self.scanned = store.tables.len();
    }

    /// The matched tables holding an entity.
    pub fn chunks<'s>(
        &'s mut self,
        store: &'s ComponentStore,
    ) -> impl Iterator<Item = Chunk<'s>> + 's {
        self.update(store);
        self.tables
            .iter()
            .map(|&at| (at, &store.tables[at as usize]))
            .filter(|(_, t)| t.len() > 0)
            .map(|(index, table)| Chunk { table, index })
    }

    /// The entities it matches.
    pub fn count(&mut self, store: &ComponentStore) -> usize {
        self.update(store);
        self.tables
            .iter()
            .map(|&at| store.tables[at as usize].len())
            .sum()
    }
}

/// The entities of one table a query matched, read a column at a time.
#[derive(Debug, Clone, Copy)]
pub struct Chunk<'s> {
    table: &'s Table,
    /// The table's index in its store.
    pub(crate) index: u32,
}

impl<'s> Chunk<'s> {
    pub fn len(&self) -> usize {
        self.table.len()
    }

    pub fn is_empty(&self) -> bool {
        self.table.len() == 0
    }

    /// The entities, a row each.
    pub fn entities(&self) -> &'s [EntityId] {
        &self.table.entities
    }

    /// The fields of `component` at row `row` into `out`, a token each;
    /// whether the table holds it.
    pub(crate) fn read_row(
        &self,
        component: ComponentId,
        row: usize,
        out: &mut Vec<super::component::Token>,
    ) -> bool {
        out.clear();
        let Some(c) = self.table.find(component) else {
            return false;
        };
        out.extend(
            self.table.columns[self.table.span(c)]
                .iter()
                .map(|col| col.get(row)),
        );
        true
    }

    /// The values of `field`, a row each, if the table holds its component
    /// and no system writing it in place holds the column.
    pub fn get<T: FieldType>(&self, field: Field<T>) -> Option<&'s [T]> {
        let c = self.table.find(field.component)?;
        let column = self.table.span(c).start + usize::from(field.index);
        let values = self.table.columns.get(column)?.typed::<T>()?;
        (values.len() == self.table.len()).then_some(values)
    }

    /// The tick each row's `component` last changed.
    pub fn changed(&self, component: ComponentId) -> Option<&'s [u32]> {
        let c = self.table.find(component)?;
        let changed = &self.table.changed[c];
        (changed.len() == self.table.len()).then_some(&changed[..])
    }

    /// The rows whose `component` changed at or after `tick`; a spawn and an
    /// insert count as a change.
    pub fn changed_since(
        &self,
        component: ComponentId,
        tick: u32,
    ) -> impl Iterator<Item = usize> + 's {
        self.changed(component)
            .unwrap_or(&[])
            .iter()
            .enumerate()
            .filter(move |&(_, &t)| t >= tick)
            .map(|(row, _)| row)
    }
}
